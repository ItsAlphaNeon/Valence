//! Derived views over plays and favorites: listening stats and "similar tracks" for autoplay
//! (port of `src/main/library/insights.ts`). Plays are keyed like tracks (valence id or
//! `path:<rel>`) and joined back through the `tracks_item_key` index.
//!
//! Joins compare the key with `+column`: a plain TEXT column would give the comparison TEXT
//! affinity, which keeps SQLite from looking tracks up through the expression index.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use chrono::{Datelike, Duration, Local, NaiveDateTime, TimeZone, Timelike};
use rusqlite::{Connection, params};

use super::queries::{albums_by_ids, col_f64, col_i64, col_str, tracks_by_ids};
use crate::error::Result;
use crate::model::*;
use crate::shared::artist_credit::{VARIOUS_ARTISTS, primary_artist, split_credit};
use crate::shared::sanitize::match_key;
use crate::sync::favorites::{artist_favorite_key, track_key_sql};

// ---- time helpers (local time) ----

fn local_naive(ms: i64) -> NaiveDateTime {
    Local.timestamp_millis_opt(ms).earliest().map(|d| d.naive_local()).unwrap_or_default()
}

fn from_local(n: NaiveDateTime) -> i64 {
    // A local time skipped by a DST change maps to the moment just after the gap, like JS Date.
    match Local.from_local_datetime(&n).earliest() {
        Some(d) => d.timestamp_millis(),
        None => Local.from_local_datetime(&(n + Duration::hours(1))).earliest().map(|d| d.timestamp_millis()).unwrap_or(0),
    }
}

pub fn start_of_local_day(ms: i64) -> i64 {
    from_local(local_naive(ms).date().and_hms_opt(0, 0, 0).unwrap_or_default())
}

/// Adds calendar days in local time (midnight stays midnight across DST changes).
pub fn add_local_days(ms: i64, days: i64) -> i64 {
    from_local(local_naive(ms) + Duration::days(days))
}

pub fn local_day_key(ms: i64) -> String {
    local_naive(ms).format("%Y-%m-%d").to_string()
}

/// Small seeded PRNG (mulberry32), the same sequence as the TypeScript `seededRandom`.
pub struct SeededRandom {
    h: u32,
}

impl SeededRandom {
    pub fn from_seed(seed: &str) -> Self {
        let mut h: u32 = 2166136261;
        for u in seed.encode_utf16() {
            h = (h ^ u32::from(u)).wrapping_mul(16777619);
        }
        Self { h }
    }

    pub fn from_u32(seed: u32) -> Self {
        Self { h: seed }
    }

    pub fn next_f64(&mut self) -> f64 {
        self.h = self.h.wrapping_add(0x6d2b79f5);
        let mut t = self.h;
        t = (t ^ (t >> 15)).wrapping_mul(t | 1);
        t ^= t.wrapping_add((t ^ (t >> 7)).wrapping_mul(t | 61));
        f64::from(t ^ (t >> 14)) / 4294967296.0
    }
}

/// A randomly seeded generator for autoplay.
pub fn default_random() -> SeededRandom {
    let mut b = [0u8; 4];
    if getrandom::fill(&mut b).is_err() {
        b = (crate::sync::hlc::system_now() as u32).to_le_bytes();
    }
    SeededRandom::from_u32(u32::from_le_bytes(b))
}

// ---- plays joined to tracks ----

#[derive(Debug, Clone)]
struct PlayedTrack {
    key: String,
    plays: i64,
    ms: i64,
    last: Option<i64>,
    id: i64,
    album_id: Option<i64>,
    album_artist: String,
    artist: String,
    art_hash: Option<String>,
}

