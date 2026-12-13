//! Public, serializable playback types shared by the [`Player`](crate::Player), the UI and the
//! mini player (port of `src/renderer/audio/types.ts`).
//!
//! Field names keep the TypeScript JSON spelling so persisted player settings and resume points
//! written by the Electron build still parse.

use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use valence_core::model::TrackRow;

/// A queue entry: the library row plus the absolute path the engine decodes.
#[derive(Debug, Clone, PartialEq)]
pub struct QueueItem {
    pub track: TrackRow,
    pub path: PathBuf,
}

/// Queue entries are shared between the queue, snapshots and events, so they travel as `Arc`s.
pub type Item = Arc<QueueItem>;

impl QueueItem {
    pub fn new(track: TrackRow, path: impl Into<PathBuf>) -> Self {
        Self { track, path: path.into() }
    }

    /// Identity of the entry. The TS player used `t<trackId>`: one id per library row, so two
    /// files that share a Valence ID are never confused.
    pub fn id(&self) -> i64 {
        self.track.id
    }

    /// Album identity (`albumKey` in the TS): the library album id.
    pub fn album_key(&self) -> Option<i64> {
        self.track.album_id
    }

    pub fn duration_ms(&self) -> u64 {
        self.track.duration_ms
    }

    pub fn replay_gain(&self) -> ReplayGainInfo {
        ReplayGainInfo {
            track_gain: self.track.rg_track_gain,
            track_peak: self.track.rg_track_peak,
            album_gain: self.track.rg_album_gain,
            album_peak: self.track.rg_album_peak,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayGainInfo {
    pub track_gain: Option<f64>,
    pub track_peak: Option<f64>,
    pub album_gain: Option<f64>,
    pub album_peak: Option<f64>,
}

impl ReplayGainInfo {
    pub fn is_empty(&self) -> bool {
        self.track_gain.is_none() && self.album_gain.is_none()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RepeatMode {
    #[default]
    Off,
    All,
    One,
}

impl RepeatMode {
    /// off -> all -> one -> off (the repeat button).
    pub fn cycled(self) -> Self {
        match self {
            RepeatMode::Off => RepeatMode::All,
            RepeatMode::All => RepeatMode::One,
            RepeatMode::One => RepeatMode::Off,
        }
    }
}

/// ReplayGain mode. `Auto`: album gain while an album plays in order, track gain otherwise.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RgMode {
    Off,
    Track,
    Album,
    #[default]
    Auto,
}

/// EQ preset names, spelled as the TS stored them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EqPreset {
    #[default]
    Flat,
    #[serde(rename = "Bass Boost")]
    BassBoost,
    #[serde(rename = "Treble Boost")]
    TrebleBoost,
    Vocal,
    Loudness,
    Electronic,
    Rock,
    Acoustic,
    Custom,
}

impl EqPreset {
    /// Every named preset (the picker's order), without `Custom`.
    pub const NAMED: [EqPreset; 8] = [
        EqPreset::Flat,
        EqPreset::BassBoost,
        EqPreset::TrebleBoost,
        EqPreset::Vocal,
        EqPreset::Loudness,
        EqPreset::Electronic,
        EqPreset::Rock,
        EqPreset::Acoustic,
    ];

    pub fn label(self) -> &'static str {
        match self {
            EqPreset::Flat => "Flat",
            EqPreset::BassBoost => "Bass Boost",
            EqPreset::TrebleBoost => "Treble Boost",
            EqPreset::Vocal => "Vocal",
            EqPreset::Loudness => "Loudness",
            EqPreset::Electronic => "Electronic",
            EqPreset::Rock => "Rock",
            EqPreset::Acoustic => "Acoustic",
            EqPreset::Custom => "Custom",
        }
    }
}

/// 10-band graphic EQ state (31 Hz .. 16 kHz), gains in dB within ±12.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct EqState {
    pub enabled: bool,
    pub preset: EqPreset,
    pub gains: [f32; 10],
}

impl Default for EqState {
    fn default() -> Self {
        Self { enabled: false, preset: EqPreset::Flat, gains: [0.0; 10] }
    }
}

/// Where the queue's context came from (shown as "Playing from …").
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceKind {
    Album,
    Playlist,
    Search,
    Artist,
    Library,
    Autoplay,
    #[default]
    Other,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct QueueSource {
    pub kind: SourceKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

impl QueueSource {
    pub fn new(kind: SourceKind) -> Self {
        Self { kind, id: None, title: None }
    }
    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }
    /// The source autoplay picks continue from.
    pub fn autoplay() -> Self {
        Self::new(SourceKind::Autoplay).with_title("Autoplay")
    }
}

/// `Time` pauses at `ends_at` (epoch ms); `Track` at the end of the current track; `Album` when
/// the album changes or the queue context ends.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "lowercase")]
pub enum SleepTimer {
    #[default]
    Off,
    Time {
        #[serde(rename = "endsAt")]
        ends_at: i64,
        minutes: f64,
    },
    Track,
    Album,
}

/// What the UI asks for; [`policy::normalize_sleep`](crate::policy::normalize_sleep) turns it
/// into a [`SleepTimer`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SleepRequest {
    Off,
    /// Pause after this many minutes from now.
    Minutes(f64),
    /// Pause at this wall-clock time (epoch ms).
    EndsAt(i64),
    Track,
    Album,
}

/// Preferences the host app mirrors into the Player from shared Settings (`playback.*` keys).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackPrefs {
    /// Continue with similar tracks when the queue runs out.
    pub autoplay: bool,
    /// Fade out over the last 20 s of a timed sleep timer.
    pub sleep_fade: bool,
    /// Sum both channels to mono.
    pub mono: bool,
    /// -1 (left only) .. 0 (center) .. 1 (right only).
    pub balance: f64,
    /// Gain ramp for play/pause/stop and manual track changes; 0 = the engine's short anti-click ramps.
    pub fade_ms: u32,
    /// Previous restarts the current track when more than this far in; 0 = always go back.
    pub prev_restart_ms: u32,
}

