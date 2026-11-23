//! Turns probed files into DB rows and keeps the albums table derived from tracks (port of
//! `src/main/library/indexer.ts`).

use std::collections::HashSet;

use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};
use sha1::{Digest, Sha1};

use crate::error::Result;
use crate::model::TrackTags;
use crate::shared::artist_credit::{UNKNOWN_ARTIST, VARIOUS_ARTISTS, is_various_artists_opt};
use crate::shared::path_template::year_of;
use crate::shared::sanitize::{fold_key, match_key};
use crate::shared::tag_schema::{is_synced_lyrics, multi_to_string, source_str};
use crate::tags::ProbeResult;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileStat {
    pub size: i64,
    /// `Math.round(stat.mtimeMs)`.
    pub mtime_ms: i64,
}

pub fn rel_dir_of(rel_path: &str) -> &str {
    rel_path.rfind('/').map(|i| &rel_path[..i]).unwrap_or("")
}

pub fn path_key(rel_path: &str) -> String {
    fold_key(rel_path)
}

/// First 20 hex chars of the SHA-1 of the picture bytes.
pub fn art_hash_of(data: &[u8]) -> String {
    hex::encode(Sha1::digest(data))[..20].to_string()
}

fn non_empty(s: &Option<String>) -> Option<&str> {
    s.as_deref().filter(|v| !v.is_empty())
}

pub fn effective_album_artist(tags: &TrackTags) -> String {
    if tags.compilation.unwrap_or(false) || is_various_artists_opt(tags.albumartist.as_deref()) {
        return VARIOUS_ARTISTS.to_string();
    }
    non_empty(&tags.albumartist).or(non_empty(&tags.artist)).unwrap_or(UNKNOWN_ARTIST).to_string()
}

/// Groups files of one release: same folder + same album title. Multi-disc releases share a
/// folder in our layout.
pub fn album_key_for(rel_path: &str, tags: &TrackTags) -> String {
    let name = non_empty(&tags.album).or(non_empty(&tags.title)).unwrap_or("");
    format!("{}|{}", fold_key(rel_dir_of(rel_path)), match_key(name))
}

fn stem_of(rel_path: &str) -> &str {
    let name = rel_path.rsplit('/').next().unwrap_or(rel_path);
    match name.rfind('.') {
        Some(dot) if dot > 0 => &name[..dot],
        _ => name,
    }
}

pub const COLS: [&str; 73] = [
    "valence_id",
    "rel_path",
    "path_key",
    "size",
    "mtime_ms",
    "duration_ms",
    "container",
    "codec",
    "bitrate",
    "sample_rate",
    "bit_depth",
    "channels",
    "lossless",
    "title",
    "artist",
    "artists_json",
    "album",
    "album_artist",
    "artist_sort",
    "album_artist_sort",
    "title_sort",
    "album_sort",
    "track_no",
    "track_total",
    "disc_no",
    "disc_total",
    "date",
    "original_date",
    "year",
    "genre",
    "compilation",
    "explicit",
    "isrc",
    "barcode",
    "label",
    "catalog_no",
    "copyright",
    "bpm",
    "music_key",
    "comment",
    "mb_recording_id",
    "mb_track_id",
    "mb_release_id",
    "mb_release_group_id",
    "mb_artist_id",
    "mb_albumartist_id",
    "acoustid_id",
    "tidal_track_id",
    "tidal_album_id",
    "bandcamp_item_id",
    "bandcamp_track_id",
    "bandcamp_url",
    "source",
    "source_quality",
    "owner_device",
    "rating",
    "rg_track_gain",
    "rg_track_peak",
    "rg_album_gain",
    "rg_album_peak",
    "lyrics_kind",
    "art_hash",
    "match_title",
    "match_artist",
    "hq_rip",
    "composer",
    "youtube_video_id",
    "youtube_uploaded",
    "gdrive_file_id",
    "hqr_release",
    "rip_game",
    "rip_platform",
    "scanned_at",
];

fn text(v: Option<&str>) -> SqlValue {
    v.map(|s| SqlValue::Text(s.to_string())).unwrap_or(SqlValue::Null)
}

fn int(v: Option<i64>) -> SqlValue {
    v.map(SqlValue::Integer).unwrap_or(SqlValue::Null)
}

fn real(v: Option<f64>) -> SqlValue {
    v.map(SqlValue::Real).unwrap_or(SqlValue::Null)
}