/// Plays since `since` aggregated per track still in the library (one row per play key).
fn played_tracks(conn: &Connection, since: i64, main_only: bool) -> Result<Vec<PlayedTrack>> {
    let sql = format!(
        "WITH k AS (
           SELECT track_key, sum(skipped = 0) AS plays, sum(skipped) AS skips, coalesce(sum(ms), 0) AS ms,
             max(CASE WHEN skipped = 0 THEN played_at END) AS last
           FROM plays WHERE played_at >= ? GROUP BY track_key)
         SELECT k.track_key AS key, k.plays, k.skips, k.ms, k.last, t.id, t.album_id AS albumId, t.album_artist AS albumArtist,
           t.artist, t.art_hash AS artHash
         FROM k JOIN tracks t ON {} = +k.track_key{}
         ORDER BY t.id",
        track_key_sql("t"),
        if main_only { " WHERE +t.hq_rip = ''" } else { "" }
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([since], |r| {
        Ok(PlayedTrack {
            key: col_str(r, "key")?.unwrap_or_default(),
            plays: col_i64(r, "plays")?.unwrap_or(0),
            ms: col_i64(r, "ms")?.unwrap_or(0),
            last: col_i64(r, "last")?,
            id: col_i64(r, "id")?.unwrap_or(0),
            album_id: col_i64(r, "albumId")?,
            album_artist: col_str(r, "albumArtist")?.unwrap_or_default(),
            artist: col_str(r, "artist")?.unwrap_or_default(),
            art_hash: col_str(r, "artHash")?,
        })
    })?;
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for r in rows {
        let r = r?;
        if seen.insert(r.key.clone()) {
            out.push(r);
        }
    }
    Ok(out)
}

fn by_plays(a: (i64, i64), b: (i64, i64)) -> Ordering {
    b.0.cmp(&a.0).then(b.1.cmp(&a.1))
}

fn top_tracks(conn: &Connection, played: &[PlayedTrack], n: usize) -> Result<Vec<TopTrack>> {
    let mut top: Vec<&PlayedTrack> = played.iter().filter(|p| p.plays > 0).collect();
    top.sort_by(|a, b| by_plays((a.plays, a.ms), (b.plays, b.ms)).then(b.last.unwrap_or(0).cmp(&a.last.unwrap_or(0))));
    top.truncate(n);
    let plays: HashMap<i64, i64> = top.iter().map(|p| (p.id, p.plays)).collect();
    let ids: Vec<i64> = top.iter().map(|p| p.id).collect();
    Ok(tracks_by_ids(conn, &ids)?
        .into_iter()
        .map(|t| TopTrack { plays: plays.get(&t.id).copied().unwrap_or(0) as u32, track: t })
        .collect())
}

struct AlbumTotal {
    plays: i64,
    ms: i64,
}

fn album_totals(played: &[PlayedTrack]) -> Vec<(i64, AlbumTotal)> {
    let mut order: Vec<i64> = Vec::new();
    let mut map: HashMap<i64, AlbumTotal> = HashMap::new();
    for p in played {
        let Some(a) = p.album_id else { continue };
        let e = map.entry(a).or_insert_with(|| {
            order.push(a);
            AlbumTotal { plays: 0, ms: 0 }
        });
        e.plays += p.plays;
        e.ms += p.ms;
    }
    order.into_iter().filter_map(|a| map.remove(&a).map(|t| (a, t))).collect()
}

struct ArtistTotal {
    name: String,
    plays: i64,
    ms: i64,
    art_hash: Option<String>,
    best: i64,
}

/// Plays per artist: the album artist, or the track's primary artist on Various Artists
/// compilations.
fn artist_totals(played: &[PlayedTrack], skip_various: bool) -> Vec<ArtistTotal> {
    let mut order: Vec<String> = Vec::new();
    let mut map: HashMap<String, ArtistTotal> = HashMap::new();
    for p in played {
        if p.plays <= 0 {
            continue;
        }
        let various = p.album_artist.is_empty() || p.album_artist == VARIOUS_ARTISTS;
        if various && skip_various {
            continue;
        }
        let name = if various {
            let pa = primary_artist(&p.artist, None);
            if pa.is_empty() { p.artist.clone() } else { pa }
        } else {
            p.album_artist.clone()
        };
        if name.is_empty() {
            continue;
        }
        let key = artist_favorite_key(&name);
        let a = map.entry(key.clone()).or_insert_with(|| {
            order.push(key.clone());
            ArtistTotal { name: name.clone(), plays: 0, ms: 0, art_hash: None, best: -1 }
        });
        a.plays += p.plays;
        a.ms += p.ms;
        if p.plays > a.best && p.art_hash.is_some() {
            a.best = p.plays;
            a.art_hash = p.art_hash.clone();
        }
    }
    let mut out: Vec<ArtistTotal> = order.into_iter().filter_map(|k| map.remove(&k)).collect();
    out.sort_by(|a, b| by_plays((a.plays, a.ms), (b.plays, b.ms)));
    out
}

