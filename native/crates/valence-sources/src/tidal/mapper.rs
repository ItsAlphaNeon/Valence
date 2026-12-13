//! TIDAL JSON → TrackTags / SourceRelease, plus the badge queries used for in-library checks.

use std::path::PathBuf;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use valence_core::library::lookup::{BadgeQueryAlbum, BadgeQueryTrack};
use valence_core::model::{SourceKind, TrackTags};
use valence_core::shared::artist_credit::{VARIOUS_ARTISTS, is_various_artists, join_credit};
use valence_core::shared::quality::{QualityInfo, encode_source_quality};
use valence_core::shared::sanitize::clean_opt;
use valence_import::source::{SourceArtwork, SourceRelease, SourceTrack};

use super::config::{ImageSize, image_url};
use super::types::{TidalAlbum, TidalArtistRef, TidalLyrics, TidalPlaybackInfo, TidalTrack};

fn non_empty(s: String) -> Option<String> {
    (!s.is_empty()).then_some(s)
}

/// "Title (Version)" unless the title already carries the version.
pub fn full_title(title: Option<&str>, version: Option<&str>) -> String {
    let t = clean_opt(title);
    let v = clean_opt(version);
    if v.is_empty() || t.to_lowercase().contains(&v.to_lowercase()) {
        return t;
    }
    format!("{t} ({v})")
}

fn uniq<'a>(names: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for n in names {
        let c = clean_opt(Some(n));
        if !c.is_empty() && !out.contains(&c) {
            out.push(c);
        }
    }
    out
}

fn role(a: &TidalArtistRef) -> String {
    a.kind.as_deref().unwrap_or("").to_uppercase()
}

/// MAIN artist names; falls back to the singular `artist` when roles are missing.
pub fn main_artists(refs: Option<&[TidalArtistRef]>, primary: Option<&TidalArtistRef>) -> Vec<String> {
    let list = refs.unwrap_or(&[]);
    if list.iter().any(|a| a.kind.as_deref().is_some_and(|k| !k.is_empty())) {
        let main = uniq(list.iter().filter(|a| role(a) == "MAIN").map(|a| a.name.as_str()));
        if !main.is_empty() {
            return main;
        }
    }
    if let Some(p) = primary.filter(|p| !p.name.is_empty()) {
        return vec![clean_opt(Some(&p.name))];
    }
    uniq(list.iter().take(1).map(|a| a.name.as_str()))
}

pub fn featured_artists(refs: Option<&[TidalArtistRef]>, primary: Option<&TidalArtistRef>) -> Vec<String> {
    let list = refs.unwrap_or(&[]);
    if list.iter().any(|a| a.kind.as_deref().is_some_and(|k| !k.is_empty())) {
        return uniq(list.iter().filter(|a| role(a) == "FEATURED").map(|a| a.name.as_str()));
    }
    let main = main_artists(refs, primary);
    uniq(list.iter().map(|a| a.name.as_str())).into_iter().filter(|n| !main.contains(n)).collect()
}