impl Default for PlaybackPrefs {
    fn default() -> Self {
        crate::policy::DEFAULT_PREFS
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ContextSnapshot {
    pub source: Option<QueueSource>,
    /// Upcoming context items in play order (shuffle-aware), capped.
    pub upcoming: Vec<Item>,
    /// Position of the current context item in play order, -1 when none.
    pub position: i64,
    pub length: usize,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ContinuationSnapshot {
    pub source: Option<QueueSource>,
    pub upcoming: Vec<Item>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct QueueSnapshot {
    /// User-added items; always play before the context continues.
    pub up_next: Vec<Item>,
    pub context: ContextSnapshot,
    /// Queued to follow when the context runs out (autoplay picks); becomes the context when reached.
    pub continuation: Option<ContinuationSnapshot>,
    /// The last 50 played, oldest first.
    pub history: Vec<Item>,
}

/// Full player state. The UI renders from this; position-only changes arrive at ~4 Hz in
/// [`PlayerEvent::State`] and at ~20 Hz in [`PlayerEvent::Position`], and
/// [`Player::position_ms`](crate::Player::position_ms) is cheap enough to poll every frame.
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerState {
    pub current: Option<Item>,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub playing: bool,
    pub buffering: bool,
    pub volume: f32,
    pub muted: bool,
    pub shuffle: bool,
    pub repeat: RepeatMode,
    pub queue: Arc<QueueSnapshot>,
    pub crossfade_sec: f32,
    pub rg_mode: RgMode,
    pub preamp_db: f32,
    pub eq: EqState,
    /// `"default"` follows the system default device.
    pub output_device_id: String,
    pub sleep: SleepTimer,
    /// Pause at the end of the current track (then turns itself off).
    pub stop_after_current: bool,
    pub error: Option<String>,
    pub prefs: PlaybackPrefs,
    /// Device rate the engine runs at (0 before the output opened).
    pub sample_rate: u32,
}

impl Default for PlayerState {
    fn default() -> Self {
        Self {
            current: None,
            position_ms: 0,
            duration_ms: 0,
            playing: false,
            buffering: false,
            volume: 0.8,
            muted: false,
            shuffle: false,
            repeat: RepeatMode::Off,
            queue: Arc::new(QueueSnapshot { context: ContextSnapshot { position: -1, ..Default::default() }, ..Default::default() }),
            crossfade_sec: 0.0,
            rg_mode: RgMode::Auto,
            preamp_db: 0.0,
            eq: EqState::default(),
            output_device_id: "default".into(),
            sleep: SleepTimer::Off,
            stop_after_current: false,
            error: None,
            prefs: PlaybackPrefs::default(),
            sample_rate: 0,
        }
    }
}

/// A finished listen long enough to count as a play (half the track, or 4 minutes).
/// The UI calls `Library::record_play(track id, started_at, played_ms, completed, skipped = false)`.
#[derive(Debug, Clone, PartialEq)]
pub struct PlayLogged {
    pub item: Item,
    pub played_ms: u64,
    /// Reached the natural end of the track.
    pub completed: bool,
    /// Epoch ms when this play started.
    pub started_at: i64,
}

/// A track skipped in its first 30 s. The UI calls `Library::record_play(.., completed = false,
/// skipped = true)`.
#[derive(Debug, Clone, PartialEq)]
pub struct SkipLogged {
    pub item: Item,
    pub played_ms: u64,
    pub started_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputDevice {
    /// `"default"` for the system default; otherwise a cpal device id.
    pub device_id: String,
    pub label: String,
}

/// Asks the host for similar tracks once ≤ 1 item is left to play (prefs.autoplay, repeat off).
/// Ids are library track ids; `seed` is the last few played (most recent last).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoplayRequest {
    pub seed: Vec<i64>,
    pub exclude: Vec<i64>,
    /// How many to ask for (the TS asked `library:similar` for 20).
    pub count: usize,
}

/// Where to pick up after a restart (`valence.player.resume` in the TS).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResumePoint {
    /// Library ids of the queue context, in its original order.
    pub ids: Vec<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<QueueSource>,
    /// Library id of the item that was playing.
    pub current: i64,
    #[serde(default)]
    pub position_ms: u64,
}

/// Events on [`Player::subscribe`](crate::Player::subscribe).
#[derive(Debug, Clone)]
pub enum PlayerEvent {
    /// Full state; coalesced, position-only changes throttled to ~4 Hz.
    State(Arc<PlayerState>),
    /// Every engine position report (~20 Hz), for smooth seek bars.
    Position { position_ms: u64, duration_ms: u64 },
    /// The current item changed (None: the queue ended or was cleared).
    TrackChanged(Option<Item>),
    /// Count a play (`Library::record_play` with `skipped = false`).
    Played(PlayLogged),
    /// Count a skip (`Library::record_play` with `completed = false, skipped = true`).
    Skipped(SkipLogged),
    /// The queue ran out.
    Ended,
    /// A track failed to decode (the player moves on); `message` is ready to toast.
    Error { item: Option<Item>, message: String },
    /// The output device list or the device in use changed (re-read `output_devices()`).
    DevicesChanged,
}