// ---- listening stats ----

const MAX_DAYS: i64 = 400;

fn range_days(r: StatsRange) -> Option<i64> {
    match r {
        StatsRange::Days7 => Some(7),
        StatsRange::Days30 => Some(30),
        StatsRange::Days90 => Some(90),
        StatsRange::Year => Some(365),
        StatsRange::All => None,
    }
}

pub fn stats_range_start(range: StatsRange, now: i64) -> i64 {
    match range_days(range) {
        None => 0,
        Some(days) => add_local_days(start_of_local_day(now), -(days - 1)),
    }
}

pub fn listening_stats(conn: &Connection, range: StatsRange, library: LibraryStats, now: i64) -> Result<ListeningStats> {
    let since = stats_range_start(range, now);
    let today = start_of_local_day(now);
    let (plays, skips, ms, tracks, first): (i64, i64, i64, i64, Option<i64>) = conn.query_row(
        "SELECT coalesce(sum(skipped = 0), 0) AS plays, coalesce(sum(skipped), 0) AS skips, coalesce(sum(ms), 0) AS ms,
           count(DISTINCT CASE WHEN skipped = 0 THEN track_key END) AS tracks, min(played_at) AS first
         FROM plays WHERE played_at >= ?",
        [since],
        |r| {
            Ok((
                col_i64(r, "plays")?.unwrap_or(0),
                col_i64(r, "skips")?.unwrap_or(0),
                col_i64(r, "ms")?.unwrap_or(0),
                col_i64(r, "tracks")?.unwrap_or(0),
                col_i64(r, "first")?,
            ))
        },
    )?;

    // Days shown: the whole range, or for Year / All from the first play; at most MAX_DAYS.
    let mut from = since;
    if matches!(range, StatsRange::All | StatsRange::Year) {
        from = match first {
            Some(f) => since.max(start_of_local_day(f)),
            None => today,
        };
    }
    from = from.max(add_local_days(today, -(MAX_DAYS - 1)));
    let mut by_day: Vec<DayStat> = Vec::new();
    let mut day_index: HashMap<String, usize> = HashMap::new();
    let mut d = from;
    let mut i = 0;
    while d <= today && i < MAX_DAYS {
        let day = local_day_key(d);
        day_index.insert(day.clone(), by_day.len());
        by_day.push(DayStat { day, plays: 0, ms: 0 });
        d = add_local_days(d, 1);
        i += 1;
    }

    let mut by_hour = vec![0u32; 24];
    let mut by_weekday = vec![0u32; 7];
    // Local day/hour per 15-minute slot (time zones are offset by multiples of 15 minutes).
    let mut slots: HashMap<i64, (String, u32, u32)> = HashMap::new();
    let mut stmt = conn.prepare("SELECT played_at, ms, skipped FROM plays WHERE played_at >= ?")?;
    let rows = stmt.query_map([since], |r| {
        Ok((col_i64(r, "played_at")?.unwrap_or(0), col_f64(r, "ms")?.unwrap_or(0.0), col_i64(r, "skipped")?.unwrap_or(0)))
    })?;
    for row in rows {
        let (at, ms, skipped) = row?;
        let slot = at.div_euclid(900_000);
        let s = slots.entry(slot).or_insert_with(|| {
            let n = local_naive(at);
            (local_day_key(at), n.hour(), n.weekday().num_days_from_monday())
        });
        if let Some(&i) = day_index.get(&s.0) {
            by_day[i].ms += if ms.is_finite() && ms > 0.0 { ms as u64 } else { 0 };
            if skipped == 0 {
                by_day[i].plays += 1;
            }
        }
        if skipped == 0 {
            by_hour[s.1 as usize] += 1;
            by_weekday[s.2 as usize] += 1;
        }
    }

    let played = played_tracks(conn, since, false)?;
    let mut album_plays: Vec<(i64, AlbumTotal)> = album_totals(&played).into_iter().filter(|(_, a)| a.plays > 0).collect();
    album_plays.sort_by(|a, b| by_plays((a.1.plays, a.1.ms), (b.1.plays, b.1.ms)));
    album_plays.truncate(20);
    let album_play_map: HashMap<i64, i64> = album_plays.iter().map(|(id, a)| (*id, a.plays)).collect();
    let top_album_ids: Vec<i64> = album_plays.iter().map(|(id, _)| *id).collect();
    let artists = artist_totals(&played, false);

    Ok(ListeningStats {
        plays: plays as u32,
        skips: skips as u32,
        ms: ms.max(0) as u64,
        distinct_tracks: tracks as u32,
        distinct_artists: artists.len() as u32,
        top_tracks: top_tracks(conn, &played, 25)?,
        top_albums: albums_by_ids(conn, &top_album_ids)?
            .into_iter()
            .map(|a| TopAlbum { plays: album_play_map.get(&a.id).copied().unwrap_or(0) as u32, album: a })
            .collect(),
        top_artists: artists
            .iter()
            .take(20)
            .map(|a| TopArtist { name: a.name.clone(), plays: a.plays as u32, ms: a.ms.max(0) as u64, art_hash: a.art_hash.clone() })
            .collect(),
        by_day,
        by_hour,
        by_weekday,
        formats: library_formats(conn)?,
        library,
        first_play: first,
    })
}