static KEY_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^([A-G])\s*(sharp|flat|#|b|♯|♭)?$").expect("static regex"));

/// "A" + "MINOR" → "Am", "FSharp" + "MAJOR" → "F#".
pub fn musical_key(key: Option<&str>, scale: Option<&str>) -> Option<String> {
    let k = clean_opt(key);
    if k.is_empty() || k.eq_ignore_ascii_case("unknown") {
        return None;
    }
    let m = KEY_RE.captures(&k)?;
    let acc = m.get(2).map(|a| a.as_str().to_lowercase()).unwrap_or_default();
    let mut note = m[1].to_uppercase();
    match acc.as_str() {
        "sharp" | "#" | "♯" => note.push('#'),
        "flat" | "b" | "♭" => note.push('b'),
        _ => {}
    }
    Some(if clean_opt(scale).eq_ignore_ascii_case("minor") { format!("{note}m") } else { note })
}

pub fn artwork(cover: Option<&str>) -> Option<SourceArtwork> {
    let origin = image_url(cover, ImageSize::Origin)?;
    Some(SourceArtwork { file: None, url: Some(origin), fallback_urls: image_url(cover, ImageSize::Px(1280)).into_iter().collect() })
}

pub fn is_compilation(album: &TidalAlbum) -> bool {
    let primary = album.artist.as_ref().map(|a| a.name.clone()).or_else(|| main_artists(album.artists.as_deref(), None).into_iter().next());
    album.kind.as_deref().unwrap_or("").eq_ignore_ascii_case("COMPILATION") || primary.as_deref().is_some_and(is_various_artists)
}

fn release_type(kind: Option<&str>) -> Option<String> {
    match kind.unwrap_or("").to_uppercase().as_str() {
        "ALBUM" => Some("album".into()),
        "EP" => Some("ep".into()),
        "SINGLE" => Some("single".into()),
        "COMPILATION" => Some("compilation".into()),
        _ => None,
    }
}

pub fn map_album_tags(album: &TidalAlbum, album_tracks: &[TidalTrack]) -> TrackTags {
    let compilation = is_compilation(album);
    let artists = main_artists(album.artists.as_deref(), album.artist.as_ref());
    let va = compilation && (artists.is_empty() || artists.iter().any(|a| is_various_artists(a)));
    let albumartists = if va { vec![VARIOUS_ARTISTS.to_string()] } else { artists };
    let max_volume = album_tracks.iter().map(|t| t.volume_number.max(1)).max().unwrap_or(0);
    let date = album
        .release_date
        .clone()
        .filter(|d| !d.is_empty())
        .or_else(|| album.stream_start_date.as_deref().map(|d| d.chars().take(10).collect::<String>()).filter(|d| !d.is_empty()));
    let totaldiscs = album.number_of_volumes.filter(|n| *n != 0).or((max_volume != 0).then_some(max_volume));
    TrackTags {
        album: non_empty(full_title(Some(&album.title), album.version.as_deref())),
        albumartist: non_empty(join_credit(&albumartists)),
        albumartists: (!albumartists.is_empty()).then_some(albumartists),
        date,
        barcode: album.upc.clone().filter(|u| !u.is_empty()),
        copyright: non_empty(clean_opt(album.copyright.as_deref())),
        compilation: Some(compilation),
        totaldiscs,
        releasetype: release_type(album.kind.as_deref()),
        media: Some("Digital Media".into()),
        tidal_album_id: Some(album.id.to_string()),
        source: Some(SourceKind::Tidal),
        ..Default::default()
    }
}

/// What the downloader actually delivered.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AudioFacts {
    pub lossless: bool,
    pub codec: Option<String>,
    pub bit_depth: Option<u32>,
    pub sample_rate: Option<u32>,
    pub bitrate_kbps: Option<u32>,
}

/// "lossless:16:44100" / "lossy:aac:320" from what TIDAL actually delivered.
pub fn source_quality(audio_quality: Option<&str>, bit_depth: Option<u32>, sample_rate: Option<u32>, audio: Option<&AudioFacts>) -> String {
    let q = audio_quality.unwrap_or("");
    let lossless = audio.map(|a| a.lossless).unwrap_or_else(|| q.to_uppercase().contains("LOSSLESS"));
    if lossless {
        return encode_source_quality(&QualityInfo {
            lossless: true,
            bit_depth: Some(audio.and_then(|a| a.bit_depth).or(bit_depth).unwrap_or(16)),
            sample_rate: Some(audio.and_then(|a| a.sample_rate).or(sample_rate).unwrap_or(44100)),
            ..Default::default()
        });
    }
    let kbps = audio.and_then(|a| a.bitrate_kbps).unwrap_or(if q.eq_ignore_ascii_case("LOW") { 96 } else { 320 });
    encode_source_quality(&QualityInfo {
        lossless: false,
        codec: Some(audio.and_then(|a| a.codec.clone()).unwrap_or_else(|| "aac".into())),
        bitrate: Some(kbps * 1000),
        ..Default::default()
    })
}

pub fn lyrics_text(l: Option<&TidalLyrics>) -> Option<String> {
    let l = l?;
    l.subtitles
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| l.lyrics.as_deref().map(str::trim).filter(|s| !s.is_empty()))
        .map(str::to_string)
}

