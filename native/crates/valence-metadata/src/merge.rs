//! Field-by-field tag merge with provenance (port of `merge.ts`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use valence_core::model::TrackTags;
use valence_core::shared::sanitize::match_key;

use crate::heuristics::is_garbage_value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FieldSource {
    User,
    Source,
    Mb,
    Existing,
    Heuristic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MergePolicy {
    SourceFirst,
    MusicbrainzFirst,
}

/// The tag layers to merge (any may be missing).
#[derive(Debug, Clone, Copy, Default)]
pub struct Layers<'a> {
    pub user: Option<&'a TrackTags>,
    pub source: Option<&'a TrackTags>,
    pub mb: Option<&'a TrackTags>,
    pub existing: Option<&'a TrackTags>,
    pub heuristic: Option<&'a TrackTags>,
}

/// Fields the store (TIDAL/Bandcamp) is authoritative for under source-first.
pub const SOURCE_FIELDS: [&str; 16] = [
    "title",
    "artist",
    "artists",
    "album",
    "albumartist",
    "albumartists",
    "tracknumber",
    "totaltracks",
    "discnumber",
    "totaldiscs",
    "date",
    "isrc",
    "barcode",
    "copyright",
    "explicit",
    "lyrics",
];
/// Fields MusicBrainz always provides when confident.
pub const MB_FIELDS: [&str; 11] = [
    "musicbrainz_recordingid",
    "musicbrainz_trackid",
    "musicbrainz_albumid",
    "musicbrainz_releasegroupid",
    "musicbrainz_artistid",
    "musicbrainz_albumartistid",
    "releasetype",
    "releasestatus",
    "releasecountry",
    "originaldate",
    "genre",
];
const IDENTITY_EXTRA: [&str; 8] =
    ["label", "catalognumber", "media", "artistsort", "albumartistsort", "titlesort", "albumsort", "compilation"];

/// Identity fields MB overrides under musicbrainz-first when confident.
fn is_identity(k: &str) -> bool {
    (SOURCE_FIELDS.contains(&k) && !["copyright", "explicit", "lyrics"].contains(&k))
        || MB_FIELDS.contains(&k)
        || IDENTITY_EXTRA.contains(&k)
}

const GROUPS: [(&str, &[&str]); 4] = [
    ("artist", &["artists", "artistsort"]),
    ("albumartist", &["albumartists", "albumartistsort"]),
    ("title", &["titlesort"]),
    ("album", &["albumsort"]),
];

fn member_of(k: &str) -> bool {
    GROUPS.iter().any(|(_, ms)| ms.contains(&k))
}

fn order(key: &str, policy: MergePolicy, mb_confident: bool) -> [FieldSource; 5] {
    use FieldSource::*;
    match policy {
        MergePolicy::SourceFirst if !mb_confident => [User, Source, Existing, Mb, Heuristic],
        MergePolicy::SourceFirst if MB_FIELDS.contains(&key) => [User, Mb, Source, Existing, Heuristic],
        MergePolicy::SourceFirst => [User, Source, Mb, Existing, Heuristic],
        MergePolicy::MusicbrainzFirst if mb_confident && is_identity(key) => [User, Mb, Source, Existing, Heuristic],
        MergePolicy::MusicbrainzFirst => [User, Source, Existing, Mb, Heuristic],
    }
}

/// TrackTags as a JSON object without empty fields (the TS treated tags as plain records).
pub fn tags_to_map(t: &TrackTags) -> Map<String, Value> {
    match serde_json::to_value(t) {
        Ok(Value::Object(m)) => m.into_iter().filter(|(_, v)| !is_empty(v)).collect(),
        _ => Map::new(),
    }
}

pub fn tags_from_map(m: Map<String, Value>) -> TrackTags {
    serde_json::from_value(Value::Object(m)).unwrap_or_default()
}

/// `isEmpty` from util.ts.
pub fn is_empty(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::String(s) => s.is_empty(),
        Value::Array(a) => a.is_empty(),
        Value::Number(n) => n.as_f64().is_none_or(|f| !f.is_finite()),
        _ => false,
    }
}

fn js_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().map(js_string).collect::<Vec<_>>().join(","),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// The merged tags and where each field came from.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Merged {
    pub tags: TrackTags,
    pub provenance: BTreeMap<String, FieldSource>,
}

