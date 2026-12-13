//! Bandcamp tralbum + downloaded files → SourceRelease / TrackTags.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Value, json};
use valence_core::model::{SourceKind, TrackTags};
use valence_core::shared::quality::{QualityInfo, encode_source_quality};
use valence_core::tags::ProbeResult;
use valence_import::source::{SourceArtwork, SourceRelease, SourceTrack};

use super::ipc::TralbumType;
use super::parse::{BcDigitalItem, BcTrack, BcTralbum};

/// f4.bcbits.com image: size 0 = original upload, 10 = 1200px, 2 = 350px.
pub fn art_url(art_id: i64, size: u32) -> String {
    format!("https://f4.bcbits.com/img/a{art_id}_{size}.jpg")
}

pub fn release_key(kind: TralbumType, id: i64) -> String {
    format!("bc:{}:{id}", kind.as_str())
}

pub fn source_quality(p: &ProbeResult) -> String {
    let f = &p.format;
    let nz = |v: u32| (v != 0).then_some(v);
    encode_source_quality(&QualityInfo {
        lossless: f.lossless,
        codec: Some(f.codec.clone()).filter(|c| !c.is_empty()),
        bitrate: nz(f.bitrate),
        sample_rate: nz(f.sample_rate),
        bit_depth: nz(f.bit_depth),
    })
}

/// Minimal tralbum from the download page, used when the album page could not be read.
pub fn tralbum_from_digital(d: &BcDigitalItem) -> BcTralbum {
    BcTralbum {
        id: d.tralbum_id.unwrap_or(d.item_id),
        item_type: d.tralbum_type,
        title: if d.title.is_empty() { "Untitled".into() } else { d.title.clone() },
        artist: if d.artist.is_empty() { "Unknown Artist".into() } else { d.artist.clone() },
        art_id: d.art_id,
        url: d.page_url.clone(),
        release_date: d.release_date.clone(),
        preorder: d.preorder,
        upc: None,
        tracks: vec![],
        band_name: None,
        label: None,
        album_title: None,
        album_track_count: None,
        tags: vec![],
    }
}

pub fn album_tags_for(t: &BcTralbum, item_url: Option<&str>) -> TrackTags {
    let is_track = t.item_type == TralbumType::Track;
    let mut tags = TrackTags {
        album: Some(if is_track { t.album_title.clone().unwrap_or_else(|| t.title.clone()) } else { t.title.clone() }),
        albumartist: Some(t.artist.clone()),
        source: Some(SourceKind::Bandcamp),
        bandcamp_item_id: Some(t.id.to_string()),
        ..Default::default()
    };
    if let Some(url) = item_url.filter(|u| !u.is_empty()).map(str::to_string).or_else(|| t.url.clone()) {
        tags.bandcamp_url = Some(url);
    }
    tags.date = t.release_date.clone();
    tags.label = t.label.clone();
    tags.barcode = t.upc.clone();
    if !is_track && !t.tracks.is_empty() {
        tags.totaltracks = Some(t.tracks.len() as u32);
    }
    if is_track && t.album_title.is_none() {
        tags.totaltracks = Some(1);
    }
    if is_track && t.album_title.is_some() && t.album_track_count.is_some_and(|n| n != 0) {
        tags.totaltracks = t.album_track_count;
    }
    tags
}

static FILE_TITLE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:.+ - .+ - )?\d{1,3}[\s.\-_]+(.+)$").expect("static regex"));

/// A downloaded audio file with its probe and (when matched) its tracklist entry.
#[derive(Debug, Clone)]
pub struct ProbedFile {
    pub file: PathBuf,
    pub probe: ProbeResult,
    pub track: Option<BcTrack>,
}

pub struct MapInput<'a> {
    pub tralbum: &'a BcTralbum,
    pub files: &'a [ProbedFile],
    pub extras: Vec<PathBuf>,
    pub item_url: Option<&'a str>,
    /// Cover image extracted from the zip; used only when Bandcamp gave no art id.
    pub cover_file: Option<PathBuf>,
    /// Extra raw fields (purchase, digital item).
    pub raw: serde_json::Map<String, Value>,
}