/// Full tags for one track (album-level fields included, so the result stands alone).
pub fn map_track_tags(
    track: &TidalTrack,
    album: &TidalAlbum,
    album_tracks: &[TidalTrack],
    quality: Option<&str>,
    lyrics: Option<&TidalLyrics>,
) -> TrackTags {
    let main = main_artists(track.artists.as_deref(), track.artist.as_ref());
    let feat: Vec<String> =
        featured_artists(track.artists.as_deref(), track.artist.as_ref()).into_iter().filter(|n| !main.contains(n)).collect();
    let disc = track.volume_number.max(1);
    let on_disc = album_tracks.iter().filter(|t| t.volume_number.max(1) == disc).count() as u32;
    let single_disc = album.number_of_volumes.unwrap_or(1) <= 1;
    let bpm = track.bpm.unwrap_or(0.0);
    let totaltracks = if on_disc != 0 {
        Some(on_disc)
    } else if single_disc {
        album.number_of_tracks.filter(|n| *n != 0)
    } else {
        None
    };
    let mut artists = main.clone();
    artists.extend(feat);
    TrackTags {
        title: non_empty(full_title(Some(&track.title), track.version.as_deref())),
        artist: non_empty(join_credit(&main)),
        artists: (!artists.is_empty()).then_some(artists),
        tracknumber: (track.track_number != 0).then_some(track.track_number),
        discnumber: Some(disc),
        totaltracks,
        isrc: track.isrc.clone().filter(|s| !s.is_empty()),
        copyright: non_empty(clean_opt(track.copyright.as_deref())).or_else(|| non_empty(clean_opt(album.copyright.as_deref()))),
        bpm: (bpm > 0.0).then(|| bpm.round() as u32),
        key: musical_key(track.key.as_deref(), track.key_scale.as_deref()),
        explicit: track.explicit,
        lyrics: lyrics_text(lyrics),
        tidal_track_id: Some(track.id.to_string()),
        source: Some(SourceKind::Tidal),
        source_quality: quality.filter(|q| !q.is_empty()).map(str::to_string),
        ..map_album_tags(album, album_tracks)
    }
}

pub fn release_keys(album_id: i64, upc: Option<&str>, track_id: Option<&str>) -> Vec<String> {
    let mut keys = vec![format!("tidal:album:{album_id}")];
    if let Some(u) = upc.filter(|u| !u.is_empty()) {
        keys.push(format!("upc:{u}"));
    }
    if let Some(t) = track_id {
        keys.push(format!("tidal:track:{t}"));
    }
    keys
}

pub struct AcquiredTrack {
    pub track: TidalTrack,
    pub file: PathBuf,
    pub quality: String,
    pub lyrics: Option<TidalLyrics>,
    /// The playbackinfo response without its manifest.
    pub playback: Option<TidalPlaybackInfo>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkippedTrack {
    pub id: String,
    pub title: String,
    pub reason: String,
    pub message: String,
}

pub fn map_release(
    album: &TidalAlbum,
    album_tracks: &[TidalTrack],
    acquired: &[AcquiredTrack],
    skipped: &[SkippedTrack],
    track_id: Option<&str>,
) -> SourceRelease {
    let album_tags = map_album_tags(album, album_tracks);
    let tracks: Vec<SourceTrack> = acquired
        .iter()
        .map(|a| SourceTrack {
            file: a.file.clone(),
            tags: map_track_tags(&a.track, album, album_tracks, Some(&a.quality), a.lyrics.as_ref()),
            duration_ms: (a.track.duration > 0.0).then(|| (a.track.duration * 1000.0).round() as u64),
            raw: json!({ "track": a.track, "playback": a.playback }),
        })
        .collect();
    let title = match (track_id, tracks.first()) {
        (Some(_), Some(first)) => {
            format!("TIDAL · {} — {}", first.tags.artist.as_deref().unwrap_or(""), first.tags.title.as_deref().unwrap_or(""))
        }
        _ => format!(
            "TIDAL · {} — {}",
            album_tags.albumartist.as_deref().unwrap_or("Unknown Artist"),
            album_tags.album.as_deref().unwrap_or("Unknown Album")
        ),
    };
    SourceRelease {
        source: SourceKind::Tidal,
        release_keys: release_keys(album.id, album.upc.as_deref(), track_id),
        album_tags,
        tracks,
        artwork: artwork(album.cover.as_deref()),
        extras: vec![],
        raw: json!({ "album": album, "albumTracks": album_tracks, "skipped": skipped }),
        title,
        skip_lookups: false,
    }
}

/// Album context of a badge query (title/version/artists).
pub struct BadgeAlbum<'a> {
    pub title: &'a str,
    pub version: Option<&'a str>,
    pub artist: Option<&'a TidalArtistRef>,
    pub artists: Option<&'a [TidalArtistRef]>,
}

