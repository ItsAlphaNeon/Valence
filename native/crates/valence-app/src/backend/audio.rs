//! Adapter onto the real playback engine (`valence_audio::Player`): translates the UI's commands,
//! state snapshots and events, resolves queue entries through the library, and runs the OS media
//! controls (SMTC) and Discord presence.

use std::{path::PathBuf, sync::Arc};

use crossbeam_channel::{Receiver, unbounded};
use parking_lot::Mutex;
use valence_audio as va;
use valence_core::model::TrackRow;

use super::*;

/// `Library::similar(seed, exclude, n)`.
pub type SimilarFn = Arc<dyn Fn(&[i64], &[i64], usize) -> Vec<i64> + Send + Sync>;

/// What the player needs from the library (resume after restart, autoplay, queue entries).
pub struct CoreBridge {
    pub lib: Arc<dyn LibraryApi>,
    pub similar: SimilarFn,
}

impl CoreBridge {
    pub fn queue_items(&self, ids: &[i64]) -> Vec<va::QueueItem> {
        let rows: std::collections::HashMap<i64, TrackRow> = self.lib.tracks_by_ids(ids).into_iter().map(|t| (t.id, t)).collect();
        self.lib
            .play_items(ids)
            .into_iter()
            .filter_map(|p| {
                let id = p.track_id?;
                rows.get(&id).map(|t| va::QueueItem::new(t.clone(), PathBuf::from(p.path)))
            })
            .collect()
    }
}

impl va::LibraryBridge for CoreBridge {
    fn items(&self, ids: &[i64]) -> Vec<va::QueueItem> {
        self.queue_items(ids)
    }
    fn similar(&self, seed: &[i64], exclude: &[i64], n: usize) -> Vec<i64> {
        (self.similar)(seed, exclude, n)
    }
}

pub struct AudioPlayer {
    pub player: va::Player,
    bridge: Arc<CoreBridge>,
    media: Mutex<Option<va::integrations::media_session::MediaSession>>,
    keys: Mutex<Option<va::integrations::media_keys::GlobalMediaKeys>>,
    discord: Mutex<Option<va::integrations::discord::Discord>>,
}

impl AudioPlayer {
    pub fn new(player: va::Player, bridge: Arc<CoreBridge>) -> Self {
        AudioPlayer { player, bridge, media: Mutex::new(None), keys: Mutex::new(None), discord: Mutex::new(None) }
    }
}

fn play_item(i: &va::QueueItem) -> PlayItem {
    let t = &i.track;
    PlayItem {
        id: format!("t{}", t.id),
        track_id: Some(t.id),
        path: i.path.to_string_lossy().to_string(),
        title: t.title.clone(),
        artist: t.artist.clone(),
        album: t.album.clone(),
        album_key: t.album_id.map(|a| format!("a{a}")),
        track_no: t.track_no,
        disc_no: t.disc_no,
        duration_ms: t.duration_ms,
        art_hash: t.art_hash.clone(),
    }
}

fn source_in(s: &va::QueueSource) -> QueueSource {
    QueueSource {
        kind: match s.kind {
            va::SourceKind::Album => SourceKind::Album,
            va::SourceKind::Playlist => SourceKind::Playlist,
            va::SourceKind::Search => SourceKind::Search,
            va::SourceKind::Artist => SourceKind::Artist,
            va::SourceKind::Library => SourceKind::Library,
            va::SourceKind::Autoplay => SourceKind::Autoplay,
            va::SourceKind::Other => SourceKind::Other,
        },
        id: s.id.clone(),
        title: s.title.clone(),
    }
}

fn source_out(s: &QueueSource) -> va::QueueSource {
    va::QueueSource {
        kind: match s.kind {
            SourceKind::Album => va::SourceKind::Album,
            SourceKind::Playlist => va::SourceKind::Playlist,
            SourceKind::Search => va::SourceKind::Search,
            SourceKind::Artist => va::SourceKind::Artist,
            SourceKind::Library => va::SourceKind::Library,
            SourceKind::Autoplay => va::SourceKind::Autoplay,
            SourceKind::Other => va::SourceKind::Other,
        },
        id: s.id.clone(),
        title: s.title.clone(),
    }
}

fn rg_str(m: va::RgMode) -> &'static str {
    match m {
        va::RgMode::Off => "off",
        va::RgMode::Track => "track",
        va::RgMode::Album => "album",
        va::RgMode::Auto => "auto",
    }
}

fn preset_of(name: &str) -> va::EqPreset {
    va::EqPreset::NAMED.into_iter().find(|p| p.label() == name).unwrap_or(va::EqPreset::Custom)
}

