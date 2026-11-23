//! Release / track scoring (Picard-like weighted similarity) and AUTO/REVIEW/UNMATCHED
//! thresholds (port of `scoring.ts`).

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};
use valence_core::model::{SourceKind, TrackTags};
use valence_core::shared::artist_credit::is_various_artists;
use valence_core::shared::sanitize::match_key;

use crate::heuristics::clean_title;
use crate::mapping::{FlatTrack, flatten_release, release_track_count};
use crate::merge::{tags_from_map, tags_to_map};
use crate::musicbrainz::{MbMedium, MbRelease, VA_ID, credit_ids, credit_names, credit_string};
use crate::util::{album_sim, artist_sim, assign, dur_sim, most_common, norm_barcode, title_sim, year_of};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct QueryTrack {
    pub index: usize,
    pub tags: TrackTags,
    pub duration_ms: f64,
    /// Recording ids AcoustID matched for this file.
    pub acoustid: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Query {
    pub source: SourceKind,
    /// Effective per-track tags (album tags underneath track tags).
    pub tracks: Vec<QueryTrack>,
    pub album: Option<String>,
    pub albumartist: Option<String>,
    pub year: Option<i32>,
    pub barcode: Option<String>,
    pub catno: Option<String>,
    pub mb_album_ids: Vec<String>,
    pub media: Option<String>,
    pub country: Option<String>,
    pub compilation: bool,
    pub genre: Option<String>,
    pub totaltracks: Option<u32>,
    pub totaldiscs: Option<u32>,
}

fn js_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Builds the query from album tags and per-track (index, tags, duration).
pub fn build_query(source: SourceKind, album_tags: &TrackTags, tracks: &[(usize, TrackTags, f64)]) -> Query {
    let a = tags_to_map(album_tags);
    let merged: Vec<Map<String, Value>> = tracks
        .iter()
        .map(|(_, t, _)| {
            let mut m = a.clone();
            m.extend(tags_to_map(t));
            m
        })
        .collect();
    let qtracks: Vec<QueryTrack> = tracks
        .iter()
        .zip(&merged)
        .map(|((i, _, d), m)| QueryTrack { index: *i, duration_ms: *d, tags: tags_from_map(m.clone()), acoustid: None })
        .collect();
    let common = |k: &str| -> Option<Value> {
        a.get(k).cloned().or_else(|| {
            most_common(merged.iter().map(|m| m.get(k).cloned()), |v| {
                let s = js_string(v);
                let mk = match_key(&s);
                if mk.is_empty() { s } else { mk }
            })
        })
    };
    let s = |k: &str| common(k).and_then(|v| v.as_str().map(str::to_string));
    let n = |k: &str| common(k).and_then(|v| v.as_u64()).map(|x| x as u32);
    let albumartist = s("albumartist").or_else(|| s("artist"));
    let mut ids: Vec<String> = Vec::new();
    for id in album_tags.musicbrainz_albumid.iter().chain(qtracks.iter().filter_map(|t| t.tags.musicbrainz_albumid.as_ref())) {
        if !id.is_empty() && !ids.contains(id) {
            ids.push(id.clone());
        }
    }
    let compilation =
        common("compilation").and_then(|v| v.as_bool()).unwrap_or(false) || is_various_artists(albumartist.as_deref().unwrap_or(""));
    Query {
        source,
        album: s("album"),
        year: year_of(s("date").as_deref()).or_else(|| year_of(s("originaldate").as_deref())),
        barcode: s("barcode"),
        catno: s("catalognumber"),
        mb_album_ids: ids,
        media: s("media"),
        country: s("releasecountry"),
        compilation,
        genre: s("genre"),
        totaltracks: n("totaltracks"),
        totaldiscs: n("totaldiscs"),
        albumartist,
        tracks: qtracks,
    }
}

// ---------- track similarity ----------

pub fn pos_sim(tags: &TrackTags, ft: &FlatTrack) -> f64 {
    let Some(tn) = tags.tracknumber.filter(|n| *n != 0) else { return 0.5 };
    if tn == ft.position {
        return match tags.discnumber {
            None => {
                if ft.disc == 1 {
                    1.0
                } else {
                    0.7
                }
            }
            Some(dn) if dn == ft.disc => 1.0,
            Some(_) => 0.3,
        };
    }
    if tn == ft.abs { 0.8 } else { 0.0 }
}

pub fn id_match(tags: &TrackTags, ft: &FlatTrack) -> bool {
    if tags.musicbrainz_recordingid.is_some() && tags.musicbrainz_recordingid == ft.recording_id {
        return true;
    }
    if tags.musicbrainz_trackid.as_deref().is_some_and(|t| !t.is_empty() && t == ft.id) {
        return true;
    }
    tags.isrc.as_deref().is_some_and(|i| !i.is_empty() && ft.isrcs.contains(&i.to_uppercase()))
}

/// 0.45·title + 0.25·duration + 0.15·artist + 0.15·position; ≥ 0.95 on ISRC / recording id match.
pub fn track_sim(t: &QueryTrack, ft: &FlatTrack) -> f64 {
    let title = t.tags.title.as_deref().filter(|s| !s.is_empty()).map_or(0.0, |x| title_sim(Some(&clean_title(x).title), Some(&ft.title)));
    let dur = dur_sim(Some(t.duration_ms), ft.length_ms);
    let art = t
        .tags
        .artist
        .as_deref()
        .filter(|s| !s.is_empty())
        .map_or(0.5, |a| artist_sim(Some(a), Some(&ft.credit), t.tags.artists.as_deref(), Some(&ft.names)));
    let s = 0.45 * title + 0.25 * dur + 0.15 * art + 0.15 * pos_sim(&t.tags, ft);
    let fp = ft.recording_id.as_ref().is_some_and(|r| t.acoustid.as_ref().is_some_and(|a| a.contains(r)));
    if id_match(&t.tags, ft) || fp { s.max(0.95) } else { s }
}

// ---------- release score ----------

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Assigned {
    pub j: usize,
    pub sim: f64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Parts {
    pub tracks: f64,
    pub album: f64,
    pub albumartist: f64,
    pub count: f64,
    pub year: f64,
    pub ids: f64,
    pub pref: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Scored {
    pub release: MbRelease,
    pub flat: Vec<FlatTrack>,
    pub s: f64,
    pub s_tracks: f64,
    pub parts: Parts,
    /// Per query track (same order as `Query::tracks`): matched flat track or None.
    pub assignment: Vec<Option<Assigned>>,
    pub good_frac: f64,
    pub max_delta_ms: f64,
}

pub const ASSIGN_FLOOR: f64 = 0.5;

pub fn status_pref(status: Option<&str>) -> f64 {
    match status.unwrap_or("").to_lowercase().as_str() {
        "official" => 1.0,
        "promotion" => 0.6,
        "bootleg" => 0.2,
        "" => 0.5,
        _ => 0.3,
    }
}

static DIGITAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)digital").unwrap());
static CD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(?-u:\b)cd(?-u:\b)|cd-?r|hdcd|sacd|shm").unwrap());
static VINYL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)vinyl|""#).unwrap());
static CASSETTE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)cassette").unwrap());

