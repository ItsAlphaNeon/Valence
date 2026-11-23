//! "Already in library?" checks for TIDAL/Bandcamp browse views and playlist mirrors (port of
//! `src/main/library/lookup.ts`): source ids, then ISRC/UPC, then normalized
//! artist + title (+ duration) matching. Fuzzy matches never land on a rip: a rip is not the
//! song it parodies.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use regex::Regex;
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::db::Db;
use crate::error::Result;
use crate::model::{InLibraryBadge, InLibraryStatus};
use crate::shared::artist_credit::primary_artist;
use crate::shared::sanitize::match_key;

/// One track as seen by a source, for in-library matching.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BadgeQueryTrack {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tidal_track_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bandcamp_track_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub isrc: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album_artist: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BadgeQueryAlbum {
    pub tidal_album_id: Option<String>,
    pub bandcamp_album_id: Option<String>,
    pub upc: Option<String>,
    pub album_artist: Option<String>,
    pub title: Option<String>,
    pub track_count: Option<u32>,
    /// When known, per-track matching gives exact partial counts.
    pub tracks: Option<Vec<BadgeQueryTrack>>,
}

static QUALIFIER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\s*[(\[][^)\]]*(remaster|explicit|clean|edit|version|mono|stereo|deluxe|bonus|live|mix)[^)\]]*[)\]]")
        .expect("static regex")
});
static DASH_QUALIFIER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\s+-\s+.*(remaster|edit|version|mix).*$").expect("static regex"));

/// Strips bracketed qualifiers ("(Remastered 2011)", "[Explicit]", "- Radio Edit") for a looser
/// title key.
pub fn loose_title_key(title: Option<&str>) -> String {
    let t = QUALIFIER.replace_all(title.unwrap_or(""), "");
    let t = DASH_QUALIFIER.replacen(&t, 1, "");
    match_key(&t)
}

fn artist_matches(a: &str, b: &str) -> bool {
    let ka = match_key(a);
    let kb = match_key(b);
    if ka.is_empty() || kb.is_empty() {
        return false;
    }
    if ka == kb {
        return true;
    }
    let pa = match_key(&primary_artist(a, None));
    let pb = match_key(&primary_artist(b, None));
    pa == pb || ka.starts_with(&format!("{pb} ")) || kb.starts_with(&format!("{pa} "))
}

fn title_keys(title: Option<&str>) -> Vec<String> {
    let mut keys = Vec::new();
    for k in [match_key(title.unwrap_or("")), loose_title_key(title)] {
        if !k.is_empty() && !keys.contains(&k) {
            keys.push(k);
        }
    }
    keys
}

fn badge(have: u32, total: u32) -> InLibraryBadge {
    let h = have.min(if total != 0 { total } else { have });
    let status = if h == 0 {
        InLibraryStatus::Missing
    } else if total != 0 && h >= total {
        InLibraryStatus::InLibrary
    } else {
        InLibraryStatus::Partial
    };
    InLibraryBadge { status, have: h, total: if total != 0 { total } else { h } }
}

/// Lookups over the index (reads only).
pub struct LibraryLookup<'a> {
    db: &'a Db,
}

impl<'a> LibraryLookup<'a> {
    pub fn new(db: &'a Db) -> Self {
        Self { db }
    }

    fn fuzzy(conn: &Connection, t: &BadgeQueryTrack) -> Result<Option<String>> {
        let mut stmt = conn.prepare_cached(
            "SELECT id, rel_path, artist, album_artist, title, duration_ms FROM tracks WHERE match_title = ? AND hq_rip = '' LIMIT 50",
        )?;
        for key in title_keys(t.title.as_deref()) {
            let cands: Vec<(String, String, String, i64)> = stmt
                .query_map([&key], |r| Ok((r.get(1)?, r.get(2)?, r.get(3)?, r.get::<_, Option<i64>>(5)?.unwrap_or(0))))?
                .collect::<rusqlite::Result<_>>()?;
            for (rel, artist, album_artist, duration) in cands {
                let artist_ok = t
                    .artist
                    .as_deref()
                    .filter(|a| !a.is_empty())
                    .is_some_and(|a| artist_matches(a, &artist) || artist_matches(a, &album_artist))
                    || t.album_artist.as_deref().filter(|a| !a.is_empty()).is_some_and(|a| artist_matches(a, &album_artist));
                if !artist_ok {
                    continue;
                }
                if let Some(d) = t.duration_ms.filter(|d| *d != 0.0)
                    && duration != 0
                    && (d - duration as f64).abs() > 4000.0
                {
                    continue;
                }
                return Ok(Some(rel));
            }
        }
        Ok(None)
    }

    fn resolve_with(conn: &Connection, t: &BadgeQueryTrack) -> Result<Option<String>> {
        let one = |sql: &str, v: &str| -> Result<Option<String>> { Ok(conn.prepare_cached(sql)?.query_row([v], |r| r.get(0)).optional()?) };
        if let Some(id) = t.tidal_track_id.as_deref().filter(|s| !s.is_empty())
            && let Some(r) = one("SELECT rel_path FROM tracks WHERE tidal_track_id = ? LIMIT 1", id)?
        {
            return Ok(Some(r));
        }
        if let Some(id) = t.bandcamp_track_id.as_deref().filter(|s| !s.is_empty())
            && let Some(r) = one("SELECT rel_path FROM tracks WHERE bandcamp_track_id = ? LIMIT 1", id)?
        {
            return Ok(Some(r));
        }
        if let Some(isrc) = t.isrc.as_deref().filter(|s| !s.is_empty())
            && let Some(r) = one("SELECT rel_path FROM tracks WHERE isrc = ? AND hq_rip = '' LIMIT 1", &isrc.to_uppercase())?
        {
            return Ok(Some(r));
        }
        Self::fuzzy(conn, t)
    }

