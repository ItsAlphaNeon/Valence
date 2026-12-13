//! Favorites ("liked" tracks, albums and artists). Each device appends toggles to its own
//! `.valence/devices/<id>/favorites.jsonl` as `{hlc, kind: 't'|'a'|'r', k: <key>, on: 1|0, at?}`;
//! every device's log is materialized into the local `favorites` table, last-writer-wins per
//! (kind, key) by HLC (encoded so plain string comparison orders it). Unliked rows stay.
//!
//! Keys: track = `coalesce(valence_id, 'path:' || rel_path)` (same as plays), album =
//! `albums.album_key`, artist = [`artist_favorite_key`] of the album artist name.

use std::collections::{BTreeSet, HashSet};
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value};
use unicode_normalization::UnicodeNormalization;

use super::SharedClock;
use super::device_log::{DeviceLog, read_new_events};
use super::hlc::decode_hlc;
use super::plays::truthy;
use crate::error::Result;
use crate::model::FavoriteKind;

pub const FAVORITES_LOG: &str = "favorites";

/// The one-letter kind stored in logs and the table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FavoriteCode {
    Track,
    Album,
    Artist,
}

impl FavoriteCode {
    pub fn as_str(self) -> &'static str {
        match self {
            FavoriteCode::Track => "t",
            FavoriteCode::Album => "a",
            FavoriteCode::Artist => "r",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "t" => Some(FavoriteCode::Track),
            "a" => Some(FavoriteCode::Album),
            "r" => Some(FavoriteCode::Artist),
            _ => None,
        }
    }
}

impl From<FavoriteKind> for FavoriteCode {
    fn from(k: FavoriteKind) -> Self {
        match k {
            FavoriteKind::Track => FavoriteCode::Track,
            FavoriteKind::Album => FavoriteCode::Album,
            FavoriteKind::Artist => FavoriteCode::Artist,
        }
    }
}

pub fn artist_favorite_key(name: &str) -> String {
    crate::js::trim(name).to_lowercase().nfc().collect()
}

/// SQL for a track's favorites/plays key on a tracks alias (matches the `tracks_item_key` index).
pub fn track_key_sql(alias: &str) -> String {
    format!("coalesce({alias}.valence_id, 'path:' || {alias}.rel_path)")
}