pub fn format_pref(formats: &[Option<String>], wanted: Option<&str>) -> f64 {
    let fs: Vec<&str> = formats.iter().filter_map(|f| f.as_deref()).filter(|f| !f.is_empty()).collect();
    if fs.is_empty() {
        return 0.5;
    }
    let wanted = wanted.filter(|w| !w.is_empty());
    if let Some(w) = wanted {
        let wk = match_key(w);
        if fs.iter().any(|f| match_key(f).contains(&wk)) {
            return 1.0;
        }
    }
    let one = |f: &str| {
        if DIGITAL.is_match(f) {
            1.0
        } else if CD.is_match(f) {
            0.8
        } else if VINYL.is_match(f) {
            0.5
        } else if CASSETTE.is_match(f) {
            0.3
        } else {
            0.4
        }
    };
    // a media tag that disagrees is evidence against this edition
    fs.iter().map(|f| one(f)).fold(f64::INFINITY, f64::min) * if wanted.is_some() { 0.5 } else { 1.0 }
}

pub fn country_pref(country: Option<&str>, wanted: Option<&str>) -> f64 {
    let Some(c) = country.filter(|c| !c.is_empty()) else { return 0.5 };
    let wanted = wanted.filter(|w| !w.is_empty());
    if wanted == Some(c) {
        return 1.0;
    }
    (match c {
        "XW" => 1.0,
        "US" => 0.9,
        _ => 0.6,
    }) * if wanted.is_some() { 0.5 } else { 1.0 }
}

/// Official > Promo > Bootleg; Digital Media > CD > Vinyl; XW/US preferred.
pub fn release_pref(r: &MbRelease, media: Option<&str>, country: Option<&str>) -> f64 {
    let formats: Vec<Option<String>> = r.media.as_deref().unwrap_or(&[]).iter().map(|m| m.format.clone()).collect();
    0.5 * status_pref(r.status.as_deref()) + 0.3 * format_pref(&formats, media) + 0.2 * country_pref(r.country.as_deref(), country)
}

pub fn release_pref_q(r: &MbRelease, q: &Query) -> f64 {
    release_pref(r, q.media.as_deref(), q.country.as_deref())
}

