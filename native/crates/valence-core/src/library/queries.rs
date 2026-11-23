//! Read-side queries backing the library views (port of `src/main/library/queries.ts`).

use std::collections::{HashMap, HashSet};
use std::path::Path;

use rusqlite::types::{Value as SqlValue, ValueRef};
use rusqlite::{Connection, OptionalExtension, Row, params_from_iter};
use unicode_normalization::UnicodeNormalization;

use crate::error::Result;
use crate::model::*;
use crate::sync::favorites::{artist_favorite_key, track_key_sql};

// ---- lenient column readers (the Electron build sometimes stored REAL in INTEGER columns) ----

pub(crate) fn col_i64(row: &Row, name: &str) -> rusqlite::Result<Option<i64>> {
    Ok(match row.get_ref(name)? {
        ValueRef::Integer(i) => Some(i),
        ValueRef::Real(f) => Some(crate::js::round_i64(f)),
        ValueRef::Text(t) => std::str::from_utf8(t).ok().and_then(|s| s.trim().parse().ok()),
        _ => None,
    })
}

pub(crate) fn col_f64(row: &Row, name: &str) -> rusqlite::Result<Option<f64>> {
    Ok(match row.get_ref(name)? {
        ValueRef::Integer(i) => Some(i as f64),
        ValueRef::Real(f) => Some(f),
        ValueRef::Text(t) => std::str::from_utf8(t).ok().and_then(|s| s.trim().parse().ok()),
        _ => None,
    })
}

pub(crate) fn col_str(row: &Row, name: &str) -> rusqlite::Result<Option<String>> {
    Ok(match row.get_ref(name)? {
        ValueRef::Text(t) => Some(String::from_utf8_lossy(t).into_owned()),
        ValueRef::Integer(i) => Some(i.to_string()),
        ValueRef::Real(f) => Some(crate::js::number_to_string(f)),
        _ => None,
    })
}

fn u32_of(v: Option<i64>) -> Option<u32> {
    v.map(|x| x.clamp(0, i64::from(u32::MAX)) as u32)
}

/// SQL condition for one half of the library on a table alias with an hq_rip column (tracks or
/// albums), or None for both. `kinds` narrows rips to some collections (SiIvaGunner, SGFR, YouTube).
pub fn collection_where(alias: &str, c: LibraryCollection, kinds: Option<&[String]>, params: Option<&mut Vec<SqlValue>>) -> Option<String> {
    match c {
        LibraryCollection::All => None,
        LibraryCollection::Main => Some(format!("{alias}.hq_rip = ''")),
        LibraryCollection::Rips => match (kinds.filter(|k| !k.is_empty()), params) {
            (Some(kinds), Some(params)) => {
                params.push(SqlValue::Text(serde_json::to_string(kinds).unwrap_or_else(|_| "[]".into())));
                Some(format!("{alias}.hq_rip IN (SELECT value FROM json_each(?))"))
            }
            _ => Some(format!("{alias}.hq_rip <> ''")),
        },
    }
}

const TRACK_SELECT: &str = "
  SELECT t.*, coalesce(ps.play_count, 0) AS play_count, ps.last_played AS last_played,
    coalesce(fv.liked, 0) AS liked, CASE WHEN fv.liked = 1 THEN fv.at END AS liked_at
  FROM tracks t
  LEFT JOIN play_stats ps ON ps.track_key = coalesce(t.valence_id, 'path:' || t.rel_path)
  LEFT JOIN favorites fv ON fv.kind = 't' AND fv.item_key = coalesce(t.valence_id, 'path:' || t.rel_path)";

/// Condition: the track on alias `t` is liked (`+item_key` has no affinity, so the
/// tracks_item_key index applies).
pub fn track_liked_sql() -> String {
    format!("{} IN (SELECT +item_key FROM favorites WHERE kind = 't' AND liked = 1)", track_key_sql("t"))
}

/// Condition: the album on alias `a` is liked.
pub const ALBUM_LIKED_SQL: &str = "a.album_key IN (SELECT item_key FROM favorites WHERE kind = 'a' AND liked = 1)";

fn lyrics_kind(s: Option<String>) -> LyricsKind {
    match s.as_deref() {
        Some("plain") => LyricsKind::Plain,
        Some("synced") => LyricsKind::Synced,
        _ => LyricsKind::None,
    }
}