fn stem(p: &Path) -> String {
    p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

pub fn map_release(input: MapInput<'_>) -> SourceRelease {
    let t = input.tralbum;
    let mut album = album_tags_for(t, input.item_url);
    if album.totaltracks.is_none() && !input.files.is_empty() {
        album.totaltracks = Some(input.files.len() as u32);
    }
    let is_track = t.item_type == TralbumType::Track;
    let mut tracks: Vec<SourceTrack> = input
        .files
        .iter()
        .map(|pf| {
            let own = &pf.probe.tags;
            let st = stem(&pf.file);
            let title = pf
                .track
                .as_ref()
                .map(|x| x.title.clone())
                .or_else(|| own.title.clone())
                .or_else(|| FILE_TITLE_RE.captures(&st).map(|c| c[1].to_string()))
                .unwrap_or_else(|| st.clone());
            let mut tags = TrackTags {
                title: Some(title),
                artist: Some(
                    pf.track.as_ref().and_then(|x| x.artist.clone()).filter(|a| !a.is_empty()).unwrap_or_else(|| t.artist.clone()),
                ),
                source_quality: Some(source_quality(&pf.probe)),
                ..album.clone()
            };
            let no = if is_track && t.album_title.is_none() { Some(1) } else { pf.track.as_ref().map(|x| x.track_num).or(own.tracknumber) };
            if let Some(n) = no.filter(|n| *n != 0) {
                tags.tracknumber = Some(n);
            }
            if let Some(tr) = &pf.track {
                tags.bandcamp_track_id = Some(tr.track_id.to_string());
            } else if is_track {
                tags.bandcamp_track_id = Some(t.id.to_string());
            }
            if let Some(d) = own.discnumber.filter(|d| *d != 0) {
                tags.discnumber = Some(d);
            }
            let duration =
                Some(pf.probe.format.duration_ms).filter(|d| *d != 0).or(pf.track.as_ref().map(|x| x.duration_ms).filter(|d| *d != 0));
            SourceTrack {
                file: pf.file.clone(),
                tags,
                duration_ms: duration,
                raw: pf.track.as_ref().map(|x| json!(x)).unwrap_or(Value::Null),
            }
        })
        .collect();
    tracks.sort_by(|a, b| {
        a.tags.tracknumber.unwrap_or(u32::MAX).cmp(&b.tags.tracknumber.unwrap_or(u32::MAX)).then_with(|| a.file.cmp(&b.file))
    });
    let mut keys = vec![release_key(t.item_type, t.id)];
    if let Some(u) = &t.upc {
        keys.push(format!("upc:{u}"));
    }
    let artwork = match (t.art_id, input.cover_file) {
        (Some(id), _) => Some(SourceArtwork { file: None, url: Some(art_url(id, 0)), fallback_urls: vec![art_url(id, 10)] }),
        (None, Some(f)) => Some(SourceArtwork { file: Some(f), url: None, fallback_urls: vec![] }),
        _ => None,
    };
    let mut raw = input.raw;
    raw.insert("tags".into(), json!(t.tags));
    let mut tr = json!(t);
    if let Value::Object(m) = &mut tr {
        m.remove("tracks");
    }
    raw.insert("tralbum".into(), tr);
    SourceRelease {
        source: SourceKind::Bandcamp,
        release_keys: keys,
        title: format!("Bandcamp · {} — {}", t.artist, album.album.as_deref().unwrap_or("")),
        album_tags: album,
        tracks,
        artwork,
        extras: input.extras,
        raw: Value::Object(raw),
        skip_lookups: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bandcamp::parse::parse_tralbum;
    use crate::bandcamp::testdata::fixture;
    use valence_core::model::AudioFormat;

    fn probe(title: Option<&str>, track: Option<u32>) -> ProbeResult {
        ProbeResult {
            tags: TrackTags { title: title.map(str::to_string), tracknumber: track, ..Default::default() },
            format: AudioFormat {
                container: "flac".into(),
                codec: "flac".into(),
                lossless: true,
                bitrate: 900_000,
                sample_rate: 44100,
                bit_depth: 16,
                channels: 2,
                duration_ms: 1234,
            },
            picture: None,
            tag_types: vec!["vorbis".into()],
        }
    }

    #[test]
    fn maps_a_standalone_track_purchase() {
        let t = parse_tralbum(&fixture("track-page.html"), None).unwrap();
        let files =
            [ProbedFile { file: "/s/Other Band - Lone Track.flac".into(), probe: probe(None, None), track: Some(t.tracks[0].clone()) }];
        let r =
            map_release(MapInput { tralbum: &t, files: &files, extras: vec![], item_url: None, cover_file: None, raw: Default::default() });
        assert_eq!(r.release_keys, vec!["bc:track:2002"]);
        let a = &r.album_tags;
        assert_eq!((a.album.as_deref(), a.albumartist.as_deref(), a.totaltracks), (Some("Lone Track"), Some("Other Band"), Some(1)));
        assert_eq!(a.bandcamp_item_id.as_deref(), Some("2002"));
        assert_eq!(a.bandcamp_url.as_deref(), Some("https://otherband.bandcamp.com/track/lone-track"));
        assert_eq!(a.date.as_deref(), Some("2021-01-01"));
        assert_eq!(a.label, None);
        let tt = &r.tracks[0].tags;
        assert_eq!((tt.title.as_deref(), tt.artist.as_deref(), tt.tracknumber), (Some("Lone Track"), Some("Other Band"), Some(1)));
        assert_eq!(tt.bandcamp_track_id.as_deref(), Some("2002"));
        assert_eq!(tt.source_quality.as_deref(), Some("lossless:16:44100"));
        assert_eq!(r.tracks[0].duration_ms, Some(1234));
        assert_eq!(r.raw["tags"], json!(["rock", "indie"]));
    }

    #[test]
    fn falls_back_to_download_page_metadata_and_file_tags() {
        let d = BcDigitalItem {
            sale_id: Some(1),
            item_id: 55,
            item_type: "a".into(),
            tralbum_type: TralbumType::Album,
            tralbum_id: Some(55),
            title: "Fallback".into(),
            artist: "Someone".into(),
            art_id: None,
            page_url: None,
            release_date: Some("2020-02-02".into()),
            preorder: false,
            downloads: Default::default(),
            flac_url: None,
        };
        let t = tralbum_from_digital(&d);
        let files = [
            ProbedFile { file: "/s/Someone - Fallback - 02 Second.flac".into(), probe: probe(None, Some(2)), track: None },
            ProbedFile { file: "/s/Someone - Fallback - 01 First.flac".into(), probe: probe(Some("First (tagged)"), Some(1)), track: None },
        ];
        let r = map_release(MapInput {
            tralbum: &t,
            files: &files,
            extras: vec!["/s/cover.jpg".into()],
            item_url: None,
            cover_file: Some("/s/cover.jpg".into()),
            raw: Default::default(),
        });
        let got: Vec<(Option<u32>, Option<String>)> = r.tracks.iter().map(|x| (x.tags.tracknumber, x.tags.title.clone())).collect();
        assert_eq!(got, vec![(Some(1), Some("First (tagged)".into())), (Some(2), Some("Second".into()))]);
        let a = &r.album_tags;
        assert_eq!(
            (a.album.as_deref(), a.albumartist.as_deref(), a.totaltracks, a.date.as_deref()),
            (Some("Fallback"), Some("Someone"), Some(2), Some("2020-02-02"))
        );
        assert_eq!(r.artwork, Some(SourceArtwork { file: Some("/s/cover.jpg".into()), url: None, fallback_urls: vec![] }));
        assert_eq!(r.extras, vec![PathBuf::from("/s/cover.jpg")]);
    }

    #[test]
    fn artwork_urls_and_release_keys() {
        assert_eq!(art_url(123, 0), "https://f4.bcbits.com/img/a123_0.jpg");
        assert_eq!(release_key(TralbumType::Album, 9), "bc:album:9");
        let t = BcTralbum {
            art_id: Some(5),
            ..tralbum_from_digital(&BcDigitalItem {
                sale_id: None,
                item_id: 1,
                item_type: "a".into(),
                tralbum_type: TralbumType::Album,
                tralbum_id: Some(1),
                title: "X".into(),
                artist: "Y".into(),
                art_id: None,
                page_url: None,
                release_date: None,
                preorder: false,
                downloads: Default::default(),
                flac_url: None,
            })
        };
        let r =
            map_release(MapInput { tralbum: &t, files: &[], extras: vec![], item_url: None, cover_file: None, raw: Default::default() });
        assert_eq!(r.artwork, Some(SourceArtwork { file: None, url: Some(art_url(5, 0)), fallback_urls: vec![art_url(5, 10)] }));
    }
}