pub fn album_artist_sim(q: &Query, r: &MbRelease) -> f64 {
    let ac = r.credit();
    let rel_va = credit_ids(ac).iter().any(|i| i == VA_ID);
    let Some(aa) = q.albumartist.as_deref().filter(|a| !a.is_empty()) else { return 0.5 };
    if is_various_artists(aa) {
        return if rel_va { 1.0 } else { 0.3 };
    }
    if rel_va {
        return if q.compilation { 0.8 } else { 0.3 };
    }
    artist_sim(Some(aa), Some(&credit_string(ac)), None, Some(&credit_names(ac)))
}

pub fn count_score(q: &Query, total: u32, media: Option<&[MbMedium]>) -> f64 {
    let n = q.tracks.len() as u32;
    if n == total || q.totaltracks.is_some_and(|t| t != 0 && t == total) {
        return 1.0;
    }
    if let (Some(tt), Some(media)) = (q.totaltracks.filter(|t| *t != 0), media.filter(|m| !m.is_empty()))
        && media.len() as u32 == q.totaldiscs.unwrap_or(1)
        && media[0].track_count == Some(tt)
    {
        return 1.0;
    }
    if total > n { 0.7 } else { 0.3 }
}

pub fn year_score(q: &Query, r: &MbRelease) -> f64 {
    let (Some(qy), Some(ry)) = (q.year, year_of(r.date.as_deref())) else { return 0.5 };
    if qy == ry {
        return 1.0;
    }
    if Some(qy) == year_of(r.release_group.as_ref().and_then(|g| g.first_release_date.as_deref())) {
        return 0.8;
    }
    if (qy - ry).abs() == 1 { 0.5 } else { 0.0 }
}

fn ids_score(q: &Query, r: &MbRelease, flat: &[FlatTrack]) -> f64 {
    let mut parts: Vec<f64> = Vec::new();
    if !q.mb_album_ids.is_empty() {
        parts.push(if q.mb_album_ids.contains(&r.id) { 1.0 } else { 0.0 });
    }
    if let (Some(qb), Some(rb)) = (q.barcode.as_deref().filter(|b| !b.is_empty()), r.barcode.as_deref().filter(|b| !b.is_empty())) {
        parts.push(if norm_barcode(Some(qb)) == norm_barcode(Some(rb)) { 1.0 } else { 0.0 });
    }
    if let Some(catno) = q.catno.as_deref().filter(|c| !c.is_empty()) {
        let cats: Vec<String> = r
            .label_info
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .map(|l| match_key(l.catalog_number.as_deref().unwrap_or("")))
            .filter(|c| !c.is_empty())
            .collect();
        if !cats.is_empty() {
            parts.push(if cats.contains(&match_key(catno)) { 1.0 } else { 0.0 });
        }
    }
    let rel_isrcs: std::collections::HashSet<&String> = flat.iter().flat_map(|f| f.isrcs.iter()).collect();
    let isrcs: Vec<String> =
        q.tracks.iter().filter_map(|t| t.tags.isrc.as_deref()).filter(|i| !i.is_empty()).map(str::to_uppercase).collect();
    if !isrcs.is_empty() && !rel_isrcs.is_empty() {
        parts.push(isrcs.iter().filter(|i| rel_isrcs.contains(i)).count() as f64 / isrcs.len() as f64);
    }
    let rel_recs: std::collections::HashSet<Option<&String>> = flat.iter().map(|f| f.recording_id.as_ref()).collect();
    let recs: Vec<&String> = q.tracks.iter().filter_map(|t| t.tags.musicbrainz_recordingid.as_ref()).filter(|r| !r.is_empty()).collect();
    if !recs.is_empty() {
        parts.push(recs.iter().filter(|x| rel_recs.contains(&Some(**x))).count() as f64 / recs.len() as f64);
    }
    let fps: Vec<&QueryTrack> = q.tracks.iter().filter(|t| t.acoustid.as_ref().is_some_and(|a| !a.is_empty())).collect();
    if !fps.is_empty() {
        let hits = fps.iter().filter(|t| t.acoustid.as_ref().unwrap().iter().any(|x| rel_recs.contains(&Some(x)))).count();
        parts.push(hits as f64 / fps.len() as f64);
    }
    if parts.is_empty() { 0.5 } else { parts.into_iter().fold(f64::MIN, f64::max) }
}

/// S = 0.30·tracks + 0.20·album + 0.15·albumartist + 0.10·count + 0.05·year + 0.10·ids + 0.10·pref
pub const WEIGHTS: Parts = Parts { tracks: 0.3, album: 0.2, albumartist: 0.15, count: 0.1, year: 0.05, ids: 0.1, pref: 0.1 };