pub fn to_track_row(r: &Row) -> rusqlite::Result<TrackRow> {
    Ok(TrackRow {
        id: col_i64(r, "id")?.unwrap_or(0),
        valence_id: col_str(r, "valence_id")?,
        rel_path: col_str(r, "rel_path")?.unwrap_or_default(),
        title: col_str(r, "title")?.unwrap_or_default(),
        artist: col_str(r, "artist")?.unwrap_or_default(),
        album: col_str(r, "album")?.unwrap_or_default(),
        album_artist: col_str(r, "album_artist")?.unwrap_or_default(),
        track_no: u32_of(col_i64(r, "track_no")?),
        track_total: u32_of(col_i64(r, "track_total")?),
        disc_no: u32_of(col_i64(r, "disc_no")?),
        disc_total: u32_of(col_i64(r, "disc_total")?),
        year: col_i64(r, "year")?.map(|y| y as i32),
        date: col_str(r, "date")?,
        genre: col_str(r, "genre")?,
        duration_ms: col_i64(r, "duration_ms")?.unwrap_or(0).max(0) as u64,
        codec: col_str(r, "codec")?.unwrap_or_default(),
        bitrate: u32_of(col_i64(r, "bitrate")?).unwrap_or(0),
        sample_rate: u32_of(col_i64(r, "sample_rate")?).unwrap_or(0),
        lossless: col_i64(r, "lossless")?.unwrap_or(0) != 0,
        rating: col_i64(r, "rating")?.unwrap_or(0).clamp(0, 5) as u8,
        album_id: col_i64(r, "album_id")?,
        art_hash: col_str(r, "art_hash")?,
        added_at: col_i64(r, "added_at")?.unwrap_or(0),
        lyrics_kind: lyrics_kind(col_str(r, "lyrics_kind")?),
        play_count: u32_of(col_i64(r, "play_count")?).unwrap_or(0),
        last_played: col_i64(r, "last_played")?,
        isrc: col_str(r, "isrc")?,
        tidal_track_id: col_str(r, "tidal_track_id")?,
        bandcamp_item_id: col_str(r, "bandcamp_item_id")?,
        source: col_str(r, "source")?,
        rg_track_gain: col_f64(r, "rg_track_gain")?,
        rg_track_peak: col_f64(r, "rg_track_peak")?,
        rg_album_gain: col_f64(r, "rg_album_gain")?,
        rg_album_peak: col_f64(r, "rg_album_peak")?,
        compilation: col_i64(r, "compilation")?.unwrap_or(0) != 0,
        hq_rip: col_str(r, "hq_rip")?.unwrap_or_default(),
        composer: col_str(r, "composer")?,
        rip_game: col_str(r, "rip_game")?,
        youtube_video_id: col_str(r, "youtube_video_id")?,
        liked: col_i64(r, "liked")?.unwrap_or(0) != 0,
        liked_at: col_i64(r, "liked_at")?,
    })
}

fn sort_column(key: TrackSortKey) -> Option<&'static str> {
    Some(match key {
        TrackSortKey::Title => "coalesce(t.title_sort, t.title) COLLATE NOCASE",
        TrackSortKey::Artist => "coalesce(t.artist_sort, t.artist) COLLATE NOCASE",
        TrackSortKey::Album => "coalesce(t.album_sort, t.album) COLLATE NOCASE",
        TrackSortKey::AlbumArtist => "coalesce(t.album_artist_sort, t.album_artist) COLLATE NOCASE",
        TrackSortKey::Year => "t.year",
        TrackSortKey::Genre => "t.genre COLLATE NOCASE",
        TrackSortKey::DurationMs => "t.duration_ms",
        TrackSortKey::Rating => "t.rating",
        TrackSortKey::AddedAt => "t.added_at",
        TrackSortKey::PlayCount => "play_count",
        TrackSortKey::LastPlayed => "last_played",
        TrackSortKey::Bitrate => "t.bitrate",
        TrackSortKey::TrackNo => "t.track_no",
        TrackSortKey::Codec => "t.codec",
        TrackSortKey::RipGame => "t.rip_game COLLATE NOCASE",
        TrackSortKey::Composer => "t.composer COLLATE NOCASE",
        TrackSortKey::LikedAt => "liked_at",
        // Not sortable in the Electron build either (the query keeps its default order).
        TrackSortKey::DiscNo => return None,
    })
}

const ALBUM_ORDER: &str = "coalesce(t.album_artist_sort, t.album_artist) COLLATE NOCASE, t.year, t.album COLLATE NOCASE, coalesce(t.disc_no, 1), coalesce(t.track_no, 9999), t.title COLLATE NOCASE";