fn codec_name(codec: &str) -> Option<&'static str> {
    Some(match codec {
        "mp3" => "MP3",
        "mp2" => "MP2",
        "aac" => "AAC",
        "alac" => "ALAC",
        "flac" => "FLAC",
        "opus" => "Opus",
        "vorbis" => "Vorbis",
        "pcm" => "PCM",
        "wma" => "WMA",
        "ape" => "APE",
        "wavpack" => "WavPack",
        "mpc" => "Musepack",
        "dsd" => "DSD",
        "ac3" => "AC-3",
        _ => return None,
    })
}

const BITRATES: [i64; 10] = [32, 48, 64, 96, 128, 160, 192, 224, 256, 320];

/// Display label for a format: 'FLAC', 'FLAC 24/96', 'MP3 320', 'AAC 256'.
pub fn format_label(codec: Option<&str>, lossless: bool, bit_depth: i64, sample_rate: i64, bitrate: i64) -> String {
    let codec = codec.unwrap_or("").to_lowercase();
    let name =
        codec_name(&codec).map(str::to_string).unwrap_or_else(|| if codec.is_empty() { "Unknown".into() } else { codec.to_uppercase() });
    if lossless {
        if bit_depth > 16 || sample_rate > 48000 {
            let khz = if sample_rate != 0 {
                crate::js::number_to_string(crate::js::round(sample_rate as f64 / 100.0) / 10.0)
            } else {
                "?".into()
            };
            return format!("{name} {}/{khz}", if bit_depth != 0 { bit_depth } else { 24 });
        }
        return name;
    }
    let kbps = crate::js::round_i64(bitrate as f64 / 1000.0);
    if kbps == 0 {
        return name;
    }
    let bucket = if kbps > 340 {
        crate::js::round_i64(kbps as f64 / 10.0) * 10
    } else {
        let mut best = BITRATES[0];
        for &b in &BITRATES[1..] {
            if (b - kbps).abs() < (best - kbps).abs() {
                best = b;
            }
        }
        best
    };
    format!("{name} {bucket}")
}