pub fn state_in(s: &va::PlayerState) -> PlayerState {
    let q = &s.queue;
    PlayerState {
        current: s.current.as_deref().map(play_item),
        position_ms: s.position_ms,
        duration_ms: s.duration_ms,
        playing: s.playing,
        buffering: s.buffering,
        volume: s.volume,
        muted: s.muted,
        shuffle: s.shuffle,
        repeat: match s.repeat {
            va::RepeatMode::Off => RepeatMode::Off,
            va::RepeatMode::All => RepeatMode::All,
            va::RepeatMode::One => RepeatMode::One,
        },
        queue: QueueSnapshot {
            up_next: q.up_next.iter().map(|i| play_item(i)).collect(),
            context: QueueContext {
                source: q.context.source.as_ref().map(source_in),
                upcoming: q.context.upcoming.iter().map(|i| play_item(i)).collect(),
                position: q.context.position,
                length: q.context.length as u32,
            },
            continuation: q
                .continuation
                .as_ref()
                .map(|c| (c.source.as_ref().map(source_in), c.upcoming.iter().map(|i| play_item(i)).collect())),
            history: q.history.iter().map(|i| play_item(i)).collect(),
        },
        crossfade_sec: s.crossfade_sec,
        rg_mode: rg_str(s.rg_mode).into(),
        preamp_db: s.preamp_db,
        eq: EqState { enabled: s.eq.enabled, preset: s.eq.preset.label().into(), gains: s.eq.gains.to_vec() },
        output_device: s.output_device_id.clone(),
        sleep: match s.sleep {
            va::SleepTimer::Off => SleepTimer::Off,
            va::SleepTimer::Time { ends_at, minutes } => SleepTimer::Time { ends_at, minutes: minutes.round() as u32 },
            va::SleepTimer::Track => SleepTimer::Track,
            va::SleepTimer::Album => SleepTimer::Album,
        },
        stop_after_current: s.stop_after_current,
        error: s.error.clone(),
    }
}

impl AudioPlayer {
    fn items(&self, items: &[PlayItem]) -> Vec<va::QueueItem> {
        let ids: Vec<i64> = items.iter().filter_map(|i| i.track_id).collect();
        self.bridge.queue_items(&ids)
    }

    /// OS media controls (needs the main window on Windows) and Discord presence.
    pub fn start_integrations(&self, hwnd: Option<isize>, settings: &dyn Fn(&str) -> Option<serde_json::Value>) {
        let lib = self.bridge.lib.clone();
        let art: va::integrations::media_session::ArtResolver =
            Arc::new(move |i: &va::QueueItem| i.track.art_hash.as_deref().and_then(|h| lib.art_path(h, 640)));
        let cfg = va::integrations::media_session::MediaSessionConfig {
            hwnd: hwnd.map(|h| h as *mut std::ffi::c_void),
            display_name: "Valence".into(),
            dbus_name: "valence".into(),
            art: Some(art),
        };
        match va::integrations::media_session::MediaSession::start(&self.player, cfg) {
            Ok(s) => *self.media.lock() = Some(s),
            Err(e) => tracing::warn!("media controls: {e}"),
        }
        if settings(va::integrations::media_keys::KEY).and_then(|v| v.as_bool()).unwrap_or(false) {
            match va::integrations::media_keys::GlobalMediaKeys::start(&self.player) {
                Ok(k) => *self.keys.lock() = Some(k),
                Err(e) => tracing::warn!("global media keys: {e}"),
            }
        }
        let cfg = va::integrations::discord::DiscordConfig::from_settings(settings);
        *self.discord.lock() = Some(va::integrations::discord::Discord::start(&self.player, cfg));
    }

    pub fn settings_changed(&self, key: &str, settings: &dyn Fn(&str) -> Option<serde_json::Value>) {
        if key.starts_with("playback.") {
            self.player.set_prefs(va::PlaybackPrefs::from_settings(settings));
        }
        if key.starts_with("discord.")
            && let Some(d) = self.discord.lock().as_ref()
        {
            d.set_config(va::integrations::discord::DiscordConfig::from_settings(settings));
        }
    }
}

impl PlayerApi for AudioPlayer {
    fn state(&self) -> PlayerState {
        let s = self.player.state();
        let mut st = state_in(&s);
        st.position_ms = self.player.position_ms();
        st
    }