fn is_letter_or_number(c: char) -> bool {
    static RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"^[\p{L}\p{N}]$").expect("static regex"));
    let mut buf = [0u8; 4];
    RE.is_match(c.encode_utf8(&mut buf))
}

/// Turns free text into an FTS5 prefix query ("daft pun" -> `"daft"* "pun"*`).
pub fn fts_query(text: &str) -> Option<String> {
    let norm: String = text.nfkc().collect();
    let terms: Vec<&str> = norm.split(|c: char| !is_letter_or_number(c)).filter(|s| !s.is_empty()).take(8).collect();
    if terms.is_empty() {
        return None;
    }
    Some(terms.iter().map(|t| format!("\"{}\"*", t.replace('"', ""))).collect::<Vec<_>>().join(" "))
}

/// Recently and most played list the top 100 songs, as on the phone.
const PLAYED_TOP: u32 = 100;

fn now_ms() -> i64 {
    crate::sync::hlc::system_now() as i64
}

pub fn query_tracks(conn: &Connection, q: &TrackQuery) -> Result<TracksPage> {
    let mut wh: Vec<String> = Vec::new();
    let mut params: Vec<SqlValue> = Vec::new();
    let default_coll = if q.album_id.is_some()
        || q.playlist_id.as_deref().is_some_and(|p| !p.is_empty())
        || q.liked == Some(true)
        || q.rip_game.as_deref().is_some_and(|g| !g.is_empty())
    {
        LibraryCollection::All
    } else {
        LibraryCollection::Main
    };
    if let Some(c) = collection_where("t", q.collection.unwrap_or(default_coll), q.rip_kinds.as_deref(), Some(&mut params)) {
        wh.push(c);
    }
    if let Some(search) = q.search.as_deref().filter(|s| !s.is_empty())
        && let Some(fts) = fts_query(search)
    {
        wh.push("t.id IN (SELECT rowid FROM tracks_fts WHERE tracks_fts MATCH ?)".into());
        params.push(SqlValue::Text(fts));
    }
    if let Some(id) = q.album_id {
        wh.push("t.album_id = ?".into());
        params.push(SqlValue::Integer(id));
    }
    if let Some(aa) = q.album_artist.as_deref().filter(|s| !s.is_empty()) {
        wh.push("t.album_artist = ? COLLATE NOCASE".into());
        params.push(SqlValue::Text(aa.into()));
    }
    if let Some(a) = q.artist.as_deref().filter(|s| !s.is_empty()) {
        wh.push("(t.artist = ? COLLATE NOCASE OR t.album_artist = ? COLLATE NOCASE OR t.artists_json LIKE ?)".into());
        let json = serde_json::to_string(a).unwrap_or_default();
        params.push(SqlValue::Text(a.into()));
        params.push(SqlValue::Text(a.into()));
        params.push(SqlValue::Text(format!("%{}%", &json[1..json.len() - 1])));
    }
    if let Some(g) = q.genre.as_deref().filter(|s| !s.is_empty()) {
        wh.push("t.genre = ? COLLATE NOCASE".into());
        params.push(SqlValue::Text(g.into()));
    }
    let rip_game = q.rip_game.as_deref().filter(|s| !s.is_empty());
    if let Some(g) = rip_game {
        wh.push("t.hq_rip <> '' AND t.rip_game = ? COLLATE NOCASE".into());
        params.push(SqlValue::Text(g.into()));
    }
    let playlist = q.playlist_id.as_deref().filter(|s| !s.is_empty());
    if let Some(p) = playlist {
        wh.push("t.rel_path IN (SELECT rel_path FROM playlist_items WHERE playlist_id = ?)".into());
        params.push(SqlValue::Text(p.into()));
    }
    let recently_added = q.recently_added == Some(true);
    if recently_added {
        wh.push("t.added_at > ?".into());
        params.push(SqlValue::Integer(now_ms() - 30 * 24 * 3600 * 1000));
    }
    let liked = q.liked == Some(true);
    if liked {
        wh.push(track_liked_sql());
    }
    match q.played {
        Some(PlayedFilter::Most) => wh.push("coalesce(ps.play_count, 0) > 0".into()),
        Some(PlayedFilter::Recent) => wh.push("ps.last_played IS NOT NULL".into()),
        Some(PlayedFilter::Never) => wh.push("coalesce(ps.play_count, 0) = 0".into()),
        None => {}
    }
    let w = if wh.is_empty() { String::new() } else { format!("WHERE {}", wh.join(" AND ")) };
    let mut order = ALBUM_ORDER.to_string();
    if let Some(p) = playlist {
        order = format!(
            "(SELECT min(pos) FROM playlist_items pi WHERE pi.playlist_id = '{}' AND pi.rel_path = t.rel_path)",
            p.replace('\'', "''")
        );
    }
    if recently_added {
        order = format!("t.added_at DESC, {ALBUM_ORDER}");
    }
    if liked {
        order = format!("liked_at DESC, {ALBUM_ORDER}");
    }
    if rip_game.is_some() {
        order = "t.youtube_uploaded IS NULL, t.youtube_uploaded, coalesce(t.title_sort, t.title) COLLATE NOCASE".into();
    }
    match q.played {
        Some(PlayedFilter::Most) => order = "play_count DESC, last_played DESC".into(),
        Some(PlayedFilter::Recent) => order = "last_played DESC".into(),
        Some(PlayedFilter::Never) => order = "coalesce(t.title_sort, t.title) COLLATE NOCASE".into(),
        None => {}
    }
    if let Some(sort) = q.sort
        && let Some(col) = sort_column(sort.key)
    {
        order = format!("{col} {}, {ALBUM_ORDER}", if sort.dir == SortDir::Desc { "DESC" } else { "ASC" });
    }
    // The played filters read play_stats, so the count needs the same join.
    let from = if q.played.is_some() {
        format!("tracks t LEFT JOIN play_stats ps ON ps.track_key = {}", track_key_sql("t"))
    } else {
        "tracks t".into()
    };
    let mut total: i64 = conn.query_row(&format!("SELECT count(*) n FROM {from} {w}"), params_from_iter(params.iter()), |r| r.get(0))?;
    let mut limit = i64::from(q.limit.unwrap_or(100_000));
    let offset = i64::from(q.offset.unwrap_or(0));
    // Recently and most played are top-100 lists (the phone's too).
    if matches!(q.played, Some(PlayedFilter::Most) | Some(PlayedFilter::Recent)) {
        total = total.min(i64::from(PLAYED_TOP));
        limit = limit.min(total - offset).max(0);
    }
    let mut all = params.clone();
    all.push(SqlValue::Integer(limit));
    all.push(SqlValue::Integer(offset));
    let mut stmt = conn.prepare(&format!("{TRACK_SELECT} {w} ORDER BY {order} LIMIT ? OFFSET ?"))?;
    let rows = stmt.query_map(params_from_iter(all.iter()), to_track_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(TracksPage { rows, total: total.max(0) as u32 })
}

/// The listening history: every play from every device (skips left out), newest first, with the
/// song it was. Plays of songs no longer in the library are dropped.
pub fn listening_history(conn: &Connection, limit: u32) -> Result<Vec<HistoryEntry>> {
    let sql = format!(
        "SELECT p.track_key, p.played_at, p.device_id FROM plays p
         WHERE p.skipped = 0 AND p.track_key IN (SELECT {} FROM tracks t)
         ORDER BY p.played_at DESC LIMIT ?",
        track_key_sql("t")
    );
    let plays: Vec<(String, i64, String)> = conn
        .prepare(&sql)?
        .query_map([limit], |r| Ok((r.get(0)?, col_i64(r, "played_at")?.unwrap_or(0), r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    if plays.is_empty() {
        return Ok(Vec::new());
    }
    let mut keys: Vec<&String> = Vec::new();
    let mut seen = HashSet::new();
    for (k, _, _) in &plays {
        if seen.insert(k) {
            keys.push(k);
        }
    }
    let sql = format!("{TRACK_SELECT} WHERE {} IN (SELECT value FROM json_each(?))", track_key_sql("t"));
    let mut by_key: HashMap<String, TrackRow> = HashMap::new();
    let mut stmt = conn.prepare(&sql)?;
    for row in stmt.query_map([serde_json::to_string(&keys)?], to_track_row)? {
        let t = row?;
        by_key.insert(crate::sync::favorites::track_key(t.valence_id.as_deref(), &t.rel_path), t);
    }
    Ok(plays
        .into_iter()
        .filter_map(|(k, played_at, device_id)| by_key.get(&k).map(|t| HistoryEntry { track: t.clone(), played_at, device_id }))
        .collect())
}

/// Games that have rips, with how many and a cover (SiivaGunner → Games, as on the phone).
pub fn rip_games(conn: &Connection) -> Result<Vec<RipGameRow>> {
    let mut stmt = conn.prepare(
        "SELECT t.rip_game AS name, count(*) AS n, max(t.art_hash) AS art
         FROM tracks t WHERE t.hq_rip <> '' AND t.rip_game IS NOT NULL AND t.rip_game <> ''
         GROUP BY t.rip_game COLLATE NOCASE ORDER BY t.rip_game COLLATE NOCASE",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(RipGameRow {
            name: col_str(r, "name")?.unwrap_or_default(),
            track_count: u32_of(col_i64(r, "n")?).unwrap_or(0),
            art_hash: col_str(r, "art")?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Lower case without accents, so "pokemon" finds "Pokémon".
fn fold(s: &str) -> String {
    let no_marks: String = s.nfkd().filter(|c| !unicode_normalization::char::is_combining_mark(*c)).collect();
    no_marks.to_lowercase()
}

fn words(s: &str) -> Vec<String> {
    fold(s).split(|c: char| !is_letter_or_number(c)).filter(|w| !w.is_empty()).map(str::to_string).collect()
}

/// Games whose name has a word starting with each search word (as FTS matches), most rips first.
pub fn search_rip_games(conn: &Connection, text: &str, limit: usize) -> Result<Vec<RipGameRow>> {
    let terms: Vec<String> = words(text).into_iter().take(8).collect();
    if terms.is_empty() {
        return Ok(Vec::new());
    }
    let mut out: Vec<RipGameRow> = rip_games(conn)?
        .into_iter()
        .filter(|g| {
            let name = words(&g.name);
            terms.iter().all(|t| name.iter().any(|w| w.starts_with(t.as_str())))
        })
        .collect();
    out.sort_by_key(|g| std::cmp::Reverse(g.track_count));
    out.truncate(limit);
    Ok(out)
}

/// The search box, for one half of the library (or both): songs (the first 50, and how many in
/// all), albums, artists and, for rips, games. A rip album (a season or volume) only matches on
/// its own title, since nearly any search would otherwise turn up every season.
pub fn search_library(conn: &Connection, text: &str, collection: LibraryCollection) -> Result<SearchResult> {
    let page =
        query_tracks(conn, &TrackQuery { search: Some(text.into()), limit: Some(50), collection: Some(collection), ..Default::default() })?;
    let albums = if collection == LibraryCollection::Rips {
        match fts_query(text) {
            Some(fts) => {
                let sql = format!(
                    "{ALBUM_SELECT} WHERE a.hq_rip <> '' AND a.id IN (SELECT album_id FROM tracks WHERE id IN (SELECT rowid FROM tracks_fts WHERE tracks_fts MATCH ?))
                     GROUP BY a.id ORDER BY a.year, a.title COLLATE NOCASE, a.id LIMIT 24"
                );
                conn.prepare(&sql)?
                    .query_map([format!("{{album album_artist}} : ({fts})")], to_album_row)?
                    .collect::<rusqlite::Result<_>>()?
            }
            None => Vec::new(),
        }
    } else {
        query_albums(conn, &AlbumQuery { search: Some(text.into()), limit: Some(24), collection: Some(collection), ..Default::default() })?
    };
    let artists = if collection == LibraryCollection::Rips {
        // Every rip is by SiIvaGunner, so rips list games instead of artists.
        Vec::new()
    } else {
        let mut a = query_artists(conn, &ArtistQuery { search: Some(text.into()), collection: Some(collection), ..Default::default() })?;
        a.truncate(12);
        a
    };
    let games = if collection == LibraryCollection::Main { Vec::new() } else { search_rip_games(conn, text, 12)? };
    Ok(SearchResult { tracks: page.rows, track_total: page.total, albums, artists, games })
}

pub fn track_by_id(conn: &Connection, id: i64) -> Result<Option<TrackRow>> {
    Ok(conn.prepare_cached(&format!("{TRACK_SELECT} WHERE t.id = ?"))?.query_row([id], to_track_row).optional()?)
}

/// Tracks in the order given (unknown ids are skipped).
pub fn tracks_by_ids(conn: &Connection, ids: &[i64]) -> Result<Vec<TrackRow>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare_cached(&format!("{TRACK_SELECT} WHERE t.id IN (SELECT value FROM json_each(?))"))?;
    let mut by_id: HashMap<i64, TrackRow> = HashMap::new();
    for row in stmt.query_map([serde_json::to_string(ids)?], to_track_row)? {
        let t = row?;
        by_id.insert(t.id, t);
    }
    Ok(ids.iter().filter_map(|id| by_id.get(id).cloned()).collect())
}

pub fn to_album_row(r: &Row) -> rusqlite::Result<AlbumRow> {
    Ok(AlbumRow {
        id: col_i64(r, "id")?.unwrap_or(0),
        title: col_str(r, "title")?.unwrap_or_default(),
        album_artist: col_str(r, "album_artist")?.unwrap_or_default(),
        year: col_i64(r, "year")?.map(|y| y as i32),
        track_count: u32_of(col_i64(r, "track_count")?).unwrap_or(0),
        track_total: u32_of(col_i64(r, "track_total")?),
        duration_ms: col_i64(r, "duration_ms")?.unwrap_or(0).max(0) as u64,
        art_hash: col_str(r, "art_hash")?,
        rel_dir: col_str(r, "rel_dir")?.unwrap_or_default(),
        genre: col_str(r, "genre")?,
        added_at: col_i64(r, "added_at")?.unwrap_or(0),
        compilation: col_i64(r, "compilation")?.unwrap_or(0) != 0,
        hq_rip: col_str(r, "hq_rip")?.unwrap_or_default(),
        liked: col_i64(r, "liked")?.unwrap_or(0) != 0,
    })
}

const ALBUM_SELECT: &str = "
  SELECT a.*, count(t.id) AS track_count, sum(t.duration_ms) AS duration_ms,
    (SELECT f.liked FROM favorites f WHERE f.kind = 'a' AND f.item_key = a.album_key) AS liked,
    (SELECT f.at FROM favorites f WHERE f.kind = 'a' AND f.item_key = a.album_key AND f.liked = 1) AS liked_at
  FROM albums a JOIN tracks t ON t.album_id = a.id";

fn album_where(q: &AlbumQuery) -> (String, Vec<SqlValue>, String) {
    let mut wh: Vec<String> = Vec::new();
    let mut params: Vec<SqlValue> = Vec::new();
    let liked = q.liked == Some(true);
    let coll = q.collection.unwrap_or(if liked { LibraryCollection::All } else { LibraryCollection::Main });
    if let Some(c) = collection_where("a", coll, q.rip_kinds.as_deref(), Some(&mut params)) {
        wh.push(c);
    }
    if let Some(aa) = q.album_artist.as_deref().filter(|s| !s.is_empty()) {
        wh.push("a.album_artist = ? COLLATE NOCASE".into());
        params.push(SqlValue::Text(aa.into()));
    }
    if let Some(g) = q.genre.as_deref().filter(|s| !s.is_empty()) {
        wh.push("a.genre = ? COLLATE NOCASE".into());
        params.push(SqlValue::Text(g.into()));
    }
    if let Some(s) = q.search.as_deref().filter(|s| !s.is_empty())
        && let Some(fts) = fts_query(s)
    {
        wh.push("a.id IN (SELECT album_id FROM tracks WHERE id IN (SELECT rowid FROM tracks_fts WHERE tracks_fts MATCH ?))".into());
        params.push(SqlValue::Text(fts));
    }
    if liked {
        wh.push(ALBUM_LIKED_SQL.into());
    }
    let sort = q.sort.unwrap_or(if liked { AlbumSort::LikedAt } else { AlbumSort::Artist });
    let order = match sort {
        AlbumSort::Title => "a.title COLLATE NOCASE",
        AlbumSort::Year => "a.year DESC, a.album_artist COLLATE NOCASE",
        AlbumSort::Added => "a.added_at DESC",
        AlbumSort::LikedAt => "liked_at DESC, a.album_artist COLLATE NOCASE, a.year, a.title COLLATE NOCASE",
        AlbumSort::Artist => "a.album_artist COLLATE NOCASE, a.year, a.title COLLATE NOCASE",
    };
    // The id tiebreak keeps pages stable.
    (if wh.is_empty() { String::new() } else { format!("WHERE {}", wh.join(" AND ")) }, params, format!("{order}, a.id"))
}

pub fn query_albums(conn: &Connection, q: &AlbumQuery) -> Result<Vec<AlbumRow>> {
    let (w, mut params, order) = album_where(q);
    params.push(SqlValue::Integer(i64::from(q.limit.unwrap_or(100_000))));
    params.push(SqlValue::Integer(i64::from(q.offset.unwrap_or(0))));
    let mut stmt = conn.prepare(&format!("{ALBUM_SELECT} {w} GROUP BY a.id ORDER BY {order} LIMIT ? OFFSET ?"))?;
    let rows = stmt.query_map(params_from_iter(params.iter()), to_album_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// One page of albums plus the total matching the query (for chunked loading; default limit 200).
pub fn query_albums_page(conn: &Connection, q: &AlbumQuery) -> Result<AlbumsPage> {
    let (w, params, _) = album_where(q);
    let joiner = if w.is_empty() { "WHERE".to_string() } else { format!("{w} AND") };
    let total: i64 = conn.query_row(
        &format!("SELECT count(*) AS n FROM albums a {joiner} EXISTS (SELECT 1 FROM tracks t WHERE t.album_id = a.id)"),
        params_from_iter(params.iter()),
        |r| r.get(0),
    )?;
    let rows = query_albums(conn, &AlbumQuery { limit: Some(q.limit.unwrap_or(200)), ..q.clone() })?;
    Ok(AlbumsPage { rows, total: total.max(0) as u32 })
}

pub fn album_by_id(conn: &Connection, id: i64) -> Result<Option<AlbumRow>> {
    Ok(conn.prepare_cached(&format!("{ALBUM_SELECT} WHERE a.id = ? GROUP BY a.id"))?.query_row([id], to_album_row).optional()?)
}

/// Albums in the order given (unknown ids are skipped).
pub fn albums_by_ids(conn: &Connection, ids: &[i64]) -> Result<Vec<AlbumRow>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare_cached(&format!("{ALBUM_SELECT} WHERE a.id IN (SELECT value FROM json_each(?)) GROUP BY a.id"))?;
    let mut by_id: HashMap<i64, AlbumRow> = HashMap::new();
    for row in stmt.query_map([serde_json::to_string(ids)?], to_album_row)? {
        let a = row?;
        by_id.insert(a.id, a);
    }
    Ok(ids.iter().filter_map(|id| by_id.get(id).cloned()).collect())
}

pub fn liked_artist_keys(conn: &Connection) -> Result<HashSet<String>> {
    let mut stmt = conn.prepare_cached("SELECT item_key FROM favorites WHERE kind = 'r' AND liked = 1")?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn query_artists(conn: &Connection, q: &ArtistQuery) -> Result<Vec<ArtistRow>> {
    let mut params: Vec<SqlValue> = Vec::new();
    let mut wh: Vec<String> = Vec::new();
    // Liked artists default to every collection (like liked tracks and albums).
    let liked_only = q.liked == Some(true);
    let collection = q.collection.unwrap_or(if liked_only { LibraryCollection::All } else { LibraryCollection::Main });
    let coll = collection_where("t", collection, None, None);
    let art_coll = collection_where("a", collection, None, None);
    if let Some(c) = coll {
        wh.push(c);
    }
    if let Some(s) = q.search.as_deref().filter(|s| !s.is_empty()) {
        wh.push("album_artist LIKE ?".into());
        params.push(SqlValue::Text(format!("%{s}%")));
    }
    if let Some(names) = &q.names {
        wh.push("t.album_artist COLLATE NOCASE IN (SELECT value FROM json_each(?))".into());
        params.push(SqlValue::Text(serde_json::to_string(names)?));
    }
    let w = if wh.is_empty() { String::new() } else { format!("WHERE {}", wh.join(" AND ")) };
    let art = art_coll.map(|c| format!(" AND {c}")).unwrap_or_default();
    let sql = format!(
        "SELECT album_artist AS name, count(DISTINCT album_id) AS album_count, count(*) AS track_count,
           (SELECT a.art_hash FROM albums a WHERE a.album_artist = t.album_artist{art} AND a.art_hash IS NOT NULL ORDER BY a.year DESC LIMIT 1) AS art_hash
         FROM tracks t {w} GROUP BY album_artist COLLATE NOCASE ORDER BY coalesce(max(album_artist_sort), album_artist) COLLATE NOCASE"
    );
    let liked = liked_artist_keys(conn)?;
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params_from_iter(params.iter()), |r| {
        let name = col_str(r, "name")?.unwrap_or_default();
        Ok(ArtistRow {
            liked: !liked.is_empty() && liked.contains(&artist_favorite_key(&name)),
            name,
            album_count: u32_of(col_i64(r, "album_count")?).unwrap_or(0),
            track_count: u32_of(col_i64(r, "track_count")?).unwrap_or(0),
            art_hash: col_str(r, "art_hash")?,
        })
    })?;
    let out: Vec<ArtistRow> = rows.collect::<rusqlite::Result<_>>()?;
    Ok(if liked_only { out.into_iter().filter(|a| a.liked).collect() } else { out })
}

/// Liked items that exist in the library: in every collection, or only normal music or only rips.
pub fn favorite_counts(conn: &Connection, collection: LibraryCollection) -> Result<FavoriteCounts> {
    let tc = collection_where("t", collection, None, None).map(|c| format!(" AND {c}")).unwrap_or_default();
    let ac = collection_where("a", collection, None, None).map(|c| format!(" AND {c}")).unwrap_or_default();
    let tracks: i64 = conn.query_row(&format!("SELECT count(*) AS n FROM tracks t WHERE {}{tc}", track_liked_sql()), [], |r| r.get(0))?;
    let albums: i64 = conn.query_row(
        &format!(
            "SELECT count(*) AS n FROM albums a WHERE {ALBUM_LIKED_SQL}{ac} AND EXISTS (SELECT 1 FROM tracks t WHERE t.album_id = a.id)"
        ),
        [],
        |r| r.get(0),
    )?;
    let liked = liked_artist_keys(conn)?;
    let mut seen: HashSet<String> = HashSet::new();
    if !liked.is_empty() {
        let where_ = collection_where("t", collection, None, None).map(|c| format!(" WHERE {c}")).unwrap_or_default();
        let mut stmt = conn.prepare(&format!("SELECT DISTINCT album_artist AS name FROM tracks t{where_}"))?;
        for name in stmt.query_map([], |r| col_str(r, "name"))? {
            let k = artist_favorite_key(&name?.unwrap_or_default());
            if liked.contains(&k) {
                seen.insert(k);
            }
        }
    }
    Ok(FavoriteCounts { tracks: tracks as u32, albums: albums as u32, artists: seen.len() as u32 })
}

pub fn query_genres(conn: &Connection, q: &GenreQuery) -> Result<Vec<GenreRow>> {
    let coll =
        collection_where("t", q.collection.unwrap_or(LibraryCollection::Main), None, None).map(|c| format!(" AND {c}")).unwrap_or_default();
    let mut stmt = conn.prepare(&format!(
        "SELECT genre AS name, count(*) AS track_count, count(DISTINCT album_id) AS album_count
         FROM tracks t WHERE genre IS NOT NULL AND genre <> ''{coll} GROUP BY genre COLLATE NOCASE ORDER BY genre COLLATE NOCASE"
    ))?;
    let rows = stmt.query_map([], |r| {
        Ok(GenreRow {
            name: col_str(r, "name")?.unwrap_or_default(),
            track_count: u32_of(col_i64(r, "track_count")?).unwrap_or(0),
            album_count: u32_of(col_i64(r, "album_count")?).unwrap_or(0),
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn library_stats(conn: &Connection, library_root: &Path, scanning: bool) -> Result<LibraryStats> {
    let (tracks, albums, artists, duration, bytes): (i64, i64, i64, i64, i64) = conn.query_row(
        "SELECT count(*) tracks, count(DISTINCT album_id) albums, count(DISTINCT album_artist COLLATE NOCASE) artists,
           coalesce(sum(duration_ms), 0) duration, coalesce(sum(size), 0) bytes FROM tracks WHERE hq_rip = ''",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, col_i64(r, "duration")?.unwrap_or(0), col_i64(r, "bytes")?.unwrap_or(0))),
    )?;
    let (rip_tracks, rip_albums): (i64, i64) =
        conn.query_row("SELECT count(*) tracks, count(DISTINCT album_id) albums FROM tracks WHERE hq_rip <> ''", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
    Ok(LibraryStats {
        tracks: tracks as u32,
        albums: albums as u32,
        artists: artists as u32,
        duration_ms: duration.max(0) as u64,
        bytes: bytes.max(0) as u64,
        rip_tracks: rip_tracks as u32,
        rip_albums: rip_albums as u32,
        library_root: library_root.to_string_lossy().into_owned(),
        scanning,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fts_queries() {
        assert_eq!(fts_query("daft pun").as_deref(), Some("\"daft\"* \"pun\"*"));
        assert_eq!(fts_query("  !! "), None);
        assert_eq!(fts_query("AC/DC").as_deref(), Some("\"AC\"* \"DC\"*"));
    }
}
