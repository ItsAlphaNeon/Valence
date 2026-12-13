//! Get Info → "Look up on MusicBrainz" (port of `src/main/import/lookup.ts`): identify songs that
//! are already in the library and propose tag changes. Nothing is written here; the UI shows the
//! diff and applies it through `Library::edit_tags`, which also re-paths files whose
//! artist/album/title/year changed.

use std::path::PathBuf;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use valence_core::model::{SourceKind, TagPatch, TrackTags};

use crate::MetadataService;
use crate::http::Result;
use crate::identify::{IdentifyInput, IdentifyResult, IdentifyTrackInput};
use crate::mapping::ReleaseCandidate;
use crate::scoring::MatchStatus;

/// Fields a lookup may change. Ratings, lyrics, ReplayGain and Valence/source ids stay as they are.
pub const LOOKUP_FIELDS: &[&str] = &[
    "title",
    "artist",
    "artists",
    "album",
    "albumartist",
    "albumartists",
    "artistsort",
    "albumartistsort",
    "tracknumber",
    "totaltracks",
    "discnumber",
    "totaldiscs",
    "date",
    "originaldate",
    "genre",
    "compilation",
    "isrc",
    "barcode",
    "label",
    "catalognumber",
    "media",
    "musicbrainz_recordingid",
    "musicbrainz_trackid",
    "musicbrainz_albumid",
    "musicbrainz_releasegroupid",
    "musicbrainz_artistid",
    "musicbrainz_albumartistid",
    "releasetype",
    "releasestatus",
    "releasecountry",
];

/// Fields that describe the release; kept only when every selected song agrees on them.
const ALBUM_FIELDS: &[&str] = &[
    "album",
    "albumartist",
    "albumartists",
    "date",
    "barcode",
    "label",
    "catalognumber",
    "totaldiscs",
    "musicbrainz_albumid",
    "musicbrainz_releasegroupid",
];

/// A track MusicBrainz couldn't place on the release keeps its own title/number/recording ids.
const TRACK_ONLY_FIELDS: &[&str] =
    &["title", "artist", "artists", "tracknumber", "isrc", "musicbrainz_recordingid", "musicbrainz_trackid", "musicbrainz_artistid"];

/// One selected song, as Get Info knows it.
#[derive(Debug, Clone)]
pub struct LookupTrack {
    pub id: i64,
    pub rel_path: String,
    pub file: PathBuf,
    pub tags: TrackTags,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackChange {
    pub id: i64,
    pub title: String,
    /// Only fields that would change; apply with `Library::edit_tags`.
    pub patch: TagPatch,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackLookupResult {
    pub status: MatchStatus,
    pub score: f64,
    pub release: Option<ReleaseCandidate>,
    pub candidates: Vec<ReleaseCandidate>,
    /// In release order.
    pub changes: Vec<TrackChange>,
}

/// Tags as a JSON object keyed by Picard field name, without empty fields (like a TS object
/// whose unset keys are simply absent).
fn tag_map(t: &TrackTags) -> Map<String, Value> {
    match serde_json::to_value(t) {
        Ok(Value::Object(m)) => m.into_iter().filter(|(_, v)| !v.is_null()).collect(),
        _ => Map::new(),
    }
}

fn get<'a>(m: &'a Map<String, Value>, f: &str) -> &'a Value {
    m.get(f).unwrap_or(&Value::Null)
}

fn is_blank(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::String(s) => s.is_empty(),
        Value::Array(a) => a.is_empty(),
        _ => false,
    }
}

static GENRE_SPLIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*(?:;|/|,|\|)\s*").expect("static regex"));

/// MusicBrainz may hand back "Rock; Pop"; the library keeps one genre per song.
fn single_genre(g: &Value) -> Option<String> {
    let s = g.as_str()?;
    if s.trim().is_empty() {
        return None;
    }
    let first = GENRE_SPLIT.split(s).next().unwrap_or("").trim();
    (!first.is_empty()).then(|| first.to_string())
}

/// Per-track patches: only fields MusicBrainz supplies that differ from the file.
pub fn propose_changes(existing: &[TrackTags], ident: &IdentifyResult) -> Vec<TagPatch> {
    if ident.status == MatchStatus::Unmatched || ident.release.is_none() {
        return existing.iter().map(|_| TagPatch::new()).collect();
    }
    let album = tag_map(&ident.album_tags);
    existing
        .iter()
        .enumerate()
        .map(|(k, cur)| {
            let cur = tag_map(cur);
            let placed = ident.track_tags.get(k).and_then(Option::as_ref);
            let mut mb = album.clone();
            match placed {
                Some(t) => mb.extend(tag_map(t)),
                None => {
                    for f in TRACK_ONLY_FIELDS {
                        mb.remove(*f);
                    }
                }
            }
            match single_genre(get(&mb, "genre")) {
                Some(g) => {
                    mb.insert("genre".into(), Value::String(g));
                }
                None => {
                    mb.remove("genre");
                }
            }
            let mut patch = TagPatch::new();
            for f in LOOKUP_FIELDS {
                let v = get(&mb, f);
                if is_blank(v) {
                    continue;
                }
                if v != get(&cur, f) {
                    patch.insert((*f).to_string(), v.clone());
                }
            }
            patch
        })
        .collect()
}