/// Column values for a track row, in `COLS` order.
pub fn track_record(rel_path: &str, st: &FileStat, probe: &ProbeResult, now: i64) -> Vec<SqlValue> {
    let t = &probe.tags;
    let f = &probe.format;
    let y = year_of(t.date.as_deref()).or_else(|| year_of(t.originaldate.as_deref()));
    let lyrics_kind = match t.lyrics.as_deref() {
        Some(l) if !l.is_empty() => {
            if is_synced_lyrics(Some(l)) {
                "synced"
            } else {
                "plain"
            }
        }
        _ => "none",
    };
    let album_artist = effective_album_artist(t);
    let title = non_empty(&t.title).map(str::to_string).unwrap_or_else(|| stem_of(rel_path).to_string());
    let artist = non_empty(&t.artist).or(non_empty(&t.albumartist)).unwrap_or("").to_string();
    let compilation = t.compilation.unwrap_or(false) || album_artist == VARIOUS_ARTISTS;
    let artists_json = t.artists.as_ref().filter(|a| !a.is_empty()).and_then(|a| serde_json::to_string(a).ok());
    vec![
        text(t.valence_id.as_deref()),
        SqlValue::Text(rel_path.to_string()),
        SqlValue::Text(path_key(rel_path)),
        SqlValue::Integer(st.size),
        SqlValue::Integer(st.mtime_ms),
        SqlValue::Integer(f.duration_ms as i64),
        SqlValue::Text(f.container.clone()),
        SqlValue::Text(f.codec.clone()),
        SqlValue::Integer(i64::from(f.bitrate)),
        SqlValue::Integer(i64::from(f.sample_rate)),
        SqlValue::Integer(i64::from(f.bit_depth)),
        SqlValue::Integer(i64::from(f.channels)),
        SqlValue::Integer(i64::from(f.lossless)),
        SqlValue::Text(title.clone()),
        SqlValue::Text(artist.clone()),
        text(artists_json.as_deref()),
        SqlValue::Text(t.album.clone().unwrap_or_default()),
        SqlValue::Text(album_artist),
        text(t.artistsort.as_deref()),
        text(t.albumartistsort.as_deref()),
        text(t.titlesort.as_deref()),
        text(t.albumsort.as_deref()),
        int(t.tracknumber.map(i64::from)),
        int(t.totaltracks.map(i64::from)),
        int(t.discnumber.map(i64::from)),
        int(t.totaldiscs.map(i64::from)),
        text(t.date.as_deref()),
        text(t.originaldate.as_deref()),
        int(y.and_then(|y| y.parse().ok())),
        text(t.genre.as_deref()),
        SqlValue::Integer(i64::from(compilation)),
        SqlValue::Integer(i64::from(t.explicit.unwrap_or(false))),
        text(t.isrc.as_ref().map(|s| s.to_uppercase()).as_deref()),
        text(t.barcode.as_deref()),
        text(t.label.as_deref()),
        text(t.catalognumber.as_deref()),
        text(t.copyright.as_deref()),
        int(t.bpm.map(i64::from)),
        text(t.key.as_deref()),
        text(t.comment.as_deref()),
        text(t.musicbrainz_recordingid.as_deref()),
        text(t.musicbrainz_trackid.as_deref()),
        text(t.musicbrainz_albumid.as_deref()),
        text(t.musicbrainz_releasegroupid.as_deref()),
        text(multi_to_string(t.musicbrainz_artistid.as_deref()).as_deref()),
        text(multi_to_string(t.musicbrainz_albumartistid.as_deref()).as_deref()),
        text(t.acoustid_id.as_deref()),
        text(t.tidal_track_id.as_deref()),
        text(t.tidal_album_id.as_deref()),
        text(t.bandcamp_item_id.as_deref()),
        text(t.bandcamp_track_id.as_deref()),
        text(t.bandcamp_url.as_deref()),
        text(t.source.map(source_str)),
        text(t.source_quality.as_deref()),
        text(t.valence_owner.as_deref()),
        SqlValue::Integer(i64::from(t.rating.unwrap_or(0))),
        real(t.replaygain_track_gain),
        real(t.replaygain_track_peak),
        real(t.replaygain_album_gain),
        real(t.replaygain_album_peak),
        SqlValue::Text(lyrics_kind.to_string()),
        text(probe.picture.as_ref().map(|p| art_hash_of(&p.data)).as_deref()),
        SqlValue::Text(match_key(&title)),
        SqlValue::Text(match_key(&artist)),
        SqlValue::Text(t.hq_rip.clone().unwrap_or_default()),
        text(t.composer.as_deref()),
        text(t.youtube_video_id.as_deref()),
        text(t.youtube_uploaded.as_deref()),
        text(t.gdrive_file_id.as_deref()),
        text(t.hqr_release.as_deref()),
        text(t.rip_game.as_deref()),
        text(t.rip_platform.as_deref()),
        SqlValue::Integer(now),
    ]
}