pub fn score_release(q: &Query, r: &MbRelease) -> Scored {
    let flat = flatten_release(r);
    let sim: Vec<Vec<f64>> = q.tracks.iter().map(|t| flat.iter().map(|ft| track_sim(t, ft)).collect()).collect();
    let cols = assign(&sim);
    let assignment: Vec<Option<Assigned>> = cols
        .iter()
        .enumerate()
        .map(|(i, &j)| (j >= 0 && sim[i][j as usize] >= ASSIGN_FLOOR).then(|| Assigned { j: j as usize, sim: sim[i][j as usize] }))
        .collect();
    let n = q.tracks.len().max(1) as f64;
    let s_tracks = assignment.iter().map(|a| a.map_or(0.0, |a| a.sim)).sum::<f64>() / n;
    let mut good = 0usize;
    let mut max_delta_ms = 0f64;
    for (i, a) in assignment.iter().enumerate() {
        let Some(a) = a else { continue };
        if a.sim >= 0.6 {
            good += 1;
        }
        let d = q.tracks[i].duration_ms;
        if let Some(len) = flat[a.j].length_ms.filter(|l| *l != 0.0)
            && d != 0.0
        {
            max_delta_ms = max_delta_ms.max((len - d).abs());
        }
    }
    let total = if flat.is_empty() { release_track_count(r) } else { flat.len() as u32 };
    let parts = Parts {
        tracks: s_tracks,
        album: q.album.as_deref().map_or(0.5, |a| album_sim(Some(a), Some(&r.title), r.disambiguation.as_deref())),
        albumartist: album_artist_sim(q, r),
        count: count_score(q, total, r.media.as_deref()),
        year: year_score(q, r),
        ids: ids_score(q, r, &flat),
        pref: release_pref_q(r, q),
    };
    // Tags without any album / album artist text (fingerprint- or id-only candidates) drop
    // those weights instead of scoring them 0.5.
    let w = WEIGHTS;
    let mut num = w.tracks * parts.tracks + w.count * parts.count + w.year * parts.year + w.ids * parts.ids + w.pref * parts.pref;
    let mut den = w.tracks + w.count + w.year + w.ids + w.pref;
    if q.album.is_some() {
        num += w.album * parts.album;
        den += w.album;
    }
    if q.albumartist.is_some() {
        num += w.albumartist * parts.albumartist;
        den += w.albumartist;
    }
    Scored { release: r.clone(), flat, s: num / den, s_tracks, parts, assignment, good_frac: good as f64 / n, max_delta_ms }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Thresholds {
    pub auto: f64,
    pub review: f64,
    pub auto_tracks: f64,
    pub good_frac: f64,
    pub good_sim: f64,
    pub max_delta_ms: f64,
}

pub const THRESHOLDS: Thresholds =
    Thresholds { auto: 0.82, review: 0.6, auto_tracks: 0.75, good_frac: 0.8, good_sim: 0.6, max_delta_ms: 7000.0 };

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MatchStatus {
    Auto,
    Review,
    Unmatched,
}

pub fn classify_parts(s: f64, s_tracks: f64, good_frac: f64, max_delta_ms: f64) -> MatchStatus {
    let t = THRESHOLDS;
    if s >= t.auto && s_tracks >= t.auto_tracks && good_frac >= t.good_frac && max_delta_ms <= t.max_delta_ms {
        MatchStatus::Auto
    } else if s >= t.review {
        MatchStatus::Review
    } else {
        MatchStatus::Unmatched
    }
}

pub fn classify(s: &Scored) -> MatchStatus {
    classify_parts(s.s, s.s_tracks, s.good_frac, s.max_delta_ms)
}

/// Cheap ranking of a search/ISRC summary (no track list) before fetching it in full.
pub fn pre_score(q: &Query, r: &MbRelease, hint: f64) -> f64 {
    let total = release_track_count(r);
    0.15 * (r.score.unwrap_or(100.0) / 100.0)
        + 0.25 * q.album.as_deref().map_or(0.5, |a| album_sim(Some(a), Some(&r.title), r.disambiguation.as_deref()))
        + 0.15 * album_artist_sim(q, r)
        + 0.2 * if total != 0 { count_score(q, total, r.media.as_deref()) } else { 0.5 }
        + 0.05 * year_score(q, r)
        + 0.1 * release_pref_q(r, q)
        + 0.1
            * if q.barcode.as_deref().is_some_and(|b| !b.is_empty())
                && r.barcode.as_deref().is_some_and(|b| !b.is_empty())
                && norm_barcode(q.barcode.as_deref()) == norm_barcode(r.barcode.as_deref())
            {
                1.0
            } else {
                0.0
            }
        + 0.3 * hint
}