impl<'a> From<&'a TidalAlbum> for BadgeAlbum<'a> {
    fn from(a: &'a TidalAlbum) -> Self {
        BadgeAlbum { title: &a.title, version: a.version.as_deref(), artist: a.artist.as_ref(), artists: a.artists.as_deref() }
    }
}

pub fn to_badge_query_track(t: &TidalTrack, album: Option<BadgeAlbum<'_>>) -> BadgeQueryTrack {
    let album_artist = album.as_ref().map(|a| join_credit(&main_artists(a.artists, a.artist))).filter(|s| !s.is_empty());
    let album_title = match (&album, &t.album) {
        (Some(a), _) => Some(full_title(Some(a.title), a.version)),
        (None, Some(ta)) => Some(full_title(Some(&ta.title), ta.version.as_deref())),
        _ => None,
    };
    BadgeQueryTrack {
        tidal_track_id: Some(t.id.to_string()),
        isrc: t.isrc.clone().filter(|s| !s.is_empty()),
        artist: non_empty(join_credit(&main_artists(t.artists.as_deref(), t.artist.as_ref()))),
        album_artist,
        title: Some(full_title(Some(&t.title), t.version.as_deref())),
        album: album_title,
        duration_ms: (t.duration > 0.0).then(|| (t.duration * 1000.0).round()),
        ..Default::default()
    }
}

pub fn to_badge_query_album(a: &TidalAlbum, tracks: Option<&[TidalTrack]>) -> BadgeQueryAlbum {
    BadgeQueryAlbum {
        tidal_album_id: Some(a.id.to_string()),
        upc: a.upc.clone().filter(|s| !s.is_empty()),
        album_artist: map_album_tags(a, &[]).albumartist,
        title: Some(full_title(Some(&a.title), a.version.as_deref())),
        track_count: tracks.map(|t| t.len() as u32).or(a.number_of_tracks),
        tracks: tracks.map(|ts| ts.iter().map(|t| to_badge_query_track(t, Some(a.into()))).collect()),
        ..Default::default()
    }
}

