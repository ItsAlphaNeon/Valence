//! UI-facing TIDAL types (port of `src/shared/ipc/tidal.ts`; JSON spelling matches).

use serde::{Deserialize, Serialize};
use valence_core::model::InLibraryBadge;

use crate::context::QueueState;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TidalStatus {
    pub logged_in: bool,
    pub user_id: Option<String>,
    pub country_code: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TidalFavoriteKind {
    Albums,
    Tracks,
    Artists,
    Playlists,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum TidalSearchType {
    Artists,
    Albums,
    Tracks,
    Playlists,
}

impl TidalSearchType {
    pub const ALL: [TidalSearchType; 4] = [Self::Artists, Self::Albums, Self::Tracks, Self::Playlists];
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Artists => "ARTISTS",
            Self::Albums => "ALBUMS",
            Self::Tracks => "TRACKS",
            Self::Playlists => "PLAYLISTS",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TidalLinkKind {
    Album,
    Track,
    Playlist,
    Artist,
    Mix,
    Video,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TidalLink {
    pub kind: TidalLinkKind,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TidalArtistRefSummary {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TidalAlbumSummary {
    pub id: String,
    pub title: String,
    /// Display credit of the main artist(s).
    pub artist: String,
    pub artists: Vec<TidalArtistRefSummary>,
    /// 640px cover URL
    pub cover: Option<String>,
    pub release_date: Option<String>,
    pub year: Option<i32>,
    pub number_of_tracks: u32,
    pub number_of_volumes: u32,
    pub duration_sec: f64,
    /// ALBUM | EP | SINGLE | COMPILATION
    #[serde(rename = "type")]
    pub kind: String,
    pub explicit: bool,
    /// TIDAL audioQuality, e.g. LOSSLESS / HI_RES_LOSSLESS
    pub quality: Option<String>,
    pub media_tags: Vec<String>,
    pub upc: Option<String>,
    pub url: String,
    pub badge: InLibraryBadge,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue: Option<QueueState>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TidalTrackAlbumRef {
    pub id: String,
    pub title: String,
    pub cover: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TidalTrackSummary {
    pub id: String,
    /// Title including version
    pub title: String,
    pub artist: String,
    pub artists: Vec<TidalArtistRefSummary>,
    pub album: Option<TidalTrackAlbumRef>,
    pub track_number: u32,
    pub volume_number: u32,
    pub duration_sec: f64,
    pub explicit: bool,
    pub isrc: Option<String>,
    pub quality: Option<String>,
    pub streamable: bool,
    pub url: String,
    pub in_library: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue: Option<QueueState>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TidalArtistSummary {
    pub id: String,
    pub name: String,
    pub picture: Option<String>,
    pub url: String,
    /// Some of this artist's songs are in the library.
    pub in_library: bool,
    /// How many (album artist or track artist match).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library_tracks: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TidalPlaylistSummary {
    pub uuid: String,
    pub title: String,
    pub description: Option<String>,
    pub number_of_tracks: u32,
    pub duration_sec: f64,
    pub image: Option<String>,
    pub creator: Option<String>,
    pub url: String,
    /// None in list views (tracks not loaded); set in [`TidalPlaylistDetail`].
    pub badge: Option<InLibraryBadge>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue: Option<QueueState>,
}

/// One page of favorites; the item type depends on the kind asked for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TidalPageResult<T> {
    pub items: Vec<T>,
    pub offset: u32,
    pub limit: u32,
    pub total: u32,
}

/// `favorites(kind, …)` result: one variant per kind.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum TidalFavorites {
    Albums(TidalPageResult<TidalAlbumSummary>),
    Tracks(TidalPageResult<TidalTrackSummary>),
    Artists(TidalPageResult<TidalArtistSummary>),
    Playlists(TidalPageResult<TidalPlaylistSummary>),
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TidalSearchResult {
    pub artists: Vec<TidalArtistSummary>,
    pub albums: Vec<TidalAlbumSummary>,
    pub tracks: Vec<TidalTrackSummary>,
    pub playlists: Vec<TidalPlaylistSummary>,
    pub top_hit: Option<TidalLink>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TidalAlbumDetail {
    pub album: TidalAlbumSummary,
    pub tracks: Vec<TidalTrackSummary>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TidalArtistDetail {
    pub artist: TidalArtistSummary,
    pub albums: Vec<TidalAlbumSummary>,
    pub eps_and_singles: Vec<TidalAlbumSummary>,
    pub compilations: Vec<TidalAlbumSummary>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TidalPlaylistDetail {
    pub playlist: TidalPlaylistSummary,
    pub tracks: Vec<TidalTrackSummary>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TidalDownloadKind {
    Album,
    Track,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TidalDownloadRequest {
    pub kind: TidalDownloadKind,
    pub id: String,
    #[serde(default)]
    pub only_missing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TidalDownloadResult {
    pub job_id: String,
    pub title: String,
    pub release_keys: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TidalPlaylistDownloadResult {
    pub queued: u32,
    pub already_in_library: u32,
    pub already_queued: u32,
    pub unavailable: u32,
    pub job_ids: Vec<String>,
}