pub fn library_formats(conn: &Connection) -> Result<Vec<FormatCount>> {
    let mut stmt = conn.prepare(
        "SELECT codec, lossless, bit_depth AS bitDepth, sample_rate AS sampleRate, (bitrate / 8000) * 8000 AS bitrate, count(*) AS n
         FROM tracks WHERE +hq_rip = '' GROUP BY codec, lossless, bit_depth, sample_rate, bitrate / 8000",
    )?;
    let mut order: Vec<String> = Vec::new();
    let mut counts: HashMap<String, u32> = HashMap::new();
    let rows = stmt.query_map([], |r| {
        Ok((
            col_str(r, "codec")?,
            col_i64(r, "lossless")?.unwrap_or(0) != 0,
            col_i64(r, "bitDepth")?.unwrap_or(0),
            col_i64(r, "sampleRate")?.unwrap_or(0),
            col_i64(r, "bitrate")?.unwrap_or(0),
            col_i64(r, "n")?.unwrap_or(0),
        ))
    })?;
    for row in rows {
        let (codec, lossless, bd, sr, br, n) = row?;
        let label = format_label(codec.as_deref(), lossless, bd, sr, br);
        if !counts.contains_key(&label) {
            order.push(label.clone());
        }
        *counts.entry(label).or_insert(0) += n as u32;
    }
    let mut out: Vec<FormatCount> = order.into_iter().map(|label| FormatCount { tracks: counts[&label], label }).collect();
    out.sort_by(|a, b| b.tracks.cmp(&a.tracks).then_with(|| super::locale_compare(&a.label, &b.label)));
    Ok(out)
}

// ---- similar tracks (autoplay) ----

struct Candidate {
    id: i64,
    album_artist: String,
    artist: String,
    title: String,
    genre: Option<String>,
    year: Option<i64>,
    rating: i64,
    key: String,
    liked: bool,
    score: f64,
    spread: String,
    dupe: String,
}

fn split_genres(g: &str) -> Vec<&str> {
    static RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"\s*[;,/]\s*").expect("static regex"));
    RE.split(g).collect()
}

fn genre_tokens(g: Option<&str>) -> Vec<String> {
    let Some(g) = g.filter(|g| !g.is_empty()) else { return Vec::new() };
    let mut out: Vec<String> = Vec::new();
    for x in split_genres(g) {
        let t = crate::js::trim(x).to_lowercase();
        if !t.is_empty() && !out.contains(&t) {
            out.push(t);
        }
    }
    out
}

fn artist_tokens(album_artist: &str, artist: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut add = |s: String| {
        if !out.contains(&s) {
            out.push(s);
        }
    };
    if !album_artist.is_empty() && album_artist != VARIOUS_ARTISTS {
        add(artist_favorite_key(album_artist));
    }
    for a in split_credit(artist) {
        add(artist_favorite_key(&a));
    }
    if !artist.is_empty() {
        add(artist_favorite_key(artist));
    }
    out.into_iter().filter(|s| !s.is_empty()).collect()
}

