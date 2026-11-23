//! MusicBrainz release JSON → flat track list, TrackTags and ReleaseCandidate (port of
//! `mapping.ts`).

use serde::{Deserialize, Serialize};
use valence_core::model::TrackTags;
use valence_core::shared::sanitize::clean_text;

use crate::genre::{GenreVote, pick_genre};
use crate::musicbrainz::{MbRelease, VA_ID, credit_ids, credit_names, credit_sort, credit_string};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseCandidate {
    pub release_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_group_id: Option<String>,
    pub title: String,
    pub artist: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub country: Option<String>,
    pub track_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    pub score: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct FlatTrack {
    pub id: String,
    pub recording_id: Option<String>,
    pub title: String,
    pub credit: String,
    pub names: Vec<String>,
    pub ids: Vec<String>,
    pub sort: String,
    pub length_ms: Option<f64>,
    pub isrcs: Vec<String>,
    pub disc: u32,
    pub position: u32,
    /// 1-based position across the whole release.
    pub abs: u32,
    pub medium_count: u32,
    pub format: Option<String>,
}

pub fn flatten_release(r: &MbRelease) -> Vec<FlatTrack> {
    let mut out = Vec::new();
    let mut abs = 0u32;
    for m in r.media.as_deref().unwrap_or(&[]) {
        for t in m.track_list() {
            abs += 1;
            let ac =
                t.artist_credit.as_deref().or_else(|| t.recording.as_ref().and_then(|r| r.artist_credit.as_deref())).unwrap_or(r.credit());
            let title = t.title.as_deref().or_else(|| t.recording.as_ref().and_then(|r| r.title.as_deref())).unwrap_or("");
            let number: Option<u32> = t.number.as_deref().and_then(|n| n.trim().parse().ok()).filter(|n| *n != 0);
            out.push(FlatTrack {
                id: t.id.clone(),
                recording_id: t.recording.as_ref().map(|r| r.id.clone()),
                title: clean_text(title),
                credit: credit_string(ac),
                names: credit_names(ac),
                ids: credit_ids(ac),
                sort: credit_sort(ac),
                length_ms: t.length.or_else(|| t.recording.as_ref().and_then(|r| r.length)),
                isrcs: t.recording.as_ref().and_then(|r| r.isrcs.clone()).unwrap_or_default(),
                disc: m.position.unwrap_or(1),
                position: t.position.or(number).unwrap_or(abs),
                abs,
                medium_count: m.track_count.unwrap_or_else(|| m.tracks.as_ref().map_or(0, |t| t.len() as u32)),
                format: m.format.clone(),
            });
        }
    }
    out
}

pub fn release_track_count(r: &MbRelease) -> u32 {
    r.track_count.unwrap_or_else(|| {
        r.media
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .map(|m| m.track_count.unwrap_or_else(|| m.tracks.as_ref().map_or(0, |t| t.len() as u32)))
            .sum()
    })
}

/// Picard-style medium summary: "2×CD", "CD + DVD", "Digital Media".
pub fn format_summary(r: &MbRelease) -> Option<String> {
    let mut runs: Vec<(String, u32)> = Vec::new();
    for m in r.media.as_deref().unwrap_or(&[]) {
        let f = m.format.clone().filter(|f| !f.is_empty()).unwrap_or_else(|| "(unknown)".into());
        match runs.last_mut() {
            Some(last) if last.0 == f => last.1 += 1,
            _ => runs.push((f, 1)),
        }
    }
    (!runs.is_empty())
        .then(|| runs.iter().map(|(f, n)| if *n > 1 { format!("{n}×{f}") } else { f.clone() }).collect::<Vec<_>>().join(" + "))
}

pub fn release_type_label(r: &MbRelease) -> Option<String> {
    let rg = r.release_group.as_ref()?;
    let secondary = rg.secondary_types.clone().unwrap_or_default();
    if rg.primary_type.as_deref().is_none_or(str::is_empty) && secondary.is_empty() {
        return None;
    }
    let parts: Vec<String> = rg.primary_type.iter().cloned().chain(secondary).filter(|s| !s.is_empty()).collect();
    Some(parts.join(" + "))
}

fn round3(x: f64) -> f64 {
    valence_core::js::round(x * 1000.0) / 1000.0
}

pub fn to_candidate(r: &MbRelease, score: f64) -> ReleaseCandidate {
    ReleaseCandidate {
        release_id: r.id.clone(),
        release_group_id: r.release_group.as_ref().map(|g| g.id.clone()),
        title: r.title.clone(),
        artist: credit_string(r.credit()),
        date: r.date.clone().filter(|d| !d.is_empty()),
        country: r.country.clone(),
        track_count: release_track_count(r),
        format: format_summary(r),
        score: round3(score),
        status: r.status.clone(),
        kind: release_type_label(r),
    }
}

fn uniq(xs: impl IntoIterator<Item = Option<String>>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for x in xs {
        let c = clean_text(x.as_deref().unwrap_or(""));
        if !c.is_empty() && !out.contains(&c) {
            out.push(c);
        }
    }
    out
}

fn non_empty<T>(v: Vec<T>) -> Option<Vec<T>> {
    (!v.is_empty()).then_some(v)
}

pub fn album_tags_from_release(r: &MbRelease, existing_genre: Option<&str>) -> TrackTags {
    let ac = r.credit();
    let rg = r.release_group.as_ref();
    let media = r.media.as_deref().unwrap_or(&[]);
    let formats = uniq(media.iter().map(|m| m.format.clone()));
    let label_info = r.label_info.as_deref().unwrap_or(&[]);
    let labels = uniq(label_info.iter().map(|l| l.label.as_ref().and_then(|l| l.name.clone())));
    let catnos = uniq(label_info.iter().map(|l| l.catalog_number.clone()));
    let types: Vec<String> = rg
        .map(|g| {
            g.primary_type
                .iter()
                .cloned()
                .chain(g.secondary_types.clone().unwrap_or_default())
                .filter(|t| !t.is_empty())
                .map(|t| t.to_lowercase())
                .collect()
        })
        .unwrap_or_default();
    let votes: Vec<GenreVote> = rg
        .and_then(|g| g.genres.clone())
        .unwrap_or_default()
        .into_iter()
        .chain(r.genres.clone().unwrap_or_default())
        .map(|t| GenreVote { name: t.name, count: t.count })
        .collect();
    let mut t = TrackTags {
        musicbrainz_albumid: Some(r.id.clone()),
        musicbrainz_releasegroupid: rg.map(|g| g.id.clone()),
        musicbrainz_albumartistid: non_empty(credit_ids(ac)),
        album: Some(clean_text(&r.title)),
        albumartist: Some(credit_string(ac)),
        albumartists: non_empty(credit_names(ac)),
        albumartistsort: Some(credit_sort(ac)),
        date: r.date.clone().filter(|d| !d.is_empty()),
        originaldate: rg.and_then(|g| g.first_release_date.clone()).filter(|d| !d.is_empty()),
        releasetype: (!types.is_empty()).then(|| types.join("; ")),
        releasestatus: r.status.as_ref().map(|s| s.to_lowercase()).filter(|s| !s.is_empty()),
        releasecountry: r.country.clone().filter(|c| !c.is_empty()),
        label: (!labels.is_empty()).then(|| labels.join("; ")),
        catalognumber: (!catnos.is_empty()).then(|| catnos.join("; ")),
        barcode: r.barcode.clone().filter(|b| !b.is_empty()),
        media: match formats.len() {
            0 => None,
            1 => Some(formats[0].clone()),
            _ => Some(formats.join(" + ")),
        },
        totaldiscs: (!media.is_empty()).then_some(media.len() as u32),
        genre: pick_genre(&votes, existing_genre),
        ..Default::default()
    };
    if credit_ids(ac).iter().any(|id| id == VA_ID) {
        t.compilation = Some(true);
    }
    t
}

pub fn track_tags_from_release(ft: &FlatTrack, input_isrc: Option<&str>, album_media: Option<&str>) -> TrackTags {
    let isrc = match input_isrc.map(str::to_uppercase) {
        Some(i) if ft.isrcs.contains(&i) => Some(i),
        _ => ft.isrcs.first().cloned(),
    };
    let mut t = TrackTags {
        musicbrainz_recordingid: ft.recording_id.clone(),
        musicbrainz_trackid: Some(ft.id.clone()).filter(|s| !s.is_empty()),
        musicbrainz_artistid: non_empty(ft.ids.clone()),
        title: Some(ft.title.clone()).filter(|s| !s.is_empty()),
        artist: Some(ft.credit.clone()).filter(|s| !s.is_empty()),
        artists: non_empty(ft.names.clone()),
        artistsort: Some(ft.sort.clone()).filter(|s| !s.is_empty()),
        tracknumber: Some(ft.position).filter(|n| *n != 0),
        totaltracks: Some(ft.medium_count).filter(|n| *n != 0),
        discnumber: Some(ft.disc).filter(|n| *n != 0),
        isrc,
        ..Default::default()
    };
    if let (Some(f), Some(am)) = (ft.format.as_deref(), album_media)
        && f != am
    {
        t.media = Some(f.to_string());
    }
    t
}

const CAA: &str = "https://coverartarchive.org";

/// Cover Art Archive URLs to try, best first: the release's front, then its release group's.
pub fn cover_art_urls(r: &MbRelease) -> Vec<String> {
    let mut out = Vec::new();
    if r.cover_art_archive.as_ref().and_then(|c| c.front) != Some(false) {
        out.push(format!("{CAA}/release/{}/front", r.id));
    }
    if let Some(g) = r.release_group.as_ref().filter(|g| !g.id.is_empty()) {
        out.push(format!("{CAA}/release-group/{}/front", g.id));
    }
    out
}