static UPDATE_SQL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    format!("UPDATE tracks SET {}, album_id = ? WHERE id = ?", COLS.iter().map(|c| format!("{c} = ?")).collect::<Vec<_>>().join(", "))
});

static INSERT_SQL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    format!(
        "INSERT INTO tracks ({}, added_at, album_id) VALUES ({}, ?, ?)",
        COLS.join(", "),
        COLS.iter().map(|_| "?").collect::<Vec<_>>().join(", ")
    )
});

const ALBUM_UPDATE: &str = "
  UPDATE albums SET
    title = coalesce((SELECT album FROM tracks WHERE album_id = ?1 AND album <> '' GROUP BY album ORDER BY count(*) DESC LIMIT 1), title),
    album_artist = coalesce((SELECT album_artist FROM tracks WHERE album_id = ?1 GROUP BY album_artist ORDER BY count(*) DESC LIMIT 1), album_artist),
    year = (SELECT year FROM tracks WHERE album_id = ?1 AND year IS NOT NULL GROUP BY year ORDER BY count(*) DESC LIMIT 1),
    genre = (SELECT genre FROM tracks WHERE album_id = ?1 AND genre IS NOT NULL GROUP BY genre ORDER BY count(*) DESC LIMIT 1),
    track_total = (SELECT max(track_total) FROM tracks WHERE album_id = ?1),
    disc_total = (SELECT max(coalesce(disc_total, disc_no)) FROM tracks WHERE album_id = ?1),
    compilation = (SELECT max(compilation) FROM tracks WHERE album_id = ?1),
    hq_rip = (SELECT max(hq_rip) FROM tracks WHERE album_id = ?1),
    art_hash = (SELECT art_hash FROM tracks WHERE album_id = ?1 AND art_hash IS NOT NULL
                ORDER BY coalesce(disc_no, 1), coalesce(track_no, 999) LIMIT 1),
    mb_release_id = (SELECT max(mb_release_id) FROM tracks WHERE album_id = ?1),
    tidal_album_id = (SELECT max(tidal_album_id) FROM tracks WHERE album_id = ?1),
    bandcamp_item_id = (SELECT max(bandcamp_item_id) FROM tracks WHERE album_id = ?1),
    barcode = (SELECT max(barcode) FROM tracks WHERE album_id = ?1),
    added_at = coalesce((SELECT min(added_at) FROM tracks WHERE album_id = ?1), added_at)
  WHERE id = ?1";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpsertKind {
    Insert,
    Update,
    Move,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpsertResult {
    pub id: i64,
    pub kind: UpsertKind,
    /// The row's previous path, for a move.
    pub from: Option<String>,
}

/// Indexer state: albums touched since the last flush. Lock it only while holding the DB writer.
#[derive(Debug, Default)]
pub struct Indexer {
    dirty_albums: HashSet<i64>,
}

impl Indexer {
    /// An album whose fields were never computed (an older build saved its tracks, then closed
    /// before the end of the scan) has no match title yet; finish it now.
    pub fn new(conn: &Connection) -> Result<Self> {
        let mut ix = Indexer::default();
        let ids: Vec<i64> =
            conn.prepare("SELECT id FROM albums WHERE match_title = ''")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        ix.dirty_albums.extend(ids);
        if !ix.dirty_albums.is_empty() {
            ix.flush_albums(conn)?;
        }
        Ok(ix)
    }

    fn album_id_for(&self, conn: &Connection, rel_path: &str, tags: &TrackTags, now: i64) -> Result<i64> {
        let key = album_key_for(rel_path, tags);
        if let Some(id) = conn.prepare_cached("SELECT id FROM albums WHERE album_key = ?")?.query_row([&key], |r| r.get(0)).optional()? {
            return Ok(id);
        }
        let title = non_empty(&tags.album).or(non_empty(&tags.title)).unwrap_or("Unknown Album");
        conn.prepare_cached("INSERT INTO albums (album_key, title, album_artist, rel_dir, added_at) VALUES (?, ?, ?, ?, ?)")?
            .execute(params![key, title, effective_album_artist(tags), rel_dir_of(rel_path), now])?;
        Ok(conn.last_insert_rowid())
    }