    fn command(&self, c: PlayerCommand) {
        use va::PlayerCommand as V;
        let cmd = match c {
            PlayerCommand::Toggle => V::Toggle,
            PlayerCommand::Play => V::Play,
            PlayerCommand::Next => V::Next,
            PlayerCommand::Prev => V::Prev,
            PlayerCommand::Seek(ms) => V::Seek(ms),
            PlayerCommand::SeekBy(d) => V::SeekBy(d),
            PlayerCommand::SetVolume(v) => V::SetVolume(v),
            PlayerCommand::SetMuted(m) => V::SetMuted(m),
            PlayerCommand::SetQueue { items, start, source } => {
                let wanted = items.get(start).and_then(|i| i.track_id);
                let q = self.items(&items);
                let start_index = q.iter().position(|i| Some(i.track.id) == wanted).unwrap_or(0);
                V::SetQueue { items: q, start_index, source: source.as_ref().map(source_out), start_ms: 0, autoplay: true }
            }
            PlayerCommand::PlayNext(items) => V::PlayNext(self.items(&items)),
            PlayerCommand::AddToQueue(items) => V::AddToQueue(self.items(&items)),
            PlayerCommand::RemoveUpNext(i) => V::RemoveUpNext(i),
            PlayerCommand::MoveUpNext(from, to) => V::MoveUpNext { from, to },
            PlayerCommand::ClearUpNext => V::ClearUpNext,
            PlayerCommand::RemoveUpcoming(i) => V::RemoveUpcoming(i),
            PlayerCommand::MoveUpcoming(from, to) => V::MoveUpcoming { from, to },
            PlayerCommand::PlayUpNextAt(i) => V::PlayUpNextAt(i),
            PlayerCommand::JumpTo(p) => V::JumpTo(p.max(0) as usize),
            PlayerCommand::SetShuffle(s) => V::SetShuffle(s),
            PlayerCommand::CycleRepeat => V::CycleRepeat,
            PlayerCommand::SetCrossfade(s) => V::SetCrossfade(s),
            PlayerCommand::SetRgMode(m) => V::SetRgMode(match m.as_str() {
                "off" => va::RgMode::Off,
                "track" => va::RgMode::Track,
                "album" => va::RgMode::Album,
                _ => va::RgMode::Auto,
            }),
            PlayerCommand::SetPreamp(db) => V::SetPreamp(db),
            PlayerCommand::SetEqEnabled(e) => V::SetEq { enabled: Some(e), preset: None, gains: None },
            PlayerCommand::SetEqPreset(p) => V::SetEqPreset(preset_of(&p)),
            PlayerCommand::SetEqBand(index, gain_db) => V::SetEqBand { index, gain_db },
            PlayerCommand::SetOutputDevice(d) => V::SetOutputDevice(d),
            PlayerCommand::SetSleepTimer(t) => V::SetSleepTimer(match t {
                SleepTimer::Off => va::SleepRequest::Off,
                SleepTimer::Time { minutes, .. } => va::SleepRequest::Minutes(minutes as f64),
                SleepTimer::Track => va::SleepRequest::Track,
                SleepTimer::Album => va::SleepRequest::Album,
            }),
            PlayerCommand::SetStopAfterCurrent(on) => V::SetStopAfterCurrent(on),
        };
        self.player.command(cmd);
    }

    fn subscribe(&self) -> Receiver<PlayerEvent> {
        let (tx, rx) = unbounded();
        let src = self.player.subscribe();
        std::thread::Builder::new()
            .name("valence-player-events".into())
            .spawn(move || {
                for ev in src.iter() {
                    let out = match ev {
                        va::PlayerEvent::State(_)
                        | va::PlayerEvent::TrackChanged(_)
                        | va::PlayerEvent::Ended
                        | va::PlayerEvent::DevicesChanged => PlayerEvent::State,
                        va::PlayerEvent::Position { position_ms, duration_ms } => PlayerEvent::Position { position_ms, duration_ms },
                        va::PlayerEvent::Played(p) => PlayerEvent::Played {
                            track_id: p.item.id(),
                            started_at: p.started_at,
                            played_ms: p.played_ms,
                            completed: p.completed,
                            skipped: false,
                        },
                        va::PlayerEvent::Skipped(s) => PlayerEvent::Played {
                            track_id: s.item.id(),
                            started_at: s.started_at,
                            played_ms: s.played_ms,
                            completed: false,
                            skipped: true,
                        },
                        va::PlayerEvent::Error { message, .. } => PlayerEvent::Error(message),
                    };
                    if tx.send(out).is_err() {
                        break;
                    }
                }
            })
            .ok();
        rx
    }

    fn output_devices(&self) -> Vec<(String, String)> {
        self.player.output_devices().into_iter().map(|d| (d.device_id, d.label)).collect()
    }

    fn start_integrations(&self, hwnd: Option<isize>, settings: &dyn Fn(&str) -> Option<serde_json::Value>) {
        AudioPlayer::start_integrations(self, hwnd, settings)
    }
}