/// Merges tag layers. `user` always wins. Grouped fields (artists/artistsort follow artist,
/// etc.) are only taken from a layer whose lead value agrees with the chosen lead, so credits
/// stay consistent. Garbage values in the `existing` layer (URLs, "Unknown Artist", "Track 01")
/// are ignored.
pub fn merge_tags(layers: Layers<'_>, policy: MergePolicy, mb_confident: bool) -> Merged {
    let maps: [(FieldSource, Option<Map<String, Value>>); 5] = [
        (FieldSource::User, layers.user.map(tags_to_map)),
        (FieldSource::Source, layers.source.map(tags_to_map)),
        (FieldSource::Mb, layers.mb.map(tags_to_map)),
        (FieldSource::Existing, layers.existing.map(tags_to_map)),
        (FieldSource::Heuristic, layers.heuristic.map(tags_to_map)),
    ];
    let layer = |src: FieldSource| maps.iter().find(|(s, _)| *s == src).and_then(|(_, m)| m.as_ref());
    let val = |src: FieldSource, k: &str| -> Option<Value> {
        let v = layer(src)?.get(k)?;
        if is_empty(v) {
            return None;
        }
        if src == FieldSource::Existing
            && let Value::String(s) = v
            && is_garbage_value(k, s)
        {
            return None;
        }
        Some(v.clone())
    };
    let mut keys: Vec<String> = Vec::new();
    for (_, m) in &maps {
        if let Some(m) = m {
            for k in m.keys() {
                if !keys.contains(k) {
                    keys.push(k.clone());
                }
            }
        }
    }
    let mut tags = Map::new();
    let mut provenance = BTreeMap::new();
    for k in &keys {
        if member_of(k) {
            continue;
        }
        if let Some(src) = order(k, policy, mb_confident).into_iter().find(|s| val(*s, k).is_some()) {
            tags.insert(k.clone(), val(src, k).unwrap());
            provenance.insert(k.clone(), src);
        }
    }
    for (lead, members) in GROUPS {
        let lead_src = provenance.get(lead).copied();
        for m in members {
            if let Some(v) = val(FieldSource::User, m) {
                tags.insert(m.to_string(), v);
                provenance.insert(m.to_string(), FieldSource::User);
                continue;
            }
            let Some(lead_src) = lead_src else {
                if let Some(src) = order(m, policy, mb_confident).into_iter().find(|s| val(*s, m).is_some()) {
                    tags.insert(m.to_string(), val(src, m).unwrap());
                    provenance.insert(m.to_string(), src);
                }
                continue;
            };
            let lead_key = match_key(&tags.get(lead).map(js_string).unwrap_or_default());
            let candidates = std::iter::once(lead_src).chain(order(m, policy, mb_confident));
            let found = candidates.into_iter().find(|s| {
                val(*s, m).is_some() && (*s == lead_src || match_key(&val(*s, lead).map(|v| js_string(&v)).unwrap_or_default()) == lead_key)
            });
            if let Some(src) = found {
                tags.insert(m.to_string(), val(src, m).unwrap());
                provenance.insert(m.to_string(), src);
            }
        }
    }
    Merged { tags: tags_from_map(tags), provenance }
}

#[cfg(test)]
mod tests {
    // Port of the mergeTags cases in tests/unit/meta-merge.test.ts.
    use super::*;
    use FieldSource::*;

    fn s(x: &str) -> Option<String> {
        Some(x.into())
    }

    fn mb() -> TrackTags {
        TrackTags {
            title: s("Get Your Wish"),
            artist: s("Porter Robinson"),
            artists: Some(vec!["Porter Robinson".into()]),
            artistsort: s("Robinson, Porter"),
            album: s("Nurture"),
            albumartist: s("Porter Robinson"),
            tracknumber: Some(2),
            totaltracks: Some(14),
            date: s("2021-04-23"),
            originaldate: s("2021-04-23"),
            isrc: s("USUG12000123"),
            label: s("Mom + Pop"),
            catalognumber: s("MP123"),
            genre: s("Electropop"),
            musicbrainz_albumid: s("rel-1"),
            musicbrainz_recordingid: s("rec-1"),
            musicbrainz_artistid: Some(vec!["art-1".into()]),
            releasetype: s("album"),
            releasestatus: s("official"),
            releasecountry: s("XW"),
            ..Default::default()
        }
    }

    fn source() -> TrackTags {
        TrackTags {
            title: s("Get Your Wish (Explicit)"),
            artist: s("Porter Robinson"),
            album: s("Nurture (Deluxe)"),
            albumartist: s("Porter Robinson"),
            tracknumber: Some(3),
            totaltracks: Some(15),
            date: s("2021-04-22"),
            isrc: s("USUG12000999"),
            copyright: s("℗ 2021 Mom + Pop"),
            explicit: Some(true),
            label: s("TIDAL Label"),
            genre: s("Pop"),
            ..Default::default()
        }
    }

    #[test]
    fn source_first_split() {
        let (src, m) = (source(), mb());
        let r = merge_tags(Layers { source: Some(&src), mb: Some(&m), ..Default::default() }, MergePolicy::SourceFirst, true);
        let t = &r.tags;
        assert_eq!(t.title, s("Get Your Wish (Explicit)"));
        assert_eq!(t.album, s("Nurture (Deluxe)"));
        assert_eq!((t.tracknumber, t.totaltracks), (Some(3), Some(15)));
        assert_eq!(t.date, s("2021-04-22"));
        assert_eq!(t.isrc, s("USUG12000999"));
        assert_eq!(t.copyright, s("℗ 2021 Mom + Pop"));
        assert_eq!(t.explicit, Some(true));
        assert_eq!(t.label, s("TIDAL Label"));
        assert_eq!(t.catalognumber, s("MP123"));
        assert_eq!(t.musicbrainz_albumid, s("rel-1"));
        assert_eq!(t.releasetype, s("album"));
        assert_eq!(t.releasecountry, s("XW"));
        assert_eq!(t.originaldate, s("2021-04-23"));
        assert_eq!(t.genre, s("Electropop"));
        for (k, v) in [("title", Source), ("label", Source), ("catalognumber", Mb), ("genre", Mb), ("musicbrainz_albumid", Mb)] {
            assert_eq!(r.provenance.get(k), Some(&v), "{k}");
        }
    }

