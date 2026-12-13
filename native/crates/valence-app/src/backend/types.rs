//! Library API types come from `valence_core::model`; playback types are ports of
//! `src/renderer/audio/types.ts` until valence-audio exports its own.

pub use valence_core::model::{
    AlbumDetail, AlbumQuery, AlbumSort, AlbumsPage, DayStat, EditTagsResult, FormatCount, LibraryChange, ListeningStats, PlaylistInfo,
    PlaylistKind, SearchResult, SmartField, SmartMatch, SmartOp, SmartRule, SmartRules, SmartSort, StatsRange, TopAlbum, TopArtist,
    TopTrack, TracksPage,
};

/// library:setLiked's target.
#[derive(Debug, Clone)]
pub enum LikeTarget {
    Tracks(Vec<i64>),
    Albums(Vec<i64>),
    Artists(Vec<String>),
}

/// Library, settings and theme-folder events, merged for the UI.
#[derive(Debug, Clone)]
pub enum LibraryEvent {
    Changed(LibraryChange),
    ScanProgress(Option<(u32, u32)>),
    SettingChanged(String, serde_json::Value),
    ThemesChanged,
}

// ---- playback (renderer/audio/types.ts) ----

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlayItem {
    pub id: String,
    pub track_id: Option<i64>,
    pub path: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_key: Option<String>,
    pub track_no: Option<u32>,
    pub disc_no: Option<u32>,
    pub duration_ms: u64,
    pub art_hash: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RepeatMode {
    #[default]
    Off,
    All,
    One,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    Album,
    Playlist,
    Search,
    Artist,
    Library,
    Autoplay,
    Other,
}

#[derive(Debug, Clone, PartialEq)]
pub struct QueueSource {
    pub kind: SourceKind,
    pub id: Option<String>,
    pub title: Option<String>,
}

impl QueueSource {
    pub fn new(kind: SourceKind, id: Option<String>, title: impl Into<String>) -> Self {
        Self { kind, id, title: Some(title.into()) }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub enum SleepTimer {
    #[default]
    Off,
    Time {
        ends_at: i64,
        minutes: u32,
    },
    Track,
    Album,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct QueueContext {
    pub source: Option<QueueSource>,
    pub upcoming: Vec<PlayItem>,
    pub position: i64,
    pub length: u32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct QueueSnapshot {
    pub up_next: Vec<PlayItem>,
    pub context: QueueContext,
    pub continuation: Option<(Option<QueueSource>, Vec<PlayItem>)>,
    pub history: Vec<PlayItem>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EqState {
    pub enabled: bool,
    pub preset: String,
    pub gains: Vec<f32>,
}

impl Default for EqState {
    fn default() -> Self {
        Self { enabled: false, preset: "Flat".into(), gains: vec![0.; 10] }
    }
}

pub const EQ_PRESETS: &[&str] = &["Flat", "Bass Boost", "Treble Boost", "Vocal", "Loudness", "Electronic", "Rock", "Acoustic"];

#[derive(Debug, Clone, PartialEq)]
pub struct PlayerState {
    pub current: Option<PlayItem>,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub playing: bool,
    pub buffering: bool,
    pub volume: f32,
    pub muted: bool,
    pub shuffle: bool,
    pub repeat: RepeatMode,
    pub queue: QueueSnapshot,
    pub crossfade_sec: f32,
    /// "off" | "track" | "album" | "auto"
    pub rg_mode: String,
    pub preamp_db: f32,
    pub eq: EqState,
    pub output_device: String,
    pub sleep: SleepTimer,
    pub stop_after_current: bool,
    pub error: Option<String>,
}

impl Default for PlayerState {
    fn default() -> Self {
        Self {
            current: None,
            position_ms: 0,
            duration_ms: 0,
            playing: false,
            buffering: false,
            volume: 1.,
            muted: false,
            shuffle: false,
            repeat: RepeatMode::Off,
            queue: QueueSnapshot::default(),
            crossfade_sec: 0.,
            rg_mode: "auto".into(),
            preamp_db: 0.,
            eq: EqState::default(),
            output_device: String::new(),
            sleep: SleepTimer::Off,
            stop_after_current: false,
            error: None,
        }
    }
}

#[derive(Debug, Clone)]
pub enum PlayerCommand {
    Toggle,
    Play,
    Next,
    Prev,
    Seek(u64),
    SeekBy(i64),
    SetVolume(f32),
    SetMuted(bool),
    SetQueue { items: Vec<PlayItem>, start: usize, source: Option<QueueSource> },
    PlayNext(Vec<PlayItem>),
    AddToQueue(Vec<PlayItem>),
    RemoveUpNext(usize),
    MoveUpNext(usize, usize),
    ClearUpNext,
    RemoveUpcoming(usize),
    MoveUpcoming(usize, usize),
    PlayUpNextAt(usize),
    JumpTo(i64),
    SetShuffle(bool),
    CycleRepeat,
    SetCrossfade(f32),
    SetRgMode(String),
    SetPreamp(f32),
    SetEqEnabled(bool),
    SetEqPreset(String),
    SetEqBand(usize, f32),
    SetOutputDevice(String),
    SetSleepTimer(SleepTimer),
    SetStopAfterCurrent(bool),
}

#[derive(Debug, Clone)]
pub enum PlayerEvent {
    State,
    Position {
        position_ms: u64,
        duration_ms: u64,
    },
    /// A play to log (`Library::record_play`).
    Played {
        track_id: i64,
        started_at: i64,
        played_ms: u64,
        completed: bool,
        skipped: bool,
    },
    Error(String),
}