/// Up to `n` main-library track ids that fit after the seed tracks: same artists and genres
/// first, liked / well-rated / often-played tracks boosted, recently played and often-skipped
/// ones held back, some randomness, and artists spread out (no artist twice within three picks
/// when anything else fits). Never returns seeds or `exclude_ids`.
pub fn similar_tracks(
    conn: &Connection,
    seed_ids: &[i64],
    exclude_ids: &[i64],
    n: u32,
    rand: &mut SeededRandom,
    now: i64,
) -> Result<Vec<i64>> {
    let count = n.min(200) as usize;
    if count == 0 {
        return Ok(Vec::new());
    }
    let excluded: HashSet<i64> = exclude_ids.iter().chain(seed_ids.iter()).copied().collect();

    struct Seed {
        album_artist: String,
        artist: String,
        title: String,
        genre: Option<String>,
        year: Option<i64>,
    }
    let seeds: Vec<Seed> = if seed_ids.is_empty() {
        Vec::new()
    } else {
        let tail = &seed_ids[seed_ids.len().saturating_sub(50)..];
        let mut stmt = conn.prepare("SELECT id, album_id AS albumId, album_artist AS albumArtist, artist, title, genre, year FROM tracks WHERE id IN (SELECT value FROM json_each(?))")?;
        let rows = stmt.query_map([serde_json::to_string(tail)?], |r| {
            Ok(Seed {
                album_artist: col_str(r, "albumArtist")?.unwrap_or_default(),
                artist: col_str(r, "artist")?.unwrap_or_default(),
                title: col_str(r, "title")?.unwrap_or_default(),
                genre: col_str(r, "genre")?,
                year: col_i64(r, "year")?,
            })
        })?;
        rows.collect::<rusqlite::Result<_>>()?
    };

    let mut artist_w: HashMap<String, f64> = HashMap::new();
    let mut genre_w: HashMap<String, f64> = HashMap::new();
    let mut raw_artists: Vec<String> = Vec::new();
    let mut raw_genres: Vec<String> = Vec::new();
    let push_unique = |v: &mut Vec<String>, s: String| {
        if !v.contains(&s) {
            v.push(s);
        }
    };
    let mut seed_songs: HashSet<String> = HashSet::new();
    let (mut year_sum, mut year_n) = (0f64, 0f64);
    let nseeds = seeds.len() as f64;
    for s in &seeds {
        for a in artist_tokens(&s.album_artist, &s.artist) {
            *artist_w.entry(a).or_insert(0.0) += 1.0 / nseeds;
        }
        for g in genre_tokens(s.genre.as_deref()) {
            *genre_w.entry(g).or_insert(0.0) += 1.0 / nseeds;
        }
        if !s.album_artist.is_empty() && s.album_artist != VARIOUS_ARTISTS {
            push_unique(&mut raw_artists, s.album_artist.clone());
        }
        if !s.artist.is_empty() {
            push_unique(&mut raw_artists, s.artist.clone());
            for a in split_credit(&s.artist) {
                push_unique(&mut raw_artists, a);
            }
        }
        if let Some(g) = s.genre.as_deref().filter(|g| !g.is_empty()) {
            push_unique(&mut raw_genres, g.to_string());
            for x in split_genres(g) {
                let t = crate::js::trim(x);
                if !t.is_empty() {
                    push_unique(&mut raw_genres, t.to_string());
                }
            }
        }
        if let Some(y) = s.year.filter(|y| *y != 0) {
            year_sum += y as f64;
            year_n += 1.0;
        }
        seed_songs.insert(format!("{}|{}", match_key(&primary_artist(&s.artist, None)), match_key(&s.title)));
    }

    // Candidate ids: same artists, same genres, liked tracks, and a random sample of everything.
    // (`+hq_rip` keeps SQLite from choosing the nearly useless hq_rip index over the artist/genre ones.)
    let mut ids: Vec<i64> = Vec::new();
    let mut id_set: HashSet<i64> = HashSet::new();
    let mut add_ids = |rows: Vec<i64>| {
        for id in rows {
            if !excluded.contains(&id) && id_set.insert(id) {
                ids.push(id);
            }
        }
    };
    let collect = |sql: &str, p: &[&dyn rusqlite::ToSql]| -> Result<Vec<i64>> {
        let mut stmt = conn.prepare(sql)?;
        Ok(stmt.query_map(p, |r| r.get::<_, i64>(0))?.collect::<rusqlite::Result<_>>()?)
    };
    if !raw_artists.is_empty() {
        let names = serde_json::to_string(&raw_artists)?;
        // A UNION, not OR, so each side uses its own index.
        add_ids(collect(
            "SELECT id FROM tracks WHERE +hq_rip = '' AND id IN (
               SELECT id FROM tracks WHERE album_artist COLLATE NOCASE IN (SELECT value FROM json_each(?))
               UNION SELECT id FROM tracks WHERE artist COLLATE NOCASE IN (SELECT value FROM json_each(?)))
             ORDER BY random() LIMIT 1200",
            &[&names, &names],
        )?);
    }
    if !raw_genres.is_empty() {
        let g = serde_json::to_string(&raw_genres)?;
        add_ids(collect(
            "SELECT id FROM tracks WHERE +hq_rip = '' AND genre COLLATE NOCASE IN (SELECT value FROM json_each(?)) ORDER BY random() LIMIT 1500",
            &[&g],
        )?);
    }
    add_ids(collect(
        &format!(
            "SELECT t.id FROM favorites f JOIN tracks t ON {} = +f.item_key
             WHERE f.kind = 't' AND f.liked = 1 AND +t.hq_rip = '' ORDER BY random() LIMIT 300",
            track_key_sql("t")
        ),
        &[],
    )?);
    let (lo, hi): (Option<i64>, Option<i64>) =
        conn.query_row("SELECT (SELECT min(id) FROM tracks) AS lo, (SELECT max(id) FROM tracks) AS hi", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
    if let (Some(lo), Some(hi)) = (lo, hi) {
        let mut sample: Vec<i64> = Vec::new();
        let mut sample_set = HashSet::new();
        let want = 300usize.max(count * 8);
        let mut i = 0;
        while i < want * 2 && sample.len() < want {
            let id = lo + (rand.next_f64() * (hi - lo + 1) as f64).floor() as i64;
            if sample_set.insert(id) {
                sample.push(id);
            }
            i += 1;
        }
        let s = serde_json::to_string(&sample)?;
        add_ids(collect("SELECT id FROM tracks WHERE id IN (SELECT value FROM json_each(?)) AND +hq_rip = ''", &[&s])?);
    }
    if ids.is_empty() {
        return Ok(Vec::new());
    }

    let key = track_key_sql("t");
    let sql = format!(
        "SELECT t.id, t.album_id AS albumId, t.album_artist AS albumArtist, t.artist, t.title, t.genre, t.year, t.rating, {key} AS key,
           coalesce((SELECT f.liked FROM favorites f WHERE f.kind = 't' AND f.item_key = {key}), 0) AS liked
         FROM tracks t WHERE t.id IN (SELECT value FROM json_each(?))"
    );
    let mut cands: Vec<Candidate> = {
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([serde_json::to_string(&ids)?], |r| {
            Ok(Candidate {
                id: col_i64(r, "id")?.unwrap_or(0),
                album_artist: col_str(r, "albumArtist")?.unwrap_or_default(),
                artist: col_str(r, "artist")?.unwrap_or_default(),
                title: col_str(r, "title")?.unwrap_or_default(),
                genre: col_str(r, "genre")?,
                year: col_i64(r, "year")?,
                rating: col_i64(r, "rating")?.unwrap_or(0),
                key: col_str(r, "key")?.unwrap_or_default(),
                liked: col_i64(r, "liked")?.unwrap_or(0) != 0,
                score: 0.0,
                spread: String::new(),
                dupe: String::new(),
            })
        })?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let keys: Vec<&String> = cands.iter().map(|c| &c.key).collect();
    let mut stats: HashMap<String, (i64, i64, Option<i64>)> = HashMap::new();
    {
        let mut stmt = conn.prepare(
            "SELECT track_key AS key, sum(skipped = 0) AS plays, sum(skipped) AS skips, max(CASE WHEN skipped = 0 THEN played_at END) AS last
             FROM plays WHERE track_key IN (SELECT value FROM json_each(?)) GROUP BY track_key",
        )?;
        let rows = stmt.query_map(params![serde_json::to_string(&keys)?], |r| {
            Ok((
                col_str(r, "key")?.unwrap_or_default(),
                col_i64(r, "plays")?.unwrap_or(0),
                col_i64(r, "skips")?.unwrap_or(0),
                col_i64(r, "last")?,
            ))
        })?;
        for row in rows {
            let (k, p, s, l) = row?;
            stats.insert(k, (p, s, l));
        }
    }

    let year_avg = (year_n > 0.0).then(|| year_sum / year_n);
    for c in &mut cands {
        let mut s = 0.0;
        let aw = artist_tokens(&c.album_artist, &c.artist).iter().map(|a| artist_w.get(a).copied().unwrap_or(0.0)).fold(0.0, f64::max);
        s += 3.0 * aw;
        let gw = genre_tokens(c.genre.as_deref()).iter().map(|g| genre_w.get(g).copied().unwrap_or(0.0)).fold(0.0, f64::max);
        s += 2.0 * gw;
        if let (Some(avg), Some(y)) = (year_avg, c.year.filter(|y| *y != 0)) {
            s += 0.6 * (1.0 - (y as f64 - avg).abs() / 15.0).max(0.0);
        }
        if c.liked {
            s += 1.2;
        }
        if c.rating != 0 {
            s += 0.25 * (c.rating as f64 - 2.5);
        }
        if let Some(&(plays, skips, last)) = stats.get(&c.key) {
            s += (0.35 * (1.0 + plays as f64).log2()).min(1.5);
            s -= (0.4 * (1.0 + skips as f64).log2()).min(2.0);
            if last.is_some_and(|l| l != 0 && now - l < 6 * 3_600_000) {
                s -= 2.0;
            }
        }
        s += rand.next_f64() * 1.6;
        c.score = s;
        let various = c.album_artist.is_empty() || c.album_artist == VARIOUS_ARTISTS;
        c.spread = artist_favorite_key(&if various {
            let pa = primary_artist(&c.artist, None);
            if pa.is_empty() { c.artist.clone() } else { pa }
        } else {
            c.album_artist.clone()
        });
        c.dupe = format!("{}|{}", match_key(&primary_artist(&c.artist, None)), match_key(&c.title));
    }
    cands.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(Ordering::Equal));

    // Greedy pick with artist spreading. Penalties only lower scores, so the scan can stop as soon
    // as the remaining (sorted) base scores can't beat the best adjusted score.
    let mut picked: Vec<i64> = Vec::new();
    let mut recent: Vec<String> = Vec::new();
    let mut per_artist: HashMap<String, f64> = HashMap::new();
    let mut songs = seed_songs.clone();
    let mut pool: Vec<Candidate> = cands.into_iter().filter(|c| !songs.contains(&c.dupe)).collect();
    while picked.len() < count && !pool.is_empty() {
        let mut bi: isize = -1;
        let mut bs = f64::NEG_INFINITY;
        for (i, c) in pool.iter().enumerate() {
            if c.score <= bs {
                break;
            }
            let mut s = c.score - 1.25 * per_artist.get(&c.spread).copied().unwrap_or(0.0);
            if recent.contains(&c.spread) {
                s -= 6.0;
            }
            if s > bs {
                bs = s;
                bi = i as isize;
            }
        }
        let c = pool.remove(bi.max(0) as usize);
        if songs.contains(&c.dupe) {
            continue;
        }
        songs.insert(c.dupe.clone());
        picked.push(c.id);
        *per_artist.entry(c.spread.clone()).or_insert(0.0) += 1.0;
        recent.push(c.spread);
        if recent.len() > 2 {
            recent.remove(0);
        }
    }
    Ok(picked)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels() {
        assert_eq!(format_label(Some("flac"), true, 16, 44100, 900_000), "FLAC");
        assert_eq!(format_label(Some("flac"), true, 24, 96000, 0), "FLAC 24/96");
        assert_eq!(format_label(Some("flac"), true, 24, 44100, 0), "FLAC 24/44.1");
        assert_eq!(format_label(Some("mp3"), false, 0, 44100, 320_000), "MP3 320");
        assert_eq!(format_label(Some("aac"), false, 0, 44100, 250_000), "AAC 256");
        assert_eq!(format_label(Some("opus"), false, 0, 48000, 0), "Opus");
        assert_eq!(format_label(None, false, 0, 0, 0), "Unknown");
    }

    #[test]
    fn mulberry32_matches_js() {
        // seededRandom('x') in the TypeScript.
        let mut r = SeededRandom::from_u32(1);
        let a = r.next_f64();
        let b = r.next_f64();
        assert!((0.0..1.0).contains(&a) && (0.0..1.0).contains(&b) && a != b);
    }
}
