//! Finds an existing library copy of "the same track on the same release" and decides between
//! adding, upgrading (replace with better quality) and skipping (port of `import/dedupe.ts`). A
//! single and the album version of the same recording are different library entries (singles get
//! their own folder).

use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension, Row, ToSql, params};
use valence_core::library::lookup::loose_title_key;
use valence_core::model::{AudioFormat, TrackTags};
use valence_core::shared::artist_credit::primary_artist;
use valence_core::shared::quality::{QualityInfo, decode_source_quality, is_upgrade};
use valence_core::shared::sanitize::{match_key, match_key_opt};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ExistingTrack {
    pub id: i64,
    pub rel_path: String,
    pub valence_id: Option<String>,
    pub source_quality: Option<String>,
    pub lossless: bool,
    pub codec: Option<String>,
    pub bitrate: u32,
    pub sample_rate: u32,
    pub bit_depth: u32,
    pub duration_ms: u64,
    pub album: String,
    pub album_artist: String,
    pub artist: String,
    pub title: String,
    pub owner_device: Option<String>,
    pub rating: u8,
    pub explicit: bool,
}

const COLS: &str = "id, rel_path, valence_id, source_quality, lossless, codec, bitrate, sample_rate, bit_depth, duration_ms, album, \
                    album_artist, artist, title, owner_device, rating, explicit";

fn from_row(r: &Row<'_>) -> rusqlite::Result<ExistingTrack> {
    let n = |i: usize| -> rusqlite::Result<i64> { Ok(r.get::<_, Option<i64>>(i)?.unwrap_or(0)) };
    let s = |i: usize| -> rusqlite::Result<String> { Ok(r.get::<_, Option<String>>(i)?.unwrap_or_default()) };
    Ok(ExistingTrack {
        id: r.get(0)?,
        rel_path: r.get(1)?,
        valence_id: r.get(2)?,
        source_quality: r.get(3)?,
        lossless: n(4)? != 0,
        codec: r.get(5)?,
        bitrate: n(6)? as u32,
        sample_rate: n(7)? as u32,
        bit_depth: n(8)? as u32,
        duration_ms: n(9)?.max(0) as u64,
        album: s(10)?,
        album_artist: s(11)?,
        artist: s(12)?,
        title: s(13)?,
        owner_device: r.get(14)?,
        rating: n(15)?.clamp(0, 5) as u8,
        explicit: n(16)? != 0,
    })
}

pub fn existing_quality(t: &ExistingTrack) -> QualityInfo {
    decode_source_quality(t.source_quality.as_deref()).unwrap_or_else(|| QualityInfo {
        lossless: t.lossless,
        codec: t.codec.clone(),
        bitrate: Some(t.bitrate),
        sample_rate: Some(t.sample_rate),
        bit_depth: Some(t.bit_depth),
    })
}

pub fn format_quality(f: &AudioFormat) -> QualityInfo {
    QualityInfo {
        lossless: f.lossless,
        codec: Some(f.codec.clone()),
        bitrate: Some(f.bitrate),
        sample_rate: Some(f.sample_rate),
        bit_depth: Some(f.bit_depth),
    }
}

fn same_album(a: &str, b: &str) -> bool {
    let ka = loose_title_key(Some(a));
    !ka.is_empty() && ka == loose_title_key(Some(b))
}

fn same_artist(a: &str, b: &str) -> bool {
    match_key(a) == match_key(b) || match_key(&primary_artist(a, None)) == match_key(&primary_artist(b, None))
}

/// Lengths further apart than this are different cuts (a radio edit, an extended mix), not copies.
pub const SAME_LENGTH_MS: u64 = 3000;

fn many(conn: &Connection, side: &str, sql: &str, p: &[&dyn ToSql]) -> rusqlite::Result<Vec<ExistingTrack>> {
    let mut st = conn.prepare_cached(&format!("SELECT {COLS} FROM tracks WHERE ({sql}) AND {side} LIMIT 50"))?;
    st.query_map(p, from_row)?.collect()
}