/// The favorites/plays key of a track row.
pub fn track_key(valence_id: Option<&str>, rel_path: &str) -> String {
    match valence_id {
        Some(v) => v.to_string(),
        None => format!("path:{rel_path}"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FavoriteRow {
    pub liked: bool,
    pub hlc: String,
    pub at: i64,
}

const UPSERT: &str = "INSERT INTO favorites(kind, item_key, liked, hlc, at) VALUES (?, ?, ?, ?, ?)
   ON CONFLICT(kind, item_key) DO UPDATE SET liked = excluded.liked, hlc = excluded.hlc, at = excluded.at
   WHERE excluded.hlc > favorites.hlc";

/// The favorites table plus this device's log.
pub struct FavoritesLog {
    log: DeviceLog,
    clock: SharedClock,
}

impl FavoritesLog {
    /// A new toggle must sort after everything already seen, even if this machine's clock went
    /// back, so the clock observes the newest stored HLC.
    pub fn new(conn: &Connection, log: DeviceLog, clock: SharedClock) -> Result<Self> {
        let max: Option<String> = conn.query_row("SELECT max(hlc) AS h FROM favorites", [], |r| r.get(0))?;
        if let Some(h) = max {
            clock.lock().observe(&h);
        }
        Ok(Self { log, clock })
    }

    fn apply(conn: &Connection, kind: &str, key: &str, on: bool, hlc: &str, at: Option<&Value>) -> Result<usize> {
        let at = match at.and_then(Value::as_f64).filter(|f| f.is_finite()) {
            Some(a) => a,
            None => decode_hlc(hlc).map(|h| h.ms as f64).unwrap_or_else(|| super::hlc::system_now() as f64),
        };
        Ok(conn.prepare_cached(UPSERT)?.execute(params![kind, key, i64::from(on), hlc, crate::js::round_i64(at)])?)
    }

    pub fn get(conn: &Connection, kind: FavoriteCode, key: &str) -> Result<Option<FavoriteRow>> {
        Ok(conn
            .prepare_cached("SELECT liked, hlc, at FROM favorites WHERE kind = ? AND item_key = ?")?
            .query_row(params![kind.as_str(), key], |r| Ok(FavoriteRow { liked: r.get::<_, i64>(0)? != 0, hlc: r.get(1)?, at: r.get(2)? }))
            .optional()?)
    }

    /// Likes or unlikes items: one log event per item whose state changes (re-liking keeps the
    /// original time). `at` overrides the liked time (used when a like follows an item to a new
    /// key). Returns how many items changed.
    pub fn set(&self, conn: &Connection, kind: FavoriteCode, keys: &[String], liked: bool, at: Option<i64>) -> Result<usize> {
        let mut seen = HashSet::new();
        let mut todo = Vec::new();
        for k in keys {
            if k.is_empty() || !seen.insert(k.as_str()) {
                continue;
            }
            let current = Self::get(conn, kind, k)?.map(|r| r.liked).unwrap_or(false);
            if current != liked {
                todo.push(k.clone());
            }
        }
        if todo.is_empty() {
            return Ok(0);
        }
        let events: Vec<Map<String, Value>> = todo
            .iter()
            .map(|k| {
                let mut e = Map::new();
                e.insert("kind".into(), Value::String(kind.as_str().into()));
                e.insert("k".into(), Value::String(k.clone()));
                e.insert("on".into(), Value::from(i64::from(liked)));
                if let Some(at) = at {
                    e.insert("at".into(), Value::from(at));
                }
                e
            })
            .collect();
        let written = self.log.append_many(FAVORITES_LOG, events)?;
        let tx = conn;
        crate::db::in_tx(conn, || {
            let mut n = 0;
            for e in &written {
                let hlc = e.get("hlc").and_then(Value::as_str).unwrap_or_default();
                let k = e.get("k").and_then(Value::as_str).unwrap_or_default();
                n += Self::apply(tx, kind.as_str(), k, liked, hlc, e.get("at"))?;
            }
            Ok(n)
        })
    }

    /// Pulls new events from every device's favorites log. Returns the number of rows that changed.
    pub fn ingest(&self, conn: &Connection, library_root: &Path) -> Result<usize> {
        let events = read_new_events(conn, library_root, FAVORITES_LOG)?;
        let mut n = 0;
        let mut last: Option<String> = None;
        let tx = conn;
        crate::db::in_tx(conn, || {
            for e in &events {
                let Some(Value::String(kind)) = e.get("kind") else { continue };
                if FavoriteCode::parse(kind).is_none() {
                    continue;
                }
                let Some(Value::String(k)) = e.get("k") else { continue };
                if k.is_empty() {
                    continue;
                }
                n += Self::apply(tx, kind, k, truthy(e.get("on")), &e.hlc, e.get("at"))?;
                if last.as_ref().is_none_or(|l| e.hlc > *l) {
                    last = Some(e.hlc.clone());
                }
            }
            Ok(())
        })?;
        if let Some(l) = last {
            self.clock.lock().observe(&l);
        }
        Ok(n)
    }

    /// Moves a like to an item's new key (a path-keyed track was renamed, an album moved folder).
    pub fn move_key(&self, conn: &Connection, kind: FavoriteCode, from: &str, to: &str) -> Result<bool> {
        if from.is_empty() || to.is_empty() || from == to {
            return Ok(false);
        }
        let Some(row) = Self::get(conn, kind, from)?.filter(|r| r.liked) else { return Ok(false) };
        let target = Self::get(conn, kind, to)?;
        let at = match target {
            Some(t) if t.liked => t.at,
            _ => row.at,
        };
        self.set(conn, kind, &[to.to_string()], true, Some(at))?;
        self.set(conn, kind, &[from.to_string()], false, None)?;
        Ok(true)
    }

    pub fn liked_keys(conn: &Connection, kind: FavoriteCode) -> Result<BTreeSet<String>> {
        let mut stmt = conn.prepare_cached("SELECT item_key FROM favorites WHERE kind = ? AND liked = 1")?;
        let rows = stmt.query_map([kind.as_str()], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}
