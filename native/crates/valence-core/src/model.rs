//! Types shared by every crate (port of `src/shared/types.ts`).
//!
//! Field names keep the TypeScript JSON spelling via serde so anything persisted or exchanged as
//! JSON by the Electron build (settings, job payloads, device logs) still round-trips.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceKind {
    Tidal,
    Bandcamp,
    Import,
    Hqrip,
    Youtube,
}

/// Genre every rip carries so other players (phones) can separate rips too.
pub const RIP_GENRE: &str = "High Quality Rip";

/// Height (logical px) of the top bar; native window controls line up with it.
pub const TOPBAR_HEIGHT: f32 = 56.0;

/// Canonical track metadata. Field names follow MusicBrainz Picard's internal tag names so the
/// mapping to ID3v2 / Vorbis / MP4 stays Picard-compatible (see `src/shared/tag-schema.ts`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TrackTags {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub artists: Option<Vec<String>>,
    pub album: Option<String>,
    pub albumartist: Option<String>,
    pub albumartists: Option<Vec<String>>,
    pub artistsort: Option<String>,
    pub albumartistsort: Option<String>,
    pub titlesort: Option<String>,
    pub albumsort: Option<String>,
    pub tracknumber: Option<u32>,
    pub totaltracks: Option<u32>,
    pub discnumber: Option<u32>,
    pub totaldiscs: Option<u32>,
    /// ISO date or partial (YYYY, YYYY-MM, YYYY-MM-DD).
    pub date: Option<String>,
    pub originaldate: Option<String>,
    pub genre: Option<String>,
    pub compilation: Option<bool>,
    pub isrc: Option<String>,
    pub barcode: Option<String>,
    pub label: Option<String>,
    pub catalognumber: Option<String>,
    pub copyright: Option<String>,
    pub bpm: Option<u32>,
    pub key: Option<String>,
    pub comment: Option<String>,
    pub media: Option<String>,
    pub explicit: Option<bool>,
    pub musicbrainz_recordingid: Option<String>,
    pub musicbrainz_trackid: Option<String>,
    pub musicbrainz_albumid: Option<String>,
    pub musicbrainz_releasegroupid: Option<String>,
    pub musicbrainz_artistid: Option<Vec<String>>,
    pub musicbrainz_albumartistid: Option<Vec<String>>,
    pub releasetype: Option<String>,
    pub releasestatus: Option<String>,
    pub releasecountry: Option<String>,
    pub acoustid_id: Option<String>,
    pub replaygain_track_gain: Option<f64>,
    pub replaygain_track_peak: Option<f64>,
    pub replaygain_album_gain: Option<f64>,
    pub replaygain_album_peak: Option<f64>,
    /// LRC text when synced, plain text otherwise.
    pub lyrics: Option<String>,
    /// 0..=5 stars, 0 = unrated.
    pub rating: Option<u8>,
    pub valence_id: Option<String>,
    /// Random id of the device that imported (owns) this file; only that device reorganizes it.
    pub valence_owner: Option<String>,
    pub tidal_track_id: Option<String>,
    pub tidal_album_id: Option<String>,
    /// Bandcamp tralbum id of the release (album id, or track id for a standalone purchase).
    pub bandcamp_item_id: Option<String>,
    pub bandcamp_track_id: Option<String>,
    pub bandcamp_url: Option<String>,
    pub source: Option<SourceKind>,
    /// Quality of the original source, e.g. "lossless:16:44100" or "lossy:mp3:320".
    pub source_quality: Option<String>,
    pub composer: Option<String>,
    /// Rip collection; set = the track lives in the SiIvaGunner section, not the main library.
    pub hq_rip: Option<String>,
    pub youtube_video_id: Option<String>,
    /// ISO time the video went up (premiere time when it had one); orders season albums.
    pub youtube_uploaded: Option<String>,
    pub gdrive_file_id: Option<String>,
    /// Catalog release a rip came from, e.g. "hqr:<flac folder id>" or "sgfr:0016".
    pub hqr_release: Option<String>,
    pub rip_game: Option<String>,
    pub rip_platform: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioFormat {
    pub container: String,
    pub codec: String,
    pub lossless: bool,
    /// Bits per second.
    pub bitrate: u32,
    pub sample_rate: u32,
    pub bit_depth: u32,
    pub channels: u32,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LyricsKind {
    #[default]
    None,
    Plain,
    Synced,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackRow {
    pub id: i64,
    pub valence_id: Option<String>,
    pub rel_path: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_artist: String,
    pub track_no: Option<u32>,
    pub track_total: Option<u32>,
    pub disc_no: Option<u32>,
    pub disc_total: Option<u32>,
    pub year: Option<i32>,
    pub date: Option<String>,
    pub genre: Option<String>,
    pub duration_ms: u64,
    pub codec: String,
    pub bitrate: u32,
    pub sample_rate: u32,
    pub lossless: bool,
    pub rating: u8,
    pub album_id: Option<i64>,
    pub art_hash: Option<String>,
    pub added_at: i64,
    pub lyrics_kind: LyricsKind,
    pub play_count: u32,
    pub last_played: Option<i64>,
    pub isrc: Option<String>,
    pub tidal_track_id: Option<String>,
    pub bandcamp_item_id: Option<String>,
    pub source: Option<String>,
    pub rg_track_gain: Option<f64>,
    pub rg_track_peak: Option<f64>,
    pub rg_album_gain: Option<f64>,
    pub rg_album_peak: Option<f64>,
    pub compilation: bool,
    /// Rip collection ("" for normal music).
    pub hq_rip: String,
    pub composer: Option<String>,
    pub rip_game: Option<String>,
    pub youtube_video_id: Option<String>,
    /// In the user's favorites (synced across devices).
    pub liked: bool,
    /// When it was liked (ms), None when not liked.
    pub liked_at: Option<i64>,
}

/// Which half of the library a query covers: normal music, SiIvaGunner rips, or both.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LibraryCollection {
    #[default]
    Main,
    Rips,
    All,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlbumRow {
    pub id: i64,
    pub title: String,
    pub album_artist: String,
    pub year: Option<i32>,
    pub track_count: u32,
    pub track_total: Option<u32>,
    pub duration_ms: u64,
    pub art_hash: Option<String>,
    pub rel_dir: String,
    pub genre: Option<String>,
    pub added_at: i64,
    pub compilation: bool,
    pub hq_rip: String,
    pub liked: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtistRow {
    pub name: String,
    pub album_count: u32,
    pub track_count: u32,
    pub art_hash: Option<String>,
    pub liked: bool,
}

/// What can be liked. Artists are keyed by album artist name (case-insensitive).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FavoriteKind {
    Track,
    Album,
    Artist,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FavoriteCounts {
    pub tracks: u32,
    pub albums: u32,
    pub artists: u32,
}

/// A game that has rips, with how many (SiivaGunner → Games).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RipGameRow {
    pub name: String,
    pub track_count: u32,
    pub art_hash: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GenreRow {
    pub name: String,
    pub track_count: u32,
    pub album_count: u32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SortDir {
    #[default]
    Asc,
    Desc,
}

/// Sortable track columns (the TS used `keyof TrackRow`; these are the ones the UI sorts by).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TrackSortKey {
    Title,
    Artist,
    Album,
    AlbumArtist,
    TrackNo,
    DiscNo,
    Year,
    Genre,
    DurationMs,
    Codec,
    Bitrate,
    Rating,
    AddedAt,
    PlayCount,
    LastPlayed,
    LikedAt,
    Composer,
    RipGame,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TrackSort {
    pub key: TrackSortKey,
    pub dir: SortDir,
}

/// The phone's built-in lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlayedFilter {
    /// Recently played, latest first (capped at 100).
    Recent,
    /// Most played (capped at 100).
    Most,
    /// Not played yet.
    Never,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TrackQuery {
    pub search: Option<String>,
    pub album_id: Option<i64>,
    pub album_artist: Option<String>,
    pub artist: Option<String>,
    pub genre: Option<String>,
    pub playlist_id: Option<String>,
    pub sort: Option<TrackSort>,
    pub limit: Option<u32>,
    pub offset: Option<u32>,
    pub recently_added: Option<bool>,
    /// Default Main; album and playlist lookups default to All (a rip album must still open).
    pub collection: Option<LibraryCollection>,
    /// With collection Rips: only these rip collections (e.g. ["YouTube"] for season albums).
    pub rip_kinds: Option<Vec<String>>,
    /// Only rips of this game (SiivaGunner → Games).
    pub rip_game: Option<String>,
    /// Only liked tracks (collection defaults to All). Without an explicit sort, most recently
    /// liked first.
    pub liked: Option<bool>,
    pub played: Option<PlayedFilter>,
}

/// One play from the listening history (every device's synced plays), newest first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    pub track: TrackRow,
    pub played_at: i64,
    /// Device that played it (this computer, another computer or the phone).
    pub device_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryStats {
    /// Counts cover the main library only.
    pub tracks: u32,
    pub albums: u32,
    pub artists: u32,
    pub duration_ms: u64,
    pub bytes: u64,
    pub rip_tracks: u32,
    pub rip_albums: u32,
    pub library_root: String,
    pub scanning: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InLibraryStatus {
    InLibrary,
    Partial,
    Missing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct InLibraryBadge {
    pub status: InLibraryStatus,
    pub have: u32,
    pub total: u32,
}

// ---------------------------------------------------------------------------------------------
// Library API types (port of `src/shared/ipc/library.ts`). JSON spelling follows the TypeScript so
// smart playlist rules and other persisted documents round-trip with the Electron build.
// ---------------------------------------------------------------------------------------------

/// `library:tracks` result: one page of rows plus how many match the query.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TracksPage {
    pub rows: Vec<TrackRow>,
    pub total: u32,
}

/// `library:search` result (text, collection = Main).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResult {
    /// The first 50 matching songs; `track_total` counts them all.
    pub tracks: Vec<TrackRow>,
    pub track_total: u32,
    pub albums: Vec<AlbumRow>,
    /// Empty for rips (they're all by SiIvaGunner).
    pub artists: Vec<ArtistRow>,
    /// Games whose name matches (rips only).
    pub games: Vec<RipGameRow>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlbumDetail {
    pub album: AlbumRow,
    pub tracks: Vec<TrackRow>,
}

/// Get Info patch: tag field name (a `TrackTags` key, e.g. "title", "tracknumber") to new value;
/// JSON `null` or `""` clears the field. Only listed fields change.
pub type TagPatch = serde_json::Map<String, serde_json::Value>;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditTagsRequest {
    pub ids: Vec<i64>,
    pub patch: TagPatch,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditTagsError {
    pub id: i64,
    pub error: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditTagsResult {
    pub updated: u32,
    pub moved: u32,
    pub errors: Vec<EditTagsError>,
}

/// Picture bytes plus MIME type (embedded art, Get Info artwork edits).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Artwork {
    pub data: Vec<u8>,
    pub mime: String,
}

/// `library:getTags` result.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TagsInfo {
    pub tags: TrackTags,
    pub has_art: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayGainInfo {
    pub track_gain: Option<f64>,
    pub track_peak: Option<f64>,
    pub album_gain: Option<f64>,
    pub album_peak: Option<f64>,
}

/// Everything the player needs to play a library track.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryPlayItem {
    /// `t<trackId>`: unique per library row (two files can share a Valence ID).
    pub id: String,
    pub track_id: i64,
    /// Absolute path of the file.
    pub path: std::path::PathBuf,
    pub title: String,
    pub artist: String,
    pub album: String,
    /// `a<albumId>` when the track belongs to an album.
    pub album_key: Option<String>,
    pub track_no: Option<u32>,
    pub disc_no: Option<u32>,
    pub duration_ms: u64,
    /// Art hash; resolve to an image file with `Library::art_path(hash, 600)`. (The Electron build
    /// passed a `valence-art://` URL here.)
    pub art_hash: Option<String>,
    pub valence_id: Option<String>,
    pub rg: ReplayGainInfo,
}

/// `library:recordPlay` argument (sent by the player when a play finishes or is skipped).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordPlay {
    pub track_id: i64,
    /// Epoch ms when playback started.
    pub played_at: i64,
    /// Milliseconds listened.
    pub ms: f64,
    pub completed: bool,
    pub skipped: bool,
}

/// `library:setLiked` first argument. Artists are named by album artist (matched case-insensitively).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum SetLikedRequest {
    Track { ids: Vec<i64> },
    Album { ids: Vec<i64> },
    Artist { names: Vec<String> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AlbumSort {
    Artist,
    Title,
    Year,
    Added,
    LikedAt,
}

/// `library:albums` / `library:albumsPage` query.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AlbumQuery {
    pub album_artist: Option<String>,
    pub genre: Option<String>,
    pub search: Option<String>,
    /// Default Artist; with `liked` and no sort, most recently liked first.
    pub sort: Option<AlbumSort>,
    pub limit: Option<u32>,
    pub offset: Option<u32>,
    /// Default Main (All with `liked`).
    pub collection: Option<LibraryCollection>,
    pub rip_kinds: Option<Vec<String>>,
    /// Only liked albums.
    pub liked: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlbumsPage {
    pub rows: Vec<AlbumRow>,
    /// Albums matching the query, ignoring offset/limit.
    pub total: u32,
}

/// `library:artists` query.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ArtistQuery {
    pub search: Option<String>,
    /// Default Main (All with `liked`).
    pub collection: Option<LibraryCollection>,
    pub liked: Option<bool>,
    /// Only these album artists (case-insensitive).
    pub names: Option<Vec<String>>,
}

/// `library:genres` query.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GenreQuery {
    pub collection: Option<LibraryCollection>,
}

/// 7d / 30d / 90d are calendar days including today; Year is the last 365 days.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StatsRange {
    #[serde(rename = "7d")]
    Days7,
    #[default]
    #[serde(rename = "30d")]
    Days30,
    #[serde(rename = "90d")]
    Days90,
    #[serde(rename = "year")]
    Year,
    #[serde(rename = "all")]
    All,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TopTrack {
    #[serde(flatten)]
    pub track: TrackRow,
    pub plays: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TopAlbum {
    #[serde(flatten)]
    pub album: AlbumRow,
    pub plays: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TopArtist {
    pub name: String,
    pub plays: u32,
    pub ms: u64,
    pub art_hash: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DayStat {
    /// YYYY-MM-DD, local time.
    pub day: String,
    pub plays: u32,
    pub ms: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FormatCount {
    /// 'FLAC', 'FLAC 24/96', 'MP3 320', 'AAC 256'...
    pub label: String,
    pub tracks: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListeningStats {
    /// Plays (not skips) in range.
    pub plays: u32,
    pub skips: u32,
    /// Time listened in range, skips included.
    pub ms: u64,
    pub distinct_tracks: u32,
    pub distinct_artists: u32,
    /// All collections (rips included); `hq_rip` tells them apart.
    pub top_tracks: Vec<TopTrack>,
    pub top_albums: Vec<TopAlbum>,
    /// By album artist (track artist on Various Artists compilations).
    pub top_artists: Vec<TopArtist>,
    /// Every local day from the range start (for Year / All: the first play, at most 400 days
    /// back) to today.
    pub by_day: Vec<DayStat>,
    /// Plays per local hour 0..23.
    pub by_hour: Vec<u32>,
    /// Plays per weekday, Monday = 0.
    pub by_weekday: Vec<u32>,
    /// Main-library tracks per format, most common first.
    pub formats: Vec<FormatCount>,
    pub library: LibraryStats,
    /// Earliest play in range (ever, for All), or None.
    pub first_play: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ArtSource {
    /// The archived `cover-original.*` next to the lossless masters.
    Archive,
    /// The picture embedded in the album's files, at full size.
    Embedded,
}

/// `library:artOriginal` result: the best full-resolution cover of an album, as a file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtOriginal {
    pub path: std::path::PathBuf,
    pub source: ArtSource,
}

/// A vibrant representative color of a cover, for UI tinting.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ArtColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    /// Relative luminance 0..1 of the average image (for choosing light/dark overlays).
    pub luminance: f64,
}

// ---- playlists ----

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlaylistKind {
    /// `~/Music/Playlists/<Name>.m3u8`.
    Static,
    /// Rules in `.valence/playlists/smart-*.json`, evaluated on read.
    Smart,
    /// Mirror of a source (TIDAL...) playlist: an m3u8 plus `.valence/playlists/mirror-*.json`.
    Mirror,
}

impl PlaylistKind {
    pub fn as_str(self) -> &'static str {
        match self {
            PlaylistKind::Static => "static",
            PlaylistKind::Smart => "smart",
            PlaylistKind::Mirror => "mirror",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "static" => Some(PlaylistKind::Static),
            "smart" => Some(PlaylistKind::Smart),
            "mirror" => Some(PlaylistKind::Mirror),
            _ => None,
        }
    }
}

/// Smart playlist rule fields. Boolean fields (lossless, compilation, liked) take op Is / IsNot
/// with a boolean value; `liked` means the track itself is in favorites.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SmartField {
    Title,
    Artist,
    Album,
    AlbumArtist,
    Genre,
    Year,
    Rating,
    PlayCount,
    SkipCount,
    AddedAt,
    LastPlayed,
    DurationMs,
    Codec,
    Lossless,
    Source,
    Compilation,
    HqRip,
    Liked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SmartOp {
    Is,
    IsNot,
    Contains,
    NotContains,
    StartsWith,
    Gt,
    Lt,
    Between,
    InLast,
    NotInLast,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SmartRule {
    pub field: SmartField,
    pub op: SmartOp,
    /// String, number or boolean (JSON value, as stored in the rules document).
    pub value: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value2: Option<f64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SmartMatch {
    #[default]
    All,
    Any,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SmartSort {
    Random,
    Title,
    Artist,
    AddedAt,
    LastPlayed,
    PlayCount,
    Rating,
    LikedAt,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SmartRules {
    #[serde(rename = "match", default)]
    pub match_: SmartMatch,
    #[serde(default)]
    pub rules: Vec<SmartRule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sort: Option<SmartSort>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistInfo {
    pub id: String,
    pub name: String,
    pub kind: PlaylistKind,
    /// Library-relative path of the m3u8 (None for smart playlists).
    pub rel_path: Option<String>,
    pub source_key: Option<String>,
    pub rules: Option<SmartRules>,
    pub count: u32,
    pub updated_at: i64,
}

// ---- scanning and change notifications ----

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanError {
    pub rel: String,
    pub error: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PathMove {
    pub from: String,
    pub to: String,
}

/// `library:rescan` result.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanSummary {
    pub added: u32,
    pub updated: u32,
    pub removed: u32,
    pub unchanged: u32,
    pub errors: Vec<ScanError>,
    /// Syncthing conflict copies of audio files found (left alone).
    pub conflicts: u32,
    /// Playlist files seen under `Playlists/`.
    pub playlists: u32,
    pub touched_albums: Vec<i64>,
    pub moved: Vec<PathMove>,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanProgress {
    pub done: u32,
    pub total: u32,
}

/// `library:changed` payload: what changed, so views can refresh just that.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryChange {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tracks: Option<Vec<i64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub albums: Option<Vec<i64>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub full: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub plays: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub playlists: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub favorites: bool,
}

/// Events from `Library::subscribe()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LibraryEvent {
    /// `library:changed`.
    Changed(LibraryChange),
    /// `library:scanProgress`: Some while a big scan runs, None when it finished.
    ScanProgress(Option<ScanProgress>),
    /// `settings:themesChanged`: a file in `~/Music/.valence/themes` changed.
    ThemesChanged,
}

// ---------------------------------------------------------------------------------------------
// Settings API types (port of `src/shared/ipc/settings.ts`).
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeTier {
    Full,
    Glass,
    Flat,
    Minimal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeScheme {
    Light,
    Dark,
}

/// A user theme file, validated. Token maps are CSS custom property names (always with the
/// leading `--`) to values.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThemeFile {
    /// "user:<file name without .json>"
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    /// Forces light/dark; None = follow system.
    pub scheme: Option<ThemeScheme>,
    pub max_tier: Option<ThemeTier>,
    /// false = never tint from album art.
    pub art_tint: Option<bool>,
    /// #rrggbb, lower case.
    pub accent: Option<String>,
    /// Applied in both light and dark, in file order.
    pub tokens: Option<Vec<(String, String)>>,
    /// Applied only when the window is light / dark (after `tokens`).
    pub light: Option<Vec<(String, String)>>,
    pub dark: Option<Vec<(String, String)>>,
    pub css: Option<String>,
    /// File name inside the themes folder.
    pub file: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThemeError {
    pub file: String,
    pub error: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserThemes {
    pub dir: std::path::PathBuf,
    pub themes: Vec<ThemeFile>,
    pub errors: Vec<ThemeError>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub version: String,
    pub library_root: std::path::PathBuf,
    pub data_dir: std::path::PathBuf,
    pub inbox_dir: std::path::PathBuf,
    pub archive_dir: Option<std::path::PathBuf>,
    pub device_id: String,
    pub platform: String,
}