pub fn find_existing(conn: &Connection, tags: &TrackTags, duration_ms: u64) -> rusqlite::Result<Option<ExistingTrack>> {
    // Rips only ever match rips, and music only music: a rip of a song is not a copy of that song.
    let side = if tags.hq_rip.as_deref().is_some_and(|s| !s.is_empty()) { "hq_rip <> ''" } else { "hq_rip = ''" };
    // An edit cut from a library file keeps that file's tags, IDs included, so even an ID match has
    // to be about the same length to count as the same track.
    let same_length = |t: &ExistingTrack| duration_ms == 0 || t.duration_ms == 0 || t.duration_ms.abs_diff(duration_ms) <= SAME_LENGTH_MS;
    let one = |sql: &str, p: &[&dyn ToSql]| -> rusqlite::Result<Option<ExistingTrack>> {
        Ok(many(conn, side, sql, p)?.into_iter().find(|t| same_length(t)))
    };
    let ids: [(&str, &Option<String>); 6] = [
        ("valence_id = ?", &tags.valence_id),
        ("youtube_video_id = ?", &tags.youtube_video_id),
        ("gdrive_file_id = ?", &tags.gdrive_file_id),
        ("tidal_track_id = ?", &tags.tidal_track_id),
        ("bandcamp_track_id = ?", &tags.bandcamp_track_id),
        ("mb_track_id = ?", &tags.musicbrainz_trackid),
    ];
    for (sql, v) in ids {
        if let Some(v) = v.as_deref().filter(|v| !v.is_empty())
            && let Some(r) = one(sql, &[&v])?
        {
            return Ok(Some(r));
        }
    }
    if let (Some(rec), Some(rg)) = (tags.musicbrainz_recordingid.as_deref(), tags.musicbrainz_releasegroupid.as_deref())
        && !rec.is_empty()
        && !rg.is_empty()
        && let Some(r) = one("mb_recording_id = ? AND mb_release_group_id = ?", &[&rec, &rg])?
    {
        return Ok(Some(r));
    }
    let album = tags.album.as_deref().unwrap_or("");
    if let Some(isrc) = tags.isrc.as_deref().filter(|s| !s.is_empty()) {
        let isrc = isrc.to_uppercase();
        if let Some(r) = many(conn, side, "isrc = ?", &[&isrc])?.into_iter().find(|t| same_album(&t.album, album) && same_length(t)) {
            return Ok(Some(r));
        }
    }
    let title = match_key_opt(tags.title.as_deref());
    if title.is_empty() {
        return Ok(None);
    }
    let artist = tags.artist.as_deref().or(tags.albumartist.as_deref()).unwrap_or("");
    let album_artist = tags.albumartist.as_deref().unwrap_or(artist);
    Ok(many(conn, side, "match_title = ?", &[&title])?.into_iter().find(|t| {
        same_album(&t.album, album) && (same_artist(&t.artist, artist) || same_artist(&t.album_artist, album_artist)) && same_length(t)
    }))
}

/// Any library copy of a YouTube video, whatever its length or quality.
pub fn find_youtube_video(conn: &Connection, video_id: &str) -> rusqlite::Result<Option<ExistingTrack>> {
    conn.query_row(&format!("SELECT {COLS} FROM tracks WHERE youtube_video_id = ? LIMIT 1"), [video_id], from_row).optional()
}

#[derive(Debug, Clone, PartialEq)]
pub enum DedupeDecision {
    Add,
    Upgrade(ExistingTrack),
    Skip { existing: ExistingTrack, reason: String },
}

impl DedupeDecision {
    pub fn is_skip(&self) -> bool {
        matches!(self, DedupeDecision::Skip { .. })
    }
    /// The library copy this matched, if any.
    pub fn existing(&self) -> Option<&ExistingTrack> {
        match self {
            DedupeDecision::Upgrade(e) | DedupeDecision::Skip { existing: e, .. } => Some(e),
            DedupeDecision::Add => None,
        }
    }
    pub fn upgrading(&self) -> Option<&ExistingTrack> {
        match self {
            DedupeDecision::Upgrade(e) => Some(e),
            _ => None,
        }
    }
}