    #[test]
    fn user_always_wins() {
        let (src, m) = (source(), mb());
        let user = TrackTags { title: s("Mine"), genre: s("House"), ..Default::default() };
        let r = merge_tags(
            Layers { user: Some(&user), source: Some(&src), mb: Some(&m), ..Default::default() },
            MergePolicy::SourceFirst,
            true,
        );
        assert_eq!(r.tags.title, s("Mine"));
        assert_eq!(r.tags.genre, s("House"));
        assert_eq!(r.provenance.get("title"), Some(&User));
    }

    #[test]
    fn artist_groups_stay_consistent() {
        let m = mb();
        let src = TrackTags { artist: s("Porter Robinson & Madeon"), title: s("Shelter"), ..Default::default() };
        let r = merge_tags(Layers { source: Some(&src), mb: Some(&m), ..Default::default() }, MergePolicy::SourceFirst, true);
        assert_eq!(r.tags.artist, s("Porter Robinson & Madeon"));
        assert_eq!(r.tags.artists, None);
        assert_eq!(r.tags.artistsort, None);
        assert_eq!(r.provenance.get("artist"), Some(&Source));
        let same_src = TrackTags { artist: s("Porter Robinson"), ..Default::default() };
        let same = merge_tags(Layers { source: Some(&same_src), mb: Some(&m), ..Default::default() }, MergePolicy::SourceFirst, true);
        assert_eq!(same.tags.artistsort, s("Robinson, Porter"));
        assert_eq!(same.provenance.get("artistsort"), Some(&Mb));
    }

    fn existing() -> TrackTags {
        TrackTags {
            title: s("get your wish"),
            artist: s("Porter Robinson"),
            album: s("Porter Robinson - Singles"),
            tracknumber: Some(1),
            genre: s("Electropop, Synth-Pop"),
            comment: s("ripped"),
            lyrics: s("la la"),
            ..Default::default()
        }
    }

    fn heuristic() -> TrackTags {
        TrackTags { title: s("Get Your Wish"), discnumber: Some(1), bpm: Some(120), ..Default::default() }
    }

    #[test]
    fn mb_first_confident() {
        let (e, h, m) = (existing(), heuristic(), mb());
        let r = merge_tags(
            Layers { existing: Some(&e), heuristic: Some(&h), mb: Some(&m), ..Default::default() },
            MergePolicy::MusicbrainzFirst,
            true,
        );
        let t = &r.tags;
        assert_eq!((t.title.as_deref(), t.album.as_deref(), t.tracknumber), (Some("Get Your Wish"), Some("Nurture"), Some(2)));
        assert_eq!(
            (t.comment.as_deref(), t.lyrics.as_deref(), t.discnumber, t.bpm, t.genre.as_deref()),
            (Some("ripped"), Some("la la"), Some(1), Some(120), Some("Electropop"))
        );
        for (k, v) in [("title", Mb), ("album", Mb), ("comment", Existing), ("discnumber", Heuristic), ("lyrics", Existing)] {
            assert_eq!(r.provenance.get(k), Some(&v), "{k}");
        }
    }

    #[test]
    fn mb_first_unconfident() {
        let (e, h, m) = (existing(), heuristic(), mb());
        let r = merge_tags(
            Layers { existing: Some(&e), heuristic: Some(&h), mb: Some(&m), ..Default::default() },
            MergePolicy::MusicbrainzFirst,
            false,
        );
        let t = &r.tags;
        assert_eq!(
            (t.title.as_deref(), t.album.as_deref(), t.tracknumber),
            (Some("get your wish"), Some("Porter Robinson - Singles"), Some(1))
        );
        assert_eq!((t.date.as_deref(), t.discnumber, t.musicbrainz_albumid.as_deref()), (Some("2021-04-23"), Some(1), Some("rel-1")));
        for (k, v) in [("title", Existing), ("date", Mb), ("discnumber", Heuristic)] {
            assert_eq!(r.provenance.get(k), Some(&v), "{k}");
        }
    }

    #[test]
    fn ignores_garbage_existing() {
        let e = TrackTags { title: s("Track 01"), artist: s("Unknown Artist"), album: s("www.free-mp3.example"), ..Default::default() };
        let h = TrackTags { title: s("Real Title"), artist: s("Real Artist"), ..Default::default() };
        let r = merge_tags(Layers { existing: Some(&e), heuristic: Some(&h), ..Default::default() }, MergePolicy::MusicbrainzFirst, false);
        assert_eq!(r.tags, TrackTags { title: s("Real Title"), artist: s("Real Artist"), ..Default::default() });
        assert_eq!(r.provenance, BTreeMap::from([("title".to_string(), Heuristic), ("artist".to_string(), Heuristic)]));
    }
}
