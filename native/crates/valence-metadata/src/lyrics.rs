//! LRCLIB lyrics lookup (port of `lyrics.ts`): exact `/api/get` first, then `/api/search` by
//! closest duration (±2 s).

use serde::{Deserialize, Serialize};

use crate::http::{DAY, GetOptions, HttpDeps, Result, fetch_json};
use crate::limiter::RateLimiter;
use crate::util::form_encode;

pub const LRCLIB_ROOT: &str = "https://lrclib.net/api/";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LrclibRecord {
    #[serde(default)]
    pub id: Option<i64>,
    #[serde(default)]
    pub track_name: Option<String>,
    #[serde(default)]
    pub artist_name: Option<String>,
    #[serde(default)]
    pub album_name: Option<String>,
    #[serde(default)]
    pub duration: Option<f64>,
    #[serde(default)]
    pub instrumental: Option<bool>,
    #[serde(default)]
    pub plain_lyrics: Option<String>,
    #[serde(default)]
    pub synced_lyrics: Option<String>,
}

/// Lyrics for a track: LRC text when synced, and/or plain text.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LyricsResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub synced: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plain: Option<String>,
}

/// What to look up.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LyricsQuery {
    pub artist: String,
    pub title: String,
    pub album: Option<String>,
    pub duration_ms: u64,
}

pub fn lyrics_from_record(r: Option<&LrclibRecord>) -> Option<LyricsResult> {
    let r = r?;
    let norm = |s: &Option<String>| s.as_deref().filter(|x| !x.trim().is_empty()).map(|x| x.replace("\r\n", "\n"));
    let synced = norm(&r.synced_lyrics);
    let plain = norm(&r.plain_lyrics);
    (synced.is_some() || plain.is_some()).then_some(LyricsResult { synced, plain })
}

/// Closest-duration search hit within ±2 s; synced lyrics break ties.
pub fn pick_search_result(results: &[LrclibRecord], duration_sec: f64) -> Option<&LrclibRecord> {
    let mut best = None;
    let mut best_key = f64::INFINITY;
    for r in results {
        let Some(d) = r.duration else { continue };
        if lyrics_from_record(Some(r)).is_none() {
            continue;
        }
        let d = (d - duration_sec).abs();
        if d > 2.0 {
            continue;
        }
        let key = d - if r.synced_lyrics.is_some() { 0.01 } else { 0.0 };
        if key < best_key {
            best = Some(r);
            best_key = key;
        }
    }
    best
}

/// Fetches lyrics: the exact match, else the closest search hit. Ok(None) when LRCLIB has
/// none (or says the track is instrumental).
pub fn fetch_lyrics(http: &HttpDeps, limiter: &RateLimiter, user_agent: &str, q: &LyricsQuery) -> Result<Option<LyricsResult>> {
    let dur = valence_core::js::round(q.duration_ms as f64 / 1000.0) as i64;
    let dur_s = dur.to_string();
    let mut params: Vec<(&str, &str)> = vec![("artist_name", &q.artist), ("track_name", &q.title)];
    if let Some(a) = q.album.as_deref().filter(|a| !a.is_empty()) {
        params.push(("album_name", a));
    }
    params.push(("duration", &dur_s));
    let mut o = GetOptions::new(limiter);
    o.headers = vec![("User-Agent".into(), user_agent.to_string()), ("Accept".into(), "application/json".into())];
    o.ttl_sec = 30 * DAY;
    o.not_found_ttl_sec = 3 * DAY;
    // an overloaded or failing /get still falls back to search
    let hit: Option<LrclibRecord> = fetch_json(http, &format!("{LRCLIB_ROOT}get?{}", form_encode(&params)), &o).unwrap_or(None);
    if let Some(direct) = lyrics_from_record(hit.as_ref()) {
        return Ok(Some(direct));
    }
    if hit.as_ref().and_then(|h| h.instrumental) == Some(true) {
        return Ok(None);
    }
    let s = form_encode(&[("track_name", &q.title), ("artist_name", &q.artist)]);
    let list: Option<Vec<LrclibRecord>> = fetch_json(http, &format!("{LRCLIB_ROOT}search?{s}"), &o)?;
    Ok(lyrics_from_record(pick_search_result(list.as_deref().unwrap_or(&[]), dur as f64)))
}