    /// Library-relative path of the best matching track, or None.
    pub fn resolve(&self, t: &BadgeQueryTrack) -> Result<Option<String>> {
        Self::resolve_with(&self.db.read(), t)
    }

    /// For each query track, whether a matching track exists in the library.
    pub fn match_tracks(&self, tracks: &[BadgeQueryTrack]) -> Result<Vec<bool>> {
        let conn = self.db.read();
        tracks.iter().map(|t| Ok(Self::resolve_with(&conn, t)?.is_some())).collect()
    }

    fn album_badge_with(conn: &Connection, a: &BadgeQueryAlbum) -> Result<InLibraryBadge> {
        if let Some(tracks) = a.tracks.as_ref().filter(|t| !t.is_empty()) {
            let mut have = 0;
            for t in tracks {
                if Self::resolve_with(conn, t)?.is_some() {
                    have += 1;
                }
            }
            return Ok(badge(have, tracks.len() as u32));
        }
        let total = a.track_count.unwrap_or(0);
        let count = |sql: &str, v: &dyn rusqlite::ToSql| -> Result<u32> {
            Ok(conn.prepare_cached(sql)?.query_row([v], |r| r.get::<_, i64>(0))? as u32)
        };
        if let Some(id) = a.tidal_album_id.as_deref().filter(|s| !s.is_empty()) {
            let n = count("SELECT count(*) n FROM tracks WHERE tidal_album_id = ?", &id)?;
            if n > 0 {
                return Ok(badge(n, total));
            }
        }
        if let Some(id) = a.bandcamp_album_id.as_deref().filter(|s| !s.is_empty()) {
            let n = count("SELECT count(*) n FROM tracks WHERE bandcamp_item_id = ?", &id)?;
            if n > 0 {
                return Ok(badge(n, total));
            }
        }
        if let Some(upc) = a.upc.as_deref().filter(|s| !s.is_empty())
            && let Some(id) = conn
                .prepare_cached("SELECT id FROM albums WHERE barcode = ? AND hq_rip = '' LIMIT 1")?
                .query_row([upc], |r| r.get::<_, i64>(0))
                .optional()?
        {
            return Ok(badge(count("SELECT count(*) n FROM tracks WHERE album_id = ?", &id)?, total));
        }
        if a.title.as_deref().is_some_and(|t| !t.is_empty()) {
            let mut stmt = conn.prepare_cached("SELECT id, album_artist FROM albums WHERE match_title = ? AND hq_rip = '' LIMIT 20")?;
            for key in title_keys(a.title.as_deref()) {
                let rows: Vec<(i64, String)> = stmt.query_map([&key], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
                for (id, album_artist) in rows {
                    if let Some(aa) = a.album_artist.as_deref().filter(|s| !s.is_empty())
                        && !artist_matches(aa, &album_artist)
                    {
                        continue;
                    }
                    return Ok(badge(count("SELECT count(*) n FROM tracks WHERE album_id = ?", &id)?, total));
                }
            }
        }
        Ok(badge(0, total))
    }

    pub fn album_badge(&self, a: &BadgeQueryAlbum) -> Result<InLibraryBadge> {
        Self::album_badge_with(&self.db.read(), a)
    }

    pub fn album_badges(&self, albums: &[BadgeQueryAlbum]) -> Result<Vec<InLibraryBadge>> {
        let conn = self.db.read();
        albums.iter().map(|a| Self::album_badge_with(&conn, a)).collect()
    }

    /// Library tracks credited to each artist (as album artist or track artist).
    pub fn artist_tracks(&self, names: &[String]) -> Result<Vec<u32>> {
        let conn = self.db.read();
        let mut stmt = conn.prepare_cached(
            "SELECT count(*) n FROM tracks WHERE hq_rip = '' AND (match_artist = ?1 OR album_id IN (SELECT id FROM albums WHERE match_artist = ?1))",
        )?;
        names
            .iter()
            .map(|name| {
                let k = match_key(name);
                if k.is_empty() { Ok(0) } else { Ok(stmt.query_row([&k], |r| r.get::<_, i64>(0))? as u32) }
            })
            .collect()
    }

    /// Rip tracks in the library per catalog release (HQR_RELEASE tag), for rip album badges.
    pub fn rip_release_counts(&self) -> Result<BTreeMap<String, u32>> {
        let conn = self.db.read();
        let mut stmt = conn.prepare_cached(
            "SELECT hqr_release k, count(*) n FROM tracks WHERE hqr_release IS NOT NULL AND hqr_release <> '' GROUP BY hqr_release",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u32)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// YouTube video ids of rips already in the library.
    pub fn youtube_video_ids(&self) -> Result<BTreeSet<String>> {
        let conn = self.db.read();
        let mut stmt = conn.prepare_cached("SELECT DISTINCT youtube_video_id v FROM tracks WHERE youtube_video_id IS NOT NULL")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}