/// Identify the selected songs (or map them onto `release_id`, a release the user picked) and
/// propose tag changes. Blocking network I/O: call from a background thread.
pub fn lookup_tracks(meta: &MetadataService, tracks: &[LookupTrack], release_id: Option<&str>) -> Result<TrackLookupResult> {
    // MusicBrainz matching expects release order; the sort is stable, so ties keep selection order.
    let mut order: Vec<&LookupTrack> = tracks.iter().collect();
    order.sort_by_key(|t| (t.tags.discnumber.unwrap_or(1), t.tags.tracknumber.unwrap_or(0)));

    let maps: Vec<Map<String, Value>> = order.iter().map(|t| tag_map(&t.tags)).collect();
    let mut album = Map::new();
    if let Some(first) = maps.first() {
        for f in ALBUM_FIELDS {
            let v = get(first, f);
            if !v.is_null() && maps.iter().all(|m| get(m, f) == v) {
                album.insert((*f).to_string(), v.clone());
            }
        }
    }
    let album_tags: TrackTags = serde_json::from_value(Value::Object(album)).unwrap_or_default();

    let input = IdentifyInput {
        source: SourceKind::Import,
        album_tags,
        tracks: order
            .iter()
            .enumerate()
            .map(|(k, t)| IdentifyTrackInput {
                index: k,
                tags: t.tags.clone(),
                duration_ms: t.duration_ms,
                rel_path: Some(t.rel_path.clone()),
                file: Some(t.file.clone()),
                fingerprint: None,
            })
            .collect(),
    };
    let ident = match release_id {
        Some(id) => meta.apply_release(id, &input)?,
        None => meta.identify(&input, None)?,
    };
    let existing: Vec<TrackTags> = order.iter().map(|t| t.tags.clone()).collect();
    let patches = propose_changes(&existing, &ident);
    let status = if release_id.is_some() && ident.release.is_some() { MatchStatus::Auto } else { ident.status };
    Ok(TrackLookupResult {
        status,
        score: ident.score,
        release: ident.release,
        candidates: ident.candidates,
        changes: order
            .iter()
            .zip(patches)
            .map(|(t, patch)| TrackChange {
                id: t.id,
                title: t.tags.title.clone().unwrap_or_else(|| t.rel_path.rsplit('/').next().unwrap_or_default().to_string()),
                patch,
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(title: &str, n: u32) -> TrackTags {
        TrackTags { title: Some(title.into()), tracknumber: Some(n), album: Some("Old".into()), ..Default::default() }
    }

    fn release() -> ReleaseCandidate {
        ReleaseCandidate {
            release_id: "rel".into(),
            release_group_id: None,
            title: "New".into(),
            artist: "A".into(),
            date: None,
            country: None,
            track_count: 2,
            format: None,
            score: 0.9,
            status: None,
            kind: None,
        }
    }

    fn ident(track_tags: Vec<Option<TrackTags>>) -> IdentifyResult {
        IdentifyResult {
            status: MatchStatus::Auto,
            score: 0.9,
            release: Some(release()),
            candidates: vec![],
            album_tags: TrackTags { album: Some("New".into()), genre: Some("Rock; Pop".into()), ..Default::default() },
            track_tags,
            cover_art_urls: vec![],
        }
    }

    #[test]
    fn patches_hold_only_changed_fields() {
        let existing = [tags("One", 1), tags("Two", 2)];
        let mb = ident(vec![
            Some(TrackTags { title: Some("One".into()), tracknumber: Some(1), ..Default::default() }),
            Some(TrackTags { title: Some("Two (Remix)".into()), tracknumber: Some(2), ..Default::default() }),
        ]);
        let p = propose_changes(&existing, &mb);
        assert_eq!(p[0].get("album"), Some(&Value::String("New".into())));
        assert_eq!(p[0].get("genre"), Some(&Value::String("Rock".into())), "first genre only");
        assert!(!p[0].contains_key("title"), "unchanged title is not in the patch");
        assert_eq!(p[1].get("title"), Some(&Value::String("Two (Remix)".into())));
    }

    #[test]
    fn unplaced_track_keeps_its_own_fields() {
        let existing = [tags("One", 1)];
        let mut mb = ident(vec![None]);
        mb.album_tags.title = Some("Album-level title".into());
        let p = propose_changes(&existing, &mb);
        assert!(!p[0].contains_key("title"));
        assert!(p[0].contains_key("album"));
    }

    #[test]
    fn unmatched_proposes_nothing() {
        let existing = [tags("One", 1)];
        let mut mb = ident(vec![None]);
        mb.status = MatchStatus::Unmatched;
        assert!(propose_changes(&existing, &mb)[0].is_empty());
    }
}
