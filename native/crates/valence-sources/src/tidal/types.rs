//! Shapes of the TIDAL v1/v2 JSON this module reads (only the fields used; everything else passes
//! through in `extra`, so the raw JSON kept in the archive is complete).

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TidalArtistRef {
    pub id: i64,
    pub name: String,
    /// MAIN | FEATURED (absent on some endpoints)
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub picture: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TidalMediaMetadata {
    pub tags: Vec<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TidalAlbum {
    pub id: i64,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cover: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stream_start_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number_of_tracks: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number_of_volumes: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upc: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copyright: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub explicit: Option<bool>,
    /// ALBUM | EP | SINGLE | COMPILATION
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_quality: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_metadata: Option<TidalMediaMetadata>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artist: Option<TidalArtistRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artists: Option<Vec<TidalArtistRef>>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// The album stub embedded in a track.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TidalTrackAlbum {
    pub id: i64,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cover: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TidalTrack {
    pub id: i64,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Seconds.
    pub duration: f64,
    pub track_number: u32,
    pub volume_number: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub isrc: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub explicit: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copyright: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bpm: Option<f64>,
    /// e.g. "A", "FSharp"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// MAJOR | MINOR
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_scale: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_quality: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artist: Option<TidalArtistRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artists: Option<Vec<TidalArtistRef>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album: Option<TidalTrackAlbum>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stream_ready: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow_streaming: Option<bool>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl TidalTrack {
    /// Not explicitly marked unstreamable.
    pub fn streamable(&self) -> bool {
        self.stream_ready != Some(false) && self.allow_streaming != Some(false)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TidalArtist {
    pub id: i64,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub picture: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TidalCreator {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TidalPlaylist {
    pub uuid: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number_of_tracks: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub square_image: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub creator: Option<TidalCreator>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TidalPage<T> {
    pub limit: Option<u32>,
    pub offset: Option<u32>,
    pub total_number_of_items: Option<u32>,
    pub items: Vec<T>,
}

impl<T> Default for TidalPage<T> {
    fn default() -> Self {
        TidalPage { limit: None, offset: None, total_number_of_items: None, items: Vec::new() }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TidalFavorite<T> {
    pub created: Option<String>,
    pub item: Option<T>,
}

impl<T> Default for TidalFavorite<T> {
    fn default() -> Self {
        TidalFavorite { created: None, item: None }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TidalLyrics {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lyrics: Option<String>,
    /// LRC
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtitles: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TidalPlaybackInfo {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track_id: Option<i64>,
    /// LOW | HIGH | LOSSLESS | HI_RES_LOSSLESS
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_quality: Option<String>,
    pub manifest_mime_type: String,
    /// base64
    #[serde(skip_serializing_if = "String::is_empty")]
    pub manifest: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bit_depth: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample_rate: Option<u32>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TidalTopHitValue {
    pub id: Option<i64>,
    pub uuid: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TidalTopHit {
    #[serde(rename = "type")]
    pub kind: String,
    pub value: TidalTopHitValue,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TidalSearchResponse {
    pub artists: Option<TidalPage<TidalArtist>>,
    pub albums: Option<TidalPage<TidalAlbum>>,
    pub tracks: Option<TidalPage<TidalTrack>>,
    pub playlists: Option<TidalPage<TidalPlaylist>>,
    pub top_hit: Option<TidalTopHit>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TidalFolderItem {
    pub data: Option<TidalPlaylist>,
}

/// v2 my-collection/playlists/folders response.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TidalFolderPage {
    pub items: Vec<TidalFolderItem>,
    pub total_number_of_items: Option<u32>,
    pub cursor: Option<String>,
}

/// v1 playlistsAndFavoritePlaylists item.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TidalPlaylistEntry {
    pub playlist: Option<TidalPlaylist>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TidalSession {
    pub session_id: Option<String>,
    pub user_id: Option<Value>,
    pub country_code: Option<String>,
}