pub fn decide(conn: &Connection, tags: &TrackTags, duration_ms: u64, incoming: &QualityInfo) -> rusqlite::Result<DedupeDecision> {
    let Some(existing) = find_existing(conn, tags, duration_ms)? else { return Ok(DedupeDecision::Add) };
    if is_upgrade(incoming, &existing_quality(&existing)) {
        return Ok(DedupeDecision::Upgrade(existing));
    }
    Ok(DedupeDecision::Skip { existing, reason: "Already in library at equal or better quality".into() })
}

/// The Valence ID an imported file keeps: its own, unless another library track (other than the
/// one it replaces) or another file in this import already holds it. Then it gets a fresh one.
pub fn claim_valence_id(conn: &Connection, id: Option<&str>, replacing: Option<i64>, claimed: &mut HashSet<String>) -> String {
    let taken = |v: &str, claimed: &HashSet<String>| {
        claimed.contains(v)
            || conn
                .query_row("SELECT 1 FROM tracks WHERE valence_id = ? AND id IS NOT ? LIMIT 1", params![v, replacing], |_| Ok(()))
                .optional()
                .ok()
                .flatten()
                .is_some()
    };
    let own = match id.filter(|v| !v.is_empty()) {
        Some(v) if !taken(v, claimed) => v.to_string(),
        _ => uuid::Uuid::new_v4().to_string(),
    };
    claimed.insert(own.clone());
    own
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        valence_core::db::migrate(&conn).unwrap();
        conn
    }

    #[allow(clippy::too_many_arguments)]
    fn insert(conn: &Connection, rel: &str, title: &str, album: &str, artist: &str, dur: i64, quality: &str, vid: Option<&str>) {
        conn.execute(
            "INSERT INTO tracks (rel_path, path_key, title, match_title, album, artist, album_artist, duration_ms, source_quality, valence_id, \
             size, mtime_ms, hq_rip, added_at, scanned_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, 0, '', 0, 0)",
            params![rel, rel.to_lowercase(), title, match_key(title), album, artist, artist, dur, quality, vid],
        )
        .unwrap();
    }

    fn tags(title: &str, album: &str, artist: &str) -> TrackTags {
        TrackTags { title: Some(title.into()), album: Some(album.into()), artist: Some(artist.into()), ..Default::default() }
    }

    #[test]
    fn same_track_lower_quality_is_skipped_higher_upgrades() {
        let conn = db();
        insert(&conn, "A/B/01 Song.mp3", "Song", "Album", "Artist", 200_000, "lossy:mp3:320", None);
        let lossy = QualityInfo { lossless: false, codec: Some("mp3".into()), bitrate: Some(128_000), ..Default::default() };
        let flac = QualityInfo { lossless: true, bit_depth: Some(16), sample_rate: Some(44100), ..Default::default() };
        assert!(decide(&conn, &tags("Song", "Album", "Artist"), 201_000, &lossy).unwrap().is_skip());
        assert!(decide(&conn, &tags("Song", "Album", "Artist"), 201_000, &flac).unwrap().upgrading().is_some());
        // A different cut (radio edit) is a new track.
        assert_eq!(decide(&conn, &tags("Song", "Album", "Artist"), 150_000, &flac).unwrap(), DedupeDecision::Add);
        // The single is a different library entry.
        assert_eq!(decide(&conn, &tags("Song", "Song - Single", "Artist"), 200_000, &flac).unwrap(), DedupeDecision::Add);
    }

    #[test]
    fn valence_id_is_reclaimed_when_held_elsewhere() {
        let conn = db();
        insert(&conn, "x.mp3", "X", "Y", "Z", 1000, "", Some("id-1"));
        let mut claimed = HashSet::new();
        let fresh = claim_valence_id(&conn, Some("id-1"), None, &mut claimed);
        assert_ne!(fresh, "id-1");
        let id: i64 = conn.query_row("SELECT id FROM tracks", [], |r| r.get(0)).unwrap();
        assert_eq!(claim_valence_id(&conn, Some("id-1"), Some(id), &mut HashSet::new()), "id-1", "the track it replaces may keep it");
        assert_ne!(claim_valence_id(&conn, Some(&fresh), None, &mut claimed), fresh, "two files in one import never share");
    }
}