    /// Inserts or updates a track. A known VALENCE_ID at a vanished path is treated as a move,
    /// keeping the row id (plays, likes and added date stay with it).
    pub fn upsert(
        &mut self,
        conn: &Connection,
        rel_path: &str,
        st: &FileStat,
        probe: &ProbeResult,
        now: Option<i64>,
        path_exists: Option<&dyn Fn(&str) -> bool>,
    ) -> Result<UpsertResult> {
        let now = now.unwrap_or_else(|| crate::sync::hlc::system_now() as i64);
        let rec = track_record(rel_path, st, probe, now);
        let album_id = self.album_id_for(conn, rel_path, &probe.tags, now)?;
        let update_sql: &str = &UPDATE_SQL;
        let existing: Option<(i64, Option<i64>)> = conn
            .prepare_cached("SELECT id, album_id FROM tracks WHERE rel_path = ?")?
            .query_row([rel_path], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        if let Some((id, old_album)) = existing {
            if let Some(old) = old_album.filter(|a| *a != album_id) {
                self.dirty_albums.insert(old);
            }
            let mut vals = rec;
            vals.push(SqlValue::Integer(album_id));
            vals.push(SqlValue::Integer(id));
            conn.prepare_cached(update_sql)?.execute(params_from_iter(vals))?;
            self.dirty_albums.insert(album_id);
            return Ok(UpsertResult { id, kind: UpsertKind::Update, from: None });
        }
        if let Some(vid) = probe.tags.valence_id.as_deref()
            && let Some(check) = path_exists
        {
            let candidates: Vec<(i64, String, Option<i64>)> = conn
                .prepare_cached("SELECT id, rel_path, album_id, added_at FROM tracks WHERE valence_id = ?")?
                .query_map([vid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<rusqlite::Result<_>>()?;
            if let Some((id, from, old_album)) = candidates.into_iter().find(|(_, rel, _)| !check(rel)) {
                if let Some(old) = old_album.filter(|a| *a != album_id) {
                    self.dirty_albums.insert(old);
                }
                let mut vals = rec;
                vals.push(SqlValue::Integer(album_id));
                vals.push(SqlValue::Integer(id));
                conn.prepare_cached(update_sql)?.execute(params_from_iter(vals))?;
                self.dirty_albums.insert(album_id);
                return Ok(UpsertResult { id, kind: UpsertKind::Move, from: Some(from) });
            }
        }
        let insert_sql: &str = &INSERT_SQL;
        let mut vals = rec;
        vals.push(SqlValue::Integer(now));
        vals.push(SqlValue::Integer(album_id));
        conn.prepare_cached(insert_sql)?.execute(params_from_iter(vals))?;
        let id = conn.last_insert_rowid();
        self.dirty_albums.insert(album_id);
        Ok(UpsertResult { id, kind: UpsertKind::Insert, from: None })
    }

    pub fn remove_by_path(&mut self, conn: &Connection, rel_path: &str) -> Result<bool> {
        let row: Option<(i64, Option<i64>)> = conn
            .prepare_cached("SELECT id, album_id FROM tracks WHERE rel_path = ?")?
            .query_row([rel_path], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        let Some((id, album)) = row else { return Ok(false) };
        conn.execute("DELETE FROM tracks WHERE id = ?", [id])?;
        if let Some(a) = album {
            self.dirty_albums.insert(a);
        }
        Ok(true)
    }

    /// Recomputes derived album fields for albums touched since the last call; drops empty albums.
    pub fn flush_albums(&mut self, conn: &Connection) -> Result<Vec<i64>> {
        let mut ids: Vec<i64> = self.dirty_albums.drain().collect();
        ids.sort_unstable();
        crate::db::in_tx(conn, || {
            let tx = conn;
            for &id in &ids {
                if tx
                    .prepare_cached("DELETE FROM albums WHERE id = ?1 AND NOT EXISTS (SELECT 1 FROM tracks WHERE album_id = ?1)")?
                    .execute([id])?
                    > 0
                {
                    continue;
                }
                tx.prepare_cached(ALBUM_UPDATE)?.execute([id])?;
                let row: Option<(String, String)> = tx
                    .prepare_cached("SELECT title, album_artist FROM albums WHERE id = ?")?
                    .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))
                    .optional()?;
                if let Some((title, artist)) = row {
                    tx.prepare_cached("UPDATE albums SET match_title = ?, match_artist = ? WHERE id = ?")?.execute(params![
                        match_key(&title),
                        match_key(&artist),
                        id
                    ])?;
                }
            }
            Ok(())
        })?;
        Ok(ids)
    }

    pub fn album_id_of_track(conn: &Connection, id: i64) -> Result<Option<i64>> {
        Ok(conn.prepare_cached("SELECT album_id FROM tracks WHERE id = ?")?.query_row([id], |r| r.get(0)).optional()?.flatten())
    }
}
