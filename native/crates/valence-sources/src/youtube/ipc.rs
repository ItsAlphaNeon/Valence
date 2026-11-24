//! UI-facing types for YouTube rips and season albums (port of the YouTube half of
//! `src/shared/ipc/hqrip.ts`; JSON spelling matches).

use serde::{Deserialize, Serialize};

/// `Arriving`: another device has filed this video and its file is on the way through Syncthing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum YoutubeEntryState {
    InLibrary,
    Arriving,
    Queued,
    Running,
    Missing,
    NotSiivagunner,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct YoutubeEntry {
    pub id: String,
    pub title: String,
    pub duration_sec: Option<u32>,
    pub channel: Option<String>,
    pub state: YoutubeEntryState,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct YoutubeStatus {
    pub playlist_url: Option<String>,
    pub auto_sync: bool,
    pub syncing: bool,
    /// ms epoch of the last finished sync
    pub last_sync: Option<u64>,
    pub playlist_title: Option<String>,
    pub entries: Vec<YoutubeEntry>,
    /// "Queued 3 rips · 120 already in library · 2 skipped (other channels)"
    pub summary: Option<String>,
    pub error: Option<String>,
    pub yt_dlp_version: Option<String>,
}

/// Copies of one YouTube video beyond the first (same length; an edit cut from a rip doesn't count).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RipDuplicateGroup {
    pub video_id: String,
    pub title: String,
    /// Library-relative path of the copy that stays.
    pub keep: String,
    /// Library-relative paths of the copies that would go to the Trash.
    pub trash: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrashError {
    pub rel_path: String,
    pub error: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrashDuplicatesResult {
    pub trashed: Vec<String>,
    pub errors: Vec<TrashError>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeasonDef {
    /// Stable key, e.g. "s7", used for the cover file.
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub name: String,
    /// YYYY-MM-DD (UTC): a video belongs to the latest season starting on or before its upload date.
    #[serde(default)]
    pub start: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeasonInfo {
    #[serde(flatten)]
    pub season: SeasonDef,
    pub album: String,
    pub tracks: u32,
    /// Data URL of the cover used for new tracks (placeholder until one is set).
    pub cover: String,
    pub custom_cover: bool,
}