/// Raw JSON helper for tests and callers that keep TIDAL objects around.
pub fn to_value<T: Serialize>(v: &T) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tidal::testdata::fixture;

    fn album() -> TidalAlbum {
        serde_json::from_value(fixture("album-multidisc.json")).unwrap()
    }
    fn tracks() -> Vec<TidalTrack> {
        serde_json::from_value(fixture("album-multidisc-tracks.json")["items"].clone()).unwrap()
    }
    fn lyrics() -> TidalLyrics {
        serde_json::from_value(fixture("lyrics.json")).unwrap()
    }

    #[test]
    fn appends_the_version_unless_present() {
        let (a, t) = (album(), tracks());
        assert_eq!(full_title(Some("Second Song"), Some("Club Mix")), "Second Song (Club Mix)");
        assert_eq!(full_title(Some("Third (Live)"), Some("Live")), "Third (Live)");
        assert_eq!(full_title(Some("Plain"), None), "Plain");
        assert_eq!(full_title(Some("Plain"), Some("")), "Plain");
        assert_eq!(map_track_tags(&t[1], &a, &t, None, None).title.as_deref(), Some("Second Song (Club Mix)"));
        assert_eq!(map_track_tags(&t[2], &a, &t, None, None).title.as_deref(), Some("Third (Live)"));
        assert_eq!(map_album_tags(&a, &[]).album.as_deref(), Some("Test Album (Deluxe Edition)"));
    }

    #[test]
    fn artists_and_disc_totals() {
        let (a, t) = (album(), tracks());
        let x = map_track_tags(&t[1], &a, &t, None, None);
        assert_eq!(x.artist.as_deref(), Some("Kaos & Ethos & Partner"));
        assert_eq!(x.artists.unwrap(), vec!["Kaos & Ethos", "Partner", "Guest Singer"]);
        assert_eq!(x.albumartist.as_deref(), Some("Kaos & Ethos"));
        assert_eq!(x.albumartists.unwrap(), vec!["Kaos & Ethos"]);
        let d1 = map_track_tags(&t[0], &a, &t, None, None);
        let d2 = map_track_tags(&t[3], &a, &t, None, None);
        assert_eq!((d1.tracknumber, d1.discnumber, d1.totaltracks, d1.totaldiscs), (Some(1), Some(1), Some(3), Some(2)));
        assert_eq!((d2.tracknumber, d2.discnumber, d2.totaltracks, d2.totaldiscs), (Some(1), Some(2), Some(2), Some(2)));
    }

    #[test]
    fn identifiers_key_bpm_explicit_lyrics() {
        let (a, t, l) = (album(), tracks(), lyrics());
        let x = map_track_tags(&t[0], &a, &t, Some("lossless:16:44100"), Some(&l));
        assert_eq!(x.isrc.as_deref(), Some("USABC2100001"));
        assert_eq!(x.barcode.as_deref(), Some("0123456789012"));
        assert_eq!(x.date.as_deref(), Some("2021-05-14"));
        assert_eq!(x.copyright.as_deref(), Some("℗ 2021 Test Label"));
        assert_eq!(x.bpm, Some(128));
        assert_eq!(x.key.as_deref(), Some("Am"));
        assert_eq!(x.explicit, Some(false));
        assert_eq!(x.tidal_track_id.as_deref(), Some("1001"));
        assert_eq!(x.tidal_album_id.as_deref(), Some("100"));
        assert_eq!(x.source, Some(SourceKind::Tidal));
        assert_eq!(x.source_quality.as_deref(), Some("lossless:16:44100"));
        assert_eq!(x.compilation, Some(false));
        assert_eq!(x.releasetype.as_deref(), Some("album"));
        assert_eq!(x.lyrics.as_deref(), Some("[00:01.00] First line\n[00:02.50] Second line"));
        let plain = TidalLyrics { subtitles: Some(String::new()), ..l };
        assert_eq!(map_track_tags(&t[0], &a, &t, None, Some(&plain)).lyrics.as_deref(), Some("First line\nSecond line"));
        let t2 = map_track_tags(&t[1], &a, &t, None, None);
        assert_eq!(t2.key.as_deref(), Some("F#"));
        assert_eq!(t2.bpm, None);
        assert_eq!(t2.explicit, Some(true));
        assert_eq!(t2.copyright.as_deref(), Some("℗ 2021 Test Label"));
        assert_eq!(map_track_tags(&t[3], &a, &t, None, None).key.as_deref(), Some("Ebm"));
        assert_eq!(map_track_tags(&t[3], &a, &t, None, None).bpm, Some(90));
        assert_eq!(map_track_tags(&t[2], &a, &t, None, None).key, None);
    }

    #[test]
    fn musical_keys() {
        assert_eq!(musical_key(Some("A"), Some("MINOR")).as_deref(), Some("Am"));
        assert_eq!(musical_key(Some("CSharp"), Some("MINOR")).as_deref(), Some("C#m"));
        assert_eq!(musical_key(Some("BFlat"), Some("MAJOR")).as_deref(), Some("Bb"));
        assert_eq!(musical_key(Some("UNKNOWN"), Some("MAJOR")), None);
        assert_eq!(musical_key(None, None), None);
    }

    #[test]
    fn compilations() {
        let va: TidalAlbum = serde_json::from_value(fixture("album-va.json")).unwrap();
        let vt: Vec<TidalTrack> = serde_json::from_value(fixture("album-va-tracks.json")["items"].clone()).unwrap();
        let tags = map_album_tags(&va, &vt);
        assert_eq!(tags.compilation, Some(true));
        assert_eq!(tags.albumartist.as_deref(), Some("Various Artists"));
        let t = map_track_tags(&vt[1], &va, &vt, None, None);
        assert_eq!(t.artist.as_deref(), Some("Artist Two"));
        assert_eq!(t.artists.unwrap(), vec!["Artist Two", "MC Three"]);
        assert_eq!(t.albumartist.as_deref(), Some("Various Artists"));
        assert_eq!((t.totaltracks, t.totaldiscs), (Some(2), Some(1)));
        let comp = TidalAlbum { kind: Some("COMPILATION".into()), ..album() };
        let tags = map_album_tags(&comp, &[]);
        assert_eq!(tags.compilation, Some(true));
        assert_eq!(tags.albumartist.as_deref(), Some("Kaos & Ethos"));
        assert_eq!(tags.releasetype.as_deref(), Some("compilation"));
    }

    #[test]
    fn artwork_and_quality() {
        let a = artwork(album().cover.as_deref()).unwrap();
        assert_eq!(a.url.as_deref(), Some("https://resources.tidal.com/images/aabbccdd/1122/3344/5566/77889900aabb/origin.jpg"));
        assert_eq!(a.fallback_urls, vec!["https://resources.tidal.com/images/aabbccdd/1122/3344/5566/77889900aabb/1280x1280.jpg"]);
        assert_eq!(artwork(None), None);
        assert_eq!(source_quality(Some("LOSSLESS"), Some(16), Some(44100), None), "lossless:16:44100");
        assert_eq!(source_quality(Some("HI_RES_LOSSLESS"), Some(24), Some(96000), None), "lossless:24:96000");
        let aac = AudioFacts { lossless: false, codec: Some("aac".into()), bitrate_kbps: Some(320), ..Default::default() };
        assert_eq!(source_quality(Some("LOSSLESS"), None, None, Some(&aac)), "lossy:aac:320");
        assert_eq!(source_quality(Some("HIGH"), None, None, None), "lossy:aac:320");
        assert_eq!(source_quality(Some("LOW"), None, None, None), "lossy:aac:96");
    }

    #[test]
    fn release_keys_release_and_badges() {
        let (a, t) = (album(), tracks());
        assert_eq!(release_keys(a.id, a.upc.as_deref(), None), vec!["tidal:album:100", "upc:0123456789012"]);
        assert_eq!(release_keys(a.id, a.upc.as_deref(), Some("1002")), vec!["tidal:album:100", "upc:0123456789012", "tidal:track:1002"]);
        let rel = map_release(
            &a,
            &t,
            &[AcquiredTrack {
                track: t[1].clone(),
                file: "/staging/t002-1002.flac".into(),
                quality: "lossless:16:44100".into(),
                lyrics: None,
                playback: None,
            }],
            &[SkippedTrack { id: "1005".into(), title: "Bonus Two".into(), reason: "unavailable".into(), message: "x".into() }],
            Some("1002"),
        );
        assert_eq!(rel.source, SourceKind::Tidal);
        assert!(rel.release_keys.contains(&"tidal:track:1002".to_string()));
        assert_eq!(rel.title, "TIDAL · Kaos & Ethos & Partner — Second Song (Club Mix)");
        assert_eq!(rel.album_tags.album.as_deref(), Some("Test Album (Deluxe Edition)"));
        assert_eq!(rel.album_tags.totaldiscs, Some(2));
        assert_eq!(rel.tracks[0].file, PathBuf::from("/staging/t002-1002.flac"));
        assert_eq!(rel.tracks[0].duration_ms, Some(245_000));
        assert_eq!(rel.tracks[0].tags.totaltracks, Some(3));
        assert_eq!(rel.raw["skipped"].as_array().unwrap().len(), 1);
        assert_eq!(rel.raw["album"]["id"], 100);
        assert!(rel.artwork.unwrap().url.unwrap().ends_with("origin.jpg"));

        let q = to_badge_query_track(&t[1], Some((&a).into()));
        assert_eq!(
            q,
            BadgeQueryTrack {
                tidal_track_id: Some("1002".into()),
                isrc: Some("USABC2100002".into()),
                artist: Some("Kaos & Ethos & Partner".into()),
                album_artist: Some("Kaos & Ethos".into()),
                title: Some("Second Song (Club Mix)".into()),
                album: Some("Test Album (Deluxe Edition)".into()),
                duration_ms: Some(245_000.0),
                ..Default::default()
            }
        );
        let qa = to_badge_query_album(&a, Some(&t));
        assert_eq!(qa.tidal_album_id.as_deref(), Some("100"));
        assert_eq!(qa.upc.as_deref(), Some("0123456789012"));
        assert_eq!(qa.album_artist.as_deref(), Some("Kaos & Ethos"));
        assert_eq!(qa.title.as_deref(), Some("Test Album (Deluxe Edition)"));
        assert_eq!(qa.track_count, Some(5));
        assert_eq!(qa.tracks.unwrap().len(), 5);
    }
}
