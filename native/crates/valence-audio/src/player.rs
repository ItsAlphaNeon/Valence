//! The UI-facing [`Player`] (port of `src/renderer/audio/player.ts` plus the resume and autoplay
//! glue from `src/renderer/state/player.ts`): owns the queue, engine, DSP graph settings, the
//! sleep timer, stop-after-current, play logging and autoplay, on one control thread.
//!
//! The handle is cheap to clone; every command is a non-blocking message to that thread.

use std::path::PathBuf;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, TrySendError, bounded, unbounded};
use parking_lot::Mutex;

use crate::decode::{DecodeMsg, find_ffmpeg};
use crate::dsp::{DspCmd, FADER_MAX_POINTS, FaderCmd, eq_preset_gains, normalize_eq};
use crate::engine::{Engine, EngineConfig, EngineEvent, LoadOptions, NextOptions};
use crate::output::{OutputFault, OutputTarget, PositionClock, list_output_devices};
use crate::policy::{album_ends_between, clamp, crossfade_sec_for, normalize_sleep, rg_gain, sleep_fade_plan_default, volume_to_gain};
use crate::queue::{PlayQueue, Rng, default_rng};
use crate::store::{PlayerSettings, Store};
use crate::types::*;

/// Retry delay after autoplay found nothing or failed.
const AUTOPLAY_RETRY: Duration = Duration::from_secs(30);
/// After the queue ran out, autoplay results arriving within this long still start playback.
const AUTOPLAY_LATE: Duration = Duration::from_secs(15);
/// Library ids of recently played tracks kept for autoplay seeds and exclusions.
const RECENT_MAX: usize = 300;
const RESUME_SAVE_EVERY: Duration = Duration::from_secs(2);
const STATE_THROTTLE: Duration = Duration::from_millis(250);
const EVENT_QUEUE: usize = 4096;

/// What the player needs from the library: resolving ids to playable items (resume after a
/// restart, autoplay) and similar tracks. The app implements it over `valence_core`'s
/// `Library`; calls happen on a worker thread, never on the UI or audio thread.
pub trait LibraryBridge: Send + Sync + 'static {
    /// Queue items for these library track ids, in order, skipping ids that no longer exist
    /// (`library:playItems`).
    fn items(&self, ids: &[i64]) -> Vec<QueueItem>;
    /// Track ids similar to `seed`, excluding `exclude` (`Library::similar`).
    fn similar(&self, seed: &[i64], exclude: &[i64], n: usize) -> Vec<i64>;
}

/// How to start the player.
#[derive(Clone)]
pub struct PlayerConfig {
    /// JSON file for device-local settings (volume, EQ, ReplayGain, output device…) and the
    /// resume point. None keeps them in memory only.
    pub state_file: Option<PathBuf>,
    /// ffmpeg for formats symphonia can't decode (Opus, WMA, AAC).
    pub ffmpeg: Option<PathBuf>,
    /// Render silence (VALENCE_MUTE=1).
    pub mute: bool,
    /// Render into a null sink at `rate` × `speed` instead of a device (tests, headless).
    pub null_output: Option<(u32, f64)>,
    pub bridge: Option<Arc<dyn LibraryBridge>>,
    /// Reload the saved queue (paused, at its position) on start; needs `bridge`.
    pub restore: bool,
    /// Initial preferences (`PlaybackPrefs::from_settings`); update with `set_prefs`.
    pub prefs: PlaybackPrefs,
    /// Shuffle randomness (tests pass a seeded one).
    pub rng_seed: Option<u64>,
}

impl PlayerConfig {
    /// Defaults for the app: state in `<data_dir>/player.json`, ffmpeg found on its own,
    /// VALENCE_MUTE from the environment.
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self { state_file: Some(data_dir.into().join("player.json")), ..Self::default() }
    }
}

impl Default for PlayerConfig {
    fn default() -> Self {
        Self {
            state_file: None,
            ffmpeg: find_ffmpeg(),
            mute: std::env::var("VALENCE_MUTE").is_ok_and(|v| v == "1"),
            null_output: None,
            bridge: None,
            restore: true,
            prefs: PlaybackPrefs::default(),
            rng_seed: None,
        }
    }
}

/// Everything the player can be asked to do (the TS `PlayerCommand`). The [`Player`] methods
/// are shorthands for these.
#[derive(Debug, Clone)]
pub enum PlayerCommand {
    Play,
    Pause,
    Toggle,
    Stop,
    Next,
    Prev,
    Seek(u64),
    SeekBy(i64),
    SetVolume(f32),
    SetMuted(bool),
    /// Replace the queue with `items` and start at `start_index`.
    SetQueue {
        items: Vec<QueueItem>,
        start_index: usize,
        source: Option<QueueSource>,
        start_ms: u64,
        autoplay: bool,
    },
    PlayNext(Vec<QueueItem>),
    AddToQueue(Vec<QueueItem>),
    RemoveUpNext(usize),
    MoveUpNext {
        from: usize,
        to: usize,
    },
    ClearUpNext,
    /// Edit the rest of the album/playlist; indexes are into `QueueSnapshot::context.upcoming`.
    RemoveUpcoming(usize),
    MoveUpcoming {
        from: usize,
        to: usize,
    },
    PlayUpNextAt(usize),
    /// Jump within the context; `position` is in play order (`QueueSnapshot::context.position`).
    JumpTo(usize),
    SetShuffle(bool),
    SetRepeat(RepeatMode),
    CycleRepeat,
    SetCrossfade(f32),
    SetRgMode(RgMode),
    SetPreamp(f32),
    /// Partial EQ update (missing fields keep their value).
    SetEq {
        enabled: Option<bool>,
        preset: Option<EqPreset>,
        gains: Option<[f32; 10]>,
    },
    SetEqPreset(EqPreset),
    SetEqBand {
        index: usize,
        gain_db: f32,
    },
    SetOutputDevice(String),
    SetSleepTimer(SleepRequest),
    SetStopAfterCurrent(bool),
}

enum Msg {
    Cmd(PlayerCommand),
    Prefs(PlaybackPrefs),
    Decoder { epoch: u64, stream: u32, run: u32, msg: DecodeMsg },
    Fault { epoch: u64 },
    Autoplay { token: u64, items: Vec<QueueItem> },
    Restored { items: Vec<QueueItem>, resume: ResumePoint },
    Shutdown(Sender<()>),
}

/// What `position_ms()` reads without asking the control thread.
struct PosView {
    clock: Option<Arc<PositionClock>>,
    run: Option<(u32, u32)>,
    rate: u32,
    fallback_ms: f64,
    duration_ms: u64,
}

struct Shared {
    state: Mutex<Arc<PlayerState>>,
    subs: Mutex<Vec<Sender<PlayerEvent>>>,
    pos: Mutex<PosView>,
}

impl Shared {
    fn emit(&self, ev: PlayerEvent) {
        let mut subs = self.subs.lock();
        subs.retain(|s| !matches!(s.try_send(ev.clone()), Err(TrySendError::Disconnected(_))));
    }
}

struct Inner {
    tx: Sender<Msg>,
    shared: Arc<Shared>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        let (done_tx, done_rx) = bounded(1);
        if self.tx.send(Msg::Shutdown(done_tx)).is_ok() {
            let _ = done_rx.recv_timeout(Duration::from_secs(3));
        }
        if let Some(t) = self.thread.lock().take() {
            let _ = t.join();
        }
    }
}

/// Cloneable handle to the playback engine. All commands are non-blocking.
#[derive(Clone)]
pub struct Player {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Player {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Player")
    }
}

/// A handle that doesn't keep the player alive (integrations hold these, so dropping the last
/// [`Player`] still shuts playback down).
#[derive(Clone)]
pub struct WeakPlayer(std::sync::Weak<Inner>);

impl WeakPlayer {
    pub fn upgrade(&self) -> Option<Player> {
        self.0.upgrade().map(|inner| Player { inner })
    }

    /// Sends a command if the player still exists.
    pub fn command(&self, c: PlayerCommand) {
        if let Some(p) = self.upgrade() {
            p.command(c);
        }
    }
}

impl Player {
    pub fn downgrade(&self) -> WeakPlayer {
        WeakPlayer(Arc::downgrade(&self.inner))
    }

    /// Starts the control thread and opens the output. Never fails: without a usable device
    /// the player renders into a null sink and reports the problem in `PlayerState::error`.
    pub fn new(config: PlayerConfig) -> Player {
        let (tx, rx) = unbounded::<Msg>();
        let shared = Arc::new(Shared {
            state: Mutex::new(Arc::new(PlayerState::default())),
            subs: Mutex::new(Vec::new()),
            pos: Mutex::new(PosView { clock: None, run: None, rate: 0, fallback_ms: 0.0, duration_ms: 0 }),
        });
        let ctl_tx = tx.clone();
        let sh = shared.clone();
        let (ready_tx, ready_rx) = bounded::<()>(1);
        let thread = std::thread::Builder::new()
            .name("valence-player".into())
            .spawn(move || {
                let mut c = Control::new(config, ctl_tx, sh);
                c.flush();
                let _ = ready_tx.send(());
                c.run(rx);
            })
            .expect("spawn player thread");
        // The first state (settings loaded, output opened) is there when `new` returns.
        let _ = ready_rx.recv_timeout(Duration::from_secs(10));
        Player { inner: Arc::new(Inner { tx, shared, thread: Mutex::new(Some(thread)) }) }
    }

    fn send(&self, m: Msg) {
        let _ = self.inner.tx.send(m);
    }

    /// Sends any command.
    pub fn command(&self, c: PlayerCommand) {
        self.send(Msg::Cmd(c));
    }

    /// The latest state snapshot (cheap: an `Arc` clone).
    pub fn state(&self) -> Arc<PlayerState> {
        self.inner.shared.state.lock().clone()
    }

    /// A new event stream. Each subscriber gets every event; a subscriber that stops reading
    /// loses events once its queue is full rather than stalling the player.
    pub fn subscribe(&self) -> Receiver<PlayerEvent> {
        let (tx, rx) = bounded(EVENT_QUEUE);
        let _ = tx.try_send(PlayerEvent::State(self.state()));
        self.inner.shared.subs.lock().push(tx);
        rx
    }

    /// Sample-accurate position of the current item, cheap enough to call every frame.
    pub fn position_ms(&self) -> u64 {
        let v = self.inner.shared.pos.lock();
        if let (Some(clock), Some((s, r))) = (&v.clock, v.run) {
            let got = clock.load();
            if PositionClock::matches(s, r, got) && v.rate > 0 {
                let ms = got.2 as f64 * 1000.0 / v.rate as f64;
                return if v.duration_ms > 0 { (ms as u64).min(v.duration_ms) } else { ms as u64 };
            }
        }
        v.fallback_ms.max(0.0) as u64
    }

    /// Output devices, the system default first.
    pub fn output_devices(&self) -> Vec<OutputDevice> {
        list_output_devices()
    }

    /// Mirrors the shared `playback.*` settings into the player (applied live).
    pub fn set_prefs(&self, prefs: PlaybackPrefs) {
        self.send(Msg::Prefs(prefs));
    }

    /// Stops playback, saves the resume point and settings, and closes the output. Later
    /// commands are ignored.
    pub fn shutdown(&self) {
        let (done_tx, done_rx) = bounded(1);
        if self.inner.tx.send(Msg::Shutdown(done_tx)).is_ok() {
            let _ = done_rx.recv_timeout(Duration::from_secs(3));
        }
    }

    // ---- shorthands ---------------------------------------------------------------------------

    pub fn play(&self) {
        self.command(PlayerCommand::Play)
    }
    pub fn pause(&self) {
        self.command(PlayerCommand::Pause)
    }
    pub fn toggle(&self) {
        self.command(PlayerCommand::Toggle)
    }
    pub fn stop(&self) {
        self.command(PlayerCommand::Stop)
    }
    pub fn next(&self) {
        self.command(PlayerCommand::Next)
    }
    pub fn prev(&self) {
        self.command(PlayerCommand::Prev)
    }
    pub fn seek(&self, position_ms: u64) {
        self.command(PlayerCommand::Seek(position_ms))
    }
    pub fn seek_by(&self, delta_ms: i64) {
        self.command(PlayerCommand::SeekBy(delta_ms))
    }
    pub fn set_volume(&self, volume: f32) {
        self.command(PlayerCommand::SetVolume(volume))
    }
    pub fn set_muted(&self, muted: bool) {
        self.command(PlayerCommand::SetMuted(muted))
    }
    /// Replaces the queue and starts playing `items[start_index]`.
    pub fn play_queue(&self, items: Vec<QueueItem>, start_index: usize, source: Option<QueueSource>) {
        self.command(PlayerCommand::SetQueue { items, start_index, source, start_ms: 0, autoplay: true })
    }
    pub fn play_next(&self, items: Vec<QueueItem>) {
        self.command(PlayerCommand::PlayNext(items))
    }
    pub fn add_to_queue(&self, items: Vec<QueueItem>) {
        self.command(PlayerCommand::AddToQueue(items))
    }
    pub fn set_shuffle(&self, on: bool) {
        self.command(PlayerCommand::SetShuffle(on))
    }
    pub fn set_repeat(&self, mode: RepeatMode) {
        self.command(PlayerCommand::SetRepeat(mode))
    }
    pub fn cycle_repeat(&self) {
        self.command(PlayerCommand::CycleRepeat)
    }
    pub fn set_output_device(&self, device_id: impl Into<String>) {
        self.command(PlayerCommand::SetOutputDevice(device_id.into()))
    }
    pub fn set_sleep_timer(&self, req: SleepRequest) {
        self.command(PlayerCommand::SetSleepTimer(req))
    }
    pub fn set_stop_after_current(&self, on: bool) {
        self.command(PlayerCommand::SetStopAfterCurrent(on))
    }
}

// ---- control thread ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum ListenEnd {
    Completed,
    Skipped,
    Stopped,
}

struct Listen {
    item: Item,
    started_at: i64,
    played_ms: f64,
    last_pos: f64,
}

#[derive(Default)]
struct AutoplayState {
    busy: bool,
    token: u64,
    retry_at: Option<Instant>,
    /// Queue version last checked (None = check again).
    checked: Option<u64>,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

struct Control {
    cfg: PlayerConfig,
    tx: Sender<Msg>,
    shared: Arc<Shared>,
    store: Store,
    st: PlayerSettings,
    queue: PlayQueue,
    engine: Engine,
    engine_gen: u64,
    prefs: PlaybackPrefs,
    playing: bool,
    buffering: bool,
    pos: f64,
    dur: f64,
    error: Option<String>,
    listen: Option<Listen>,
    errors: u32,
    snap: (u64, Arc<QueueSnapshot>),
    urgent: bool,
    pos_dirty: bool,
    last_flush: Instant,
    sleep: SleepTimer,
    stop_after: bool,
    /// When the queue ran out (late autoplay results may still start playback).
    ended_at: Option<Instant>,
    ap: AutoplayState,
    /// The sleep fader may be below unity (a fade was scheduled since the last reset).
    fader_low: bool,
    recent: Vec<i64>,
    last_item: Option<i64>,
    resume_ctx: (u64, Vec<i64>, Option<QueueSource>),
    resume_dirty: bool,
    resume_saved_at: Instant,
    rebuild_at: Option<Instant>,
    last_device_probe: Instant,
    bridge_tx: Option<Sender<Box<dyn FnOnce() + Send>>>,
    closed: bool,
}

impl Control {
    fn new(cfg: PlayerConfig, tx: Sender<Msg>, shared: Arc<Shared>) -> Self {
        let store = Store::open(cfg.state_file.clone());
        let st = store.settings();
        let rng: Rng = match cfg.rng_seed {
            Some(s) => crate::queue::seeded_rng(s),
            None => default_rng(),
        };
        let mut queue = PlayQueue::new(rng);
        queue.set_shuffle(st.shuffle);
        queue.set_repeat(st.repeat);
        let engine_gen = 1;
        let (engine, error) = Self::open_engine(&cfg, &st.output_device_id, engine_gen, &tx);
        let bridge_tx = cfg.bridge.as_ref().map(|_| {
            let (btx, brx) = unbounded::<Box<dyn FnOnce() + Send>>();
            let _ = std::thread::Builder::new().name("valence-player-bridge".into()).spawn(move || {
                while let Ok(job) = brx.recv() {
                    job();
                }
            });
            btx
        });
        let prefs = cfg.prefs;
        let mut c = Control {
            cfg,
            tx,
            shared,
            store,
            st,
            queue,
            engine,
            engine_gen,
            prefs,
            playing: false,
            buffering: false,
            pos: 0.0,
            dur: 0.0,
            error,
            listen: None,
            errors: 0,
            snap: (u64::MAX, Arc::new(QueueSnapshot::default())),
            urgent: true,
            pos_dirty: false,
            last_flush: Instant::now(),
            sleep: SleepTimer::Off,
            stop_after: false,
            ended_at: None,
            ap: AutoplayState::default(),
            fader_low: false,
            recent: Vec::new(),
            last_item: None,
            resume_ctx: (u64::MAX, Vec::new(), None),
            resume_dirty: false,
            resume_saved_at: Instant::now(),
            rebuild_at: None,
            last_device_probe: Instant::now(),
            bridge_tx,
            closed: false,
        };
        c.apply_dsp_all();
        c.start_restore();
        c
    }

    fn open_engine(cfg: &PlayerConfig, device_id: &str, epoch: u64, tx: &Sender<Msg>) -> (Engine, Option<String>) {
        let target = match cfg.null_output {
            Some((rate, speed)) => OutputTarget::Null { rate, speed },
            None => OutputTarget::from_device_id(device_id),
        };
        let dtx = tx.clone();
        let notify: crate::engine::DecodeNotifier = Arc::new(move |epoch, stream, run, msg| {
            let _ = dtx.send(Msg::Decoder { epoch, stream, run, msg });
        });
        let ftx = tx.clone();
        let on_fault: Arc<dyn Fn(OutputFault) + Send + Sync> = Arc::new(move |_f| {
            let _ = ftx.send(Msg::Fault { epoch });
        });
        let ecfg = || EngineConfig { target: target.clone(), force_mute: cfg.mute, ffmpeg: cfg.ffmpeg.clone(), prefetch_sec: 30.0 };
        match Engine::open(ecfg(), epoch, notify.clone(), on_fault.clone()) {
            Ok(e) => {
                let w = e.warning.clone();
                (e, w)
            }
            Err(err) => {
                let e = Engine::open(
                    EngineConfig { target: OutputTarget::Null { rate: 48000, speed: 1.0 }, ..ecfg() },
                    epoch,
                    notify,
                    on_fault,
                )
                .expect("null output");
                (e, Some(format!("Output device: {err}")))
            }
        }
    }

    fn run(&mut self, rx: Receiver<Msg>) {
        loop {
            let wait = if self.engine.loaded() || self.playing { Duration::from_millis(12) } else { Duration::from_millis(100) };
            match rx.recv_timeout(wait) {
                Ok(Msg::Shutdown(done)) => {
                    self.shutdown();
                    let _ = done.send(());
                    return;
                }
                Ok(m) => self.handle(m),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    self.shutdown();
                    return;
                }
            }
            while let Ok(m) = rx.try_recv() {
                if let Msg::Shutdown(done) = m {
                    self.shutdown();
                    let _ = done.send(());
                    return;
                }
                self.handle(m);
            }
            self.tick();
        }
    }

    fn shutdown(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.end_listen(ListenEnd::Stopped);
        self.ap.token += 1;
        self.save_resume(true);
        self.store.save();
        self.engine.stop(0.0);
    }

    fn handle(&mut self, m: Msg) {
        if self.closed {
            return;
        }
        match m {
            Msg::Cmd(c) => self.command(c),
            Msg::Prefs(p) => self.set_prefs(p),
            Msg::Decoder { epoch, stream, run, msg } => {
                let evs = self.engine.on_decoder(epoch, stream, run, msg);
                self.engine_events(evs);
            }
            Msg::Fault { epoch } => {
                if epoch == self.engine_gen && self.rebuild_at.is_none() {
                    // Give Windows a moment to settle on the new default device.
                    self.rebuild_at = Some(Instant::now() + Duration::from_millis(300));
                }
            }
            Msg::Autoplay { token, items } => self.autoplay_done(token, items),
            Msg::Restored { items, resume } => self.restored(items, resume),
            Msg::Shutdown(_) => {}
        }
    }

    fn tick(&mut self) {
        let evs = self.engine.poll();
        self.engine_events(evs);
        if let SleepTimer::Time { ends_at, .. } = self.sleep
            && ends_at - now_ms() <= 20
        {
            self.fire_sleep();
        }
        // Rendering into the null sink because no device was usable: look for one now and then
        // (a headset plugged in later), but never interrupt playback to do it.
        if self.rebuild_at.is_none()
            && self.cfg.null_output.is_none()
            && self.engine.output_device_id() == Some("null")
            && !self.playing
            && self.last_device_probe.elapsed() >= Duration::from_secs(5)
        {
            self.last_device_probe = Instant::now();
            if crate::output::has_output_device() {
                self.rebuild_at = Some(Instant::now());
            }
        }
        if self.rebuild_at.is_some_and(|t| Instant::now() >= t) {
            self.rebuild_at = None;
            let id = self.st.output_device_id.clone();
            self.rebuild_engine(&id);
        }
        if self.urgent || (self.pos_dirty && self.last_flush.elapsed() >= STATE_THROTTLE) {
            self.flush();
        }
        self.publish_pos();
        if self.resume_dirty && self.resume_saved_at.elapsed() >= RESUME_SAVE_EVERY {
            self.save_resume(false);
        }
    }

    // ---- state --------------------------------------------------------------------------------

    fn schedule(&mut self) {
        self.urgent = true;
    }

    fn emit(&self, ev: PlayerEvent) {
        self.shared.emit(ev);
    }

    fn get_state(&mut self) -> PlayerState {
        if self.snap.0 != self.queue.version {
            self.snap = (self.queue.version, Arc::new(self.queue.snapshot(200)));
        }
        PlayerState {
            current: self.queue.current().cloned(),
            position_ms: self.pos.max(0.0).round() as u64,
            duration_ms: self.dur.max(0.0).round() as u64,
            playing: self.playing,
            buffering: self.buffering,
            volume: self.st.volume,
            muted: self.st.muted,
            shuffle: self.queue.shuffle(),
            repeat: self.queue.repeat(),
            queue: self.snap.1.clone(),
            crossfade_sec: self.st.crossfade_sec,
            rg_mode: self.st.rg_mode,
            preamp_db: self.st.preamp_db,
            eq: self.st.eq,
            output_device_id: self.st.output_device_id.clone(),
            sleep: self.sleep,
            stop_after_current: self.stop_after,
            error: self.error.clone(),
            prefs: self.prefs,
            sample_rate: self.engine.rate,
        }
    }

    fn flush(&mut self) {
        self.urgent = false;
        self.pos_dirty = false;
        self.last_flush = Instant::now();
        self.maybe_autoplay();
        let s = Arc::new(self.get_state());
        let cur = s.current.as_ref().map(|i| i.id());
        if cur != self.last_item {
            self.last_item = cur;
            if let Some(id) = cur.filter(|id| *id > 0)
                && self.recent.last() != Some(&id)
            {
                self.recent.push(id);
                if self.recent.len() > RECENT_MAX {
                    let d = self.recent.len() - RECENT_MAX;
                    self.recent.drain(..d);
                }
            }
        }
        self.track_resume_context();
        *self.shared.state.lock() = s.clone();
        self.emit(PlayerEvent::State(s));
    }

    fn publish_pos(&self) {
        let mut v = self.shared.pos.lock();
        v.clock = Some(self.engine.clock());
        v.run = self.engine.current_run();
        v.rate = self.engine.rate;
        v.fallback_ms = self.pos;
        v.duration_ms = self.dur.max(0.0) as u64;
    }

    // ---- resume (valence.player.resume) -------------------------------------------------------

    fn track_resume_context(&mut self) {
        if self.resume_ctx.0 != self.queue.context_version {
            let ids: Vec<i64> = self.queue.context_items().iter().map(|i| i.id()).filter(|id| *id > 0).collect();
            if !ids.is_empty() {
                self.resume_ctx = (self.queue.context_version, ids, self.queue.source.clone());
            } else {
                self.resume_ctx.0 = self.queue.context_version;
            }
        }
        self.resume_dirty = true;
    }

    fn save_resume(&mut self, force: bool) {
        self.resume_saved_at = Instant::now();
        self.resume_dirty = false;
        let Some(cur) = self.queue.current().map(|i| i.id()) else { return };
        if self.resume_ctx.1.is_empty() {
            return;
        }
        let r = ResumePoint {
            ids: self.resume_ctx.1.clone(),
            source: self.resume_ctx.2.clone(),
            current: cur,
            position_ms: self.engine.precise_position_ms().max(0.0) as u64,
        };
        if force || self.store.resume().as_ref() != Some(&r) {
            self.store.set_resume(&r);
            self.store.save();
        }
    }

    fn start_restore(&mut self) {
        if !self.cfg.restore {
            return;
        }
        let (Some(bridge), Some(btx)) = (self.cfg.bridge.clone(), self.bridge_tx.clone()) else { return };
        let Some(resume) = self.store.resume() else { return };
        let tx = self.tx.clone();
        let _ = btx.send(Box::new(move || {
            let items = bridge.items(&resume.ids);
            let _ = tx.send(Msg::Restored { items, resume });
        }));
    }

    fn restored(&mut self, items: Vec<QueueItem>, r: ResumePoint) {
        // Something started playing while the library answered: leave it alone.
        if items.is_empty() || self.queue.current().is_some() {
            return;
        }
        let idx = items.iter().position(|i| i.id() == r.current).unwrap_or(0);
        let items = items.into_iter().map(Arc::new).collect();
        self.set_queue(items, idx, r.source, r.position_ms as f64, false);
    }

    // ---- preferences ----------------------------------------------------------------------------

    fn pause_ramp_ms(&self) -> f64 {
        (self.prefs.fade_ms as f64).max(30.0)
    }

    fn set_prefs(&mut self, p: PlaybackPrefs) {
        let prev = self.prefs;
        let mut m = serde_json::Map::new();
        if let Ok(serde_json::Value::Object(o)) = serde_json::to_value(p) {
            m = o;
        }
        let next = crate::policy::normalize_prefs(&m, &prev);
        self.prefs = next;
        self.engine.dsp(DspCmd::Mono(next.mono));
        self.engine.dsp(DspCmd::Balance(next.balance as f32));
        if next.fade_ms != prev.fade_ms {
            let r = self.pause_ramp_ms();
            self.engine.set_pause_ramp(r);
        }
        if next.sleep_fade != prev.sleep_fade {
            self.sync_fader();
        }
        if next.autoplay != prev.autoplay {
            if !next.autoplay && self.queue.continuation().is_some() {
                self.queue.set_continuation(None, None);
                if self.queue.current().is_some() {
                    self.update_next();
                }
            }
            self.ap.checked = None;
        }
        self.schedule();
    }

    fn master_gain(&self) -> f32 {
        if self.st.muted { 0.0 } else { volume_to_gain(self.st.volume as f64) as f32 }
    }

    /// Pushes every DSP setting (a fresh engine starts from defaults).
    fn apply_dsp_all(&mut self) {
        self.engine.dsp(DspCmd::Preamp(self.st.preamp_db));
        self.engine.dsp(DspCmd::Eq(self.st.eq));
        self.engine.dsp(DspCmd::Master(self.master_gain()));
        self.engine.dsp(DspCmd::Mono(self.prefs.mono));
        self.engine.dsp(DspCmd::Balance(self.prefs.balance as f32));
        let r = self.pause_ramp_ms();
        self.engine.set_pause_ramp(r);
        self.fader_low = false;
        self.sync_fader();
    }

    fn save_settings(&mut self) {
        let s = self.st.clone();
        self.store.set("volume", &s.volume);
        self.store.set("muted", &s.muted);
        self.store.set("eq", &s.eq);
        self.store.set("rgMode", &s.rg_mode);
        self.store.set("preampDb", &s.preamp_db);
        self.store.set("crossfadeSec", &s.crossfade_sec);
        self.store.set("shuffle", &s.shuffle);
        self.store.set("repeat", &s.repeat);
        self.store.set("outputDeviceId", &s.output_device_id);
        self.store.save();
    }

    // ---- engine glue ----------------------------------------------------------------------------

    fn engine_events(&mut self, evs: Vec<EngineEvent>) {
        for e in evs {
            match e {
                EngineEvent::Position { item_id, position_ms } => {
                    if Some(item_id) != self.queue.current().map(|i| i.id()) {
                        continue;
                    }
                    self.track_played(position_ms);
                    self.pos = position_ms;
                    if position_ms > 500.0 {
                        self.errors = 0;
                    }
                    self.emit(PlayerEvent::Position { position_ms: position_ms.max(0.0) as u64, duration_ms: self.dur.max(0.0) as u64 });
                    self.pos_dirty = true;
                }
                EngineEvent::Transition { item, .. } => self.on_transition(Some(item)),
                EngineEvent::Ended { .. } => self.on_ended(),
                EngineEvent::Buffering(b) => {
                    self.buffering = b;
                    self.schedule();
                }
                EngineEvent::Duration { item_id, duration_ms } => {
                    if Some(item_id) == self.queue.current().map(|i| i.id()) {
                        self.dur = duration_ms;
                        self.schedule();
                    }
                }
                EngineEvent::Error { item, message } => {
                    self.errors += 1;
                    self.error = Some(match &item {
                        Some(i) => format!("{}: {message}", i.track.title),
                        None => message.clone(),
                    });
                    self.emit(PlayerEvent::Error { item, message });
                    self.schedule();
                }
            }
        }
    }

    fn rg(&self, item: Option<&Item>) -> f64 {
        let Some(item) = item else { return 1.0 };
        let q = &self.queue;
        let album_ctx = q.source.as_ref().is_some_and(|s| s.kind == SourceKind::Album)
            || (item.album_key().is_some()
                && !q.shuffle()
                && (q.peek_next().and_then(|n| n.album_key()) == item.album_key()
                    || q.last_history().and_then(|h| h.album_key()) == item.album_key()));
        rg_gain(Some(item), self.st.rg_mode, album_ctx)
    }

    fn update_next(&mut self) {
        let cur = self.queue.current().cloned();
        // a pending stop (sleep timer, stop after current) lets the track end instead of joining
        let n = if cur.is_some() && self.boundary_stop().is_none() { self.queue.peek_next() } else { None };
        let gain = self.rg(n.as_ref());
        let xf = crossfade_sec_for(cur.as_deref(), n.as_deref(), self.st.crossfade_sec as f64);
        self.engine.set_next(n.as_ref(), NextOptions { gain, crossfade_sec: xf });
    }

    /// `fade_out`: a manual track change; whatever plays fades out first (prefs.fade_ms).
    fn start_current(&mut self, start_ms: f64, autoplay: bool, fade_out: bool) {
        self.ended_at = None;
        let Some(item) = self.queue.current().cloned() else {
            self.engine.stop(if fade_out { self.prefs.fade_ms as f64 } else { 0.0 });
            self.playing = false;
            self.pos = 0.0;
            self.dur = 0.0;
            self.emit(PlayerEvent::TrackChanged(None));
            self.schedule();
            return;
        };
        self.error = None;
        if autoplay && !self.playing {
            self.sync_fader_silent();
        }
        let gain = self.rg(Some(&item));
        self.engine
            .load(&item, LoadOptions { start_ms, autoplay, gain, fade_out_ms: if fade_out { self.prefs.fade_ms as f64 } else { 0.0 } });
        self.playing = autoplay;
        self.pos = start_ms;
        self.dur = item.duration_ms() as f64;
        self.buffering = true;
        self.begin_listen(&item, start_ms);
        self.update_next();
        self.emit(PlayerEvent::TrackChanged(Some(item)));
        self.schedule();
    }

    fn on_transition(&mut self, item: Option<Item>) {
        self.end_listen(ListenEnd::Completed);
        let stop = self.boundary_stop();
        let n = self.queue.next(true);
        if let Some(album) = stop {
            self.boundary_fired(album);
        }
        let item = match (n, item) {
            (Some(n), Some(item)) if n.id() == item.id() => item,
            // The engine joined something the queue no longer agrees with (it was edited
            // meanwhile): follow the queue.
            (n, _) => {
                if n.is_some() {
                    let autoplay = stop.is_none() && self.playing;
                    self.start_current(0.0, autoplay, false);
                } else {
                    self.stop_at_end(stop.is_none(), false);
                }
                return;
            }
        };
        self.pos = 0.0;
        self.dur = item.duration_ms() as f64;
        self.error = None;
        self.begin_listen(&item, 0.0);
        self.update_next();
        self.emit(PlayerEvent::TrackChanged(Some(item)));
        self.schedule();
        if stop.is_some() {
            // the engine joined the next item before it heard about the stop: pause at its start
            self.pause();
            self.seek(0.0);
        }
    }

    fn on_ended(&mut self) {
        self.end_listen(ListenEnd::Completed);
        let limit = (self.queue.context_items().len() + self.queue.up_next().len()).clamp(1, 5) as u32;
        if self.errors > limit {
            return self.stop_at_end(false, false);
        }
        let stop = self.boundary_stop();
        let n = self.queue.next(true);
        if let Some(album) = stop {
            self.boundary_fired(album);
        }
        if n.is_some() {
            let autoplay = stop.is_none() && self.playing;
            self.start_current(0.0, autoplay, false);
        } else {
            self.stop_at_end(stop.is_none(), false);
        }
    }

    /// `autoplay`: autoplay results arriving shortly after may still start playback.
    fn stop_at_end(&mut self, autoplay: bool, fade_out: bool) {
        self.engine.stop(if fade_out { self.prefs.fade_ms as f64 } else { 0.0 });
        self.playing = false;
        self.buffering = false;
        self.pos = 0.0;
        self.ended_at = autoplay.then(Instant::now);
        self.emit(PlayerEvent::Ended);
        self.schedule();
    }

    // ---- stops at a track boundary (sleep timer 'track' / 'album', stop after current) --------

    /// Whether playback pauses before whatever follows the current item; `Some(true)`: an album
    /// sleep timer ends here.
    fn boundary_stop(&self) -> Option<bool> {
        let cur = self.queue.current()?;
        let album =
            self.sleep == SleepTimer::Album && album_ends_between(Some(cur), self.queue.peek_next().as_deref(), self.queue.peek_from());
        (self.stop_after || self.sleep == SleepTimer::Track || album).then_some(album)
    }

    fn boundary_fired(&mut self, album: bool) {
        self.stop_after = false;
        if self.sleep == SleepTimer::Track || (self.sleep == SleepTimer::Album && album) {
            self.sleep = SleepTimer::Off;
        }
        self.schedule();
    }

    fn set_stop_after_current(&mut self, on: bool) {
        self.stop_after = on;
        if self.queue.current().is_some() {
            self.update_next();
        }
        self.schedule();
    }

    // ---- sleep timer ----------------------------------------------------------------------------

    fn set_sleep_timer(&mut self, req: SleepRequest) {
        self.sleep = normalize_sleep(req, now_ms());
        self.sync_fader();
        if self.queue.current().is_some() {
            self.update_next();
        }
        self.schedule();
    }

    fn fire_sleep(&mut self) {
        self.sleep = SleepTimer::Off;
        if self.playing {
            self.pause();
        }
        // the fader stays down while the pause fades out; play() restores it once silent
        if self.queue.current().is_some() {
            self.update_next();
        }
        self.schedule();
    }

    /// Schedules the sleep fader from the wall-clock time left. Without a fading timer it
    /// returns to unity: ramped while audible, at once while silent.
    fn sync_fader(&mut self) {
        if let (SleepTimer::Time { ends_at, .. }, true) = (self.sleep, self.prefs.sleep_fade) {
            let rate = self.engine.rate as f64;
            let plan = sleep_fade_plan_default((ends_at - now_ms()) as f64);
            let mut points = [(0u64, 0f32); FADER_MAX_POINTS];
            let len = plan.len().min(FADER_MAX_POINTS);
            for (p, f) in points.iter_mut().zip(&plan) {
                *p = (((f.at / 1000.0) * rate).round() as u64, f.gain as f32);
            }
            self.engine.dsp(DspCmd::Fader(FaderCmd::Plan { points, len }));
            self.fader_low = true;
            return;
        }
        if self.playing && self.engine.loaded() {
            if !self.fader_low {
                return;
            }
            let rate = self.engine.rate as u64;
            self.engine.dsp(DspCmd::Fader(FaderCmd::ramp(1.0, rate)));
        } else {
            self.engine.dsp(DspCmd::Fader(FaderCmd::Set(1.0)));
        }
        self.fader_low = false;
    }

    /// `sync_fader` before audio starts: a fader left down by a fired timer jumps back.
    fn sync_fader_silent(&mut self) {
        let was = self.playing;
        self.playing = false;
        self.sync_fader();
        self.playing = was;
    }

    // ---- autoplay -------------------------------------------------------------------------------

    /// Asks for similar tracks once ≤ 1 item is left to play (checked when the queue changes).
    fn maybe_autoplay(&mut self) {
        let (Some(bridge), Some(btx)) = (self.cfg.bridge.clone(), self.bridge_tx.clone()) else { return };
        let version = self.queue.version;
        if !self.prefs.autoplay
            || self.ap.busy
            || self.queue.current().is_none()
            || self.queue.repeat() != RepeatMode::Off
            || self.ap.checked == Some(version)
        {
            return;
        }
        self.ap.checked = Some(version);
        if self.queue.remaining() > 1 || self.ap.retry_at.is_some_and(|t| Instant::now() < t) {
            return;
        }
        let token = self.ap.token;
        self.ap.busy = true;
        let q = &self.queue;
        let hist = q.history();
        let cur = q.current().cloned().unwrap();
        let mut seed_items: Vec<i64> = hist[hist.len().saturating_sub(4)..].iter().map(|i| i.id()).collect();
        seed_items.push(cur.id());
        let mut exclude: Vec<i64> = hist.iter().map(|i| i.id()).collect();
        exclude.push(cur.id());
        exclude.extend(q.up_next().iter().map(|i| i.id()));
        exclude.extend(q.upcoming(usize::MAX).iter().map(|i| i.id()));
        if let Some((c, _)) = q.continuation() {
            exclude.extend(c.iter().map(|i| i.id()));
        }
        // `similarItems` from the TS renderer: seed from the last few distinct plays, exclude
        // everything played or queued (capped at 1000).
        let mut all = self.recent.clone();
        all.extend(seed_items);
        let seed = last_distinct(&all, 5);
        let mut ex: Vec<i64> = Vec::new();
        for id in exclude.into_iter().chain(self.recent.iter().copied()) {
            if id > 0 && !ex.contains(&id) {
                ex.push(id);
            }
        }
        let ex = ex[ex.len().saturating_sub(1000)..].to_vec();
        let tx = self.tx.clone();
        if seed.is_empty() {
            self.ap.busy = false;
            self.ap.retry_at = Some(Instant::now() + AUTOPLAY_RETRY);
            return;
        }
        let _ = btx.send(Box::new(move || {
            let ids = bridge.similar(&seed, &ex, 20);
            let items = if ids.is_empty() { Vec::new() } else { bridge.items(&ids) };
            let _ = tx.send(Msg::Autoplay { token, items });
        }));
    }

    fn autoplay_done(&mut self, token: u64, items: Vec<QueueItem>) {
        if token != self.ap.token {
            return;
        }
        self.ap.busy = false;
        self.ap.checked = None;
        if items.is_empty() {
            self.ap.retry_at = Some(Instant::now() + AUTOPLAY_RETRY);
        } else {
            self.continue_with(items.into_iter().map(Arc::new).collect());
        }
        self.schedule();
    }

    fn continue_with(&mut self, items: Vec<Item>) {
        let Some(cur) = self.queue.current().cloned() else { return };
        if !self.prefs.autoplay || self.queue.repeat() != RepeatMode::Off {
            return;
        }
        let fresh: Vec<Item> = items.into_iter().filter(|i| i.id() != cur.id()).collect();
        if fresh.is_empty() {
            return;
        }
        if self.queue.source.as_ref().is_some_and(|s| s.kind == SourceKind::Autoplay) {
            self.queue.append_context(fresh);
        } else {
            self.queue.set_continuation(Some(fresh), Some(QueueSource::autoplay()));
        }
        if self.ended_at.is_some_and(|t| t.elapsed() < AUTOPLAY_LATE) && !self.playing && self.queue.next(true).is_some() {
            // the queue already ran out while we were asking: carry on now
            self.start_current(0.0, true, false);
            return;
        }
        self.update_next();
        self.schedule();
    }

    // ---- play logging ---------------------------------------------------------------------------

    fn begin_listen(&mut self, item: &Item, start_ms: f64) {
        self.listen = Some(Listen { item: item.clone(), started_at: now_ms(), played_ms: 0.0, last_pos: start_ms });
    }

    fn track_played(&mut self, pos: f64) {
        let playing = self.playing;
        if let Some(l) = self.listen.as_mut() {
            let d = pos - l.last_pos;
            if playing && d > 0.0 && d < 1500.0 {
                l.played_ms += d;
            }
            l.last_pos = pos;
        }
    }

    fn end_listen(&mut self, reason: ListenEnd) {
        let Some(l) = self.listen.take() else { return };
        let dur = if l.item.duration_ms() > 0 { l.item.duration_ms() as f64 } else { self.dur };
        let threshold = if dur > 0.0 { (dur * 0.5).min(240_000.0) } else { 240_000.0 };
        let played_ms = crate::policy::js_round(l.played_ms).max(0.0);
        if played_ms >= threshold {
            self.emit(PlayerEvent::Played(PlayLogged {
                item: l.item,
                played_ms: played_ms as u64,
                completed: reason == ListenEnd::Completed,
                started_at: l.started_at,
            }));
        } else if reason == ListenEnd::Skipped && played_ms < 30_000.0 {
            self.emit(PlayerEvent::Skipped(SkipLogged { item: l.item, played_ms: played_ms as u64, started_at: l.started_at }));
        }
    }

    // ---- commands -------------------------------------------------------------------------------

    fn command(&mut self, c: PlayerCommand) {
        use PlayerCommand as C;
        match c {
            C::Play => self.play(),
            C::Pause => self.pause(),
            C::Toggle => {
                if self.playing {
                    self.pause()
                } else {
                    self.play()
                }
            }
            C::Stop => {
                self.end_listen(ListenEnd::Stopped);
                self.engine.stop(self.prefs.fade_ms as f64);
                self.playing = false;
                self.pos = 0.0;
                self.ended_at = None;
                self.schedule();
            }
            C::Next => self.next(),
            C::Prev => self.prev(),
            C::Seek(ms) => self.seek(ms as f64),
            C::SeekBy(d) => self.seek(self.pos + d as f64),
            C::SetVolume(v) => {
                self.st.volume = if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
                self.save_settings();
                let g = self.master_gain();
                self.engine.dsp(DspCmd::Master(g));
                self.schedule();
            }
            C::SetMuted(m) => {
                self.st.muted = m;
                self.save_settings();
                let g = self.master_gain();
                self.engine.dsp(DspCmd::Master(g));
                self.schedule();
            }
            C::SetQueue { items, start_index, source, start_ms, autoplay } => {
                self.set_queue(items.into_iter().map(Arc::new).collect(), start_index, source, start_ms as f64, autoplay)
            }
            C::PlayNext(items) | C::AddToQueue(items) if items.is_empty() => {}
            C::PlayNext(items) => {
                let had = self.queue.current().is_some();
                self.queue.play_next(items.into_iter().map(Arc::new).collect());
                self.after_insert(had);
            }
            C::AddToQueue(items) => {
                let had = self.queue.current().is_some();
                self.queue.add_to_queue(items.into_iter().map(Arc::new).collect());
                self.after_insert(had);
            }
            C::RemoveUpNext(i) => {
                self.queue.remove_up_next(i);
                self.update_next();
                self.schedule();
            }
            C::MoveUpNext { from, to } => {
                self.queue.move_up_next(from, to);
                self.update_next();
                self.schedule();
            }
            C::ClearUpNext => {
                self.queue.clear_up_next();
                self.update_next();
                self.schedule();
            }
            C::RemoveUpcoming(i) => {
                self.queue.remove_upcoming(i);
                self.update_next();
                self.schedule();
            }
            C::MoveUpcoming { from, to } => {
                self.queue.move_upcoming(from, to);
                self.update_next();
                self.schedule();
            }
            C::PlayUpNextAt(i) => {
                if i >= self.queue.up_next().len() {
                    return;
                }
                self.end_listen(ListenEnd::Skipped);
                self.queue.play_up_next_at(i);
                self.start_current(0.0, true, true);
            }
            C::JumpTo(p) => {
                if p >= self.queue.context_items().len() {
                    return;
                }
                self.end_listen(ListenEnd::Skipped);
                self.queue.jump_to(p);
                self.start_current(0.0, true, true);
            }
            C::SetShuffle(on) => {
                self.queue.set_shuffle(on);
                self.st.shuffle = self.queue.shuffle();
                self.save_settings();
                self.update_next();
                self.schedule();
            }
            C::SetRepeat(mode) => self.set_repeat(mode),
            C::CycleRepeat => {
                let m = self.queue.repeat().cycled();
                self.set_repeat(m);
            }
            C::SetCrossfade(sec) => {
                self.st.crossfade_sec = if sec.is_finite() { sec.clamp(0.0, 12.0) } else { 0.0 };
                self.save_settings();
                self.update_next();
                self.schedule();
            }
            C::SetRgMode(mode) => {
                self.st.rg_mode = mode;
                self.save_settings();
                self.refresh_gains();
            }
            C::SetPreamp(db) => {
                self.st.preamp_db = if db.is_finite() { db.clamp(-12.0, 12.0) } else { 0.0 };
                self.save_settings();
                self.engine.dsp(DspCmd::Preamp(self.st.preamp_db));
                self.schedule();
            }
            C::SetEq { enabled, preset, gains } => {
                let eq = normalize_eq(enabled, preset, gains.as_ref().map(|g| &g[..]), &self.st.eq);
                self.apply_eq(eq);
            }
            C::SetEqPreset(p) => {
                let gains = if p == EqPreset::Custom { Some(self.st.eq.gains) } else { eq_preset_gains(p) };
                if let Some(gains) = gains {
                    self.apply_eq(EqState { enabled: true, preset: p, gains });
                }
            }
            C::SetEqBand { index, gain_db } => {
                if index > 9 {
                    return;
                }
                let mut gains = self.st.eq.gains;
                gains[index] = if gain_db.is_finite() { gain_db.clamp(-12.0, 12.0) } else { 0.0 };
                self.apply_eq(EqState { preset: EqPreset::Custom, gains, ..self.st.eq });
            }
            C::SetOutputDevice(id) => {
                let id = if id.is_empty() { "default".to_string() } else { id };
                let old = self.st.output_device_id.clone();
                self.rebuild_engine(&id);
                if self.cfg.null_output.is_some() || self.engine.output_device_id() == Some(id.as_str()) {
                    self.st.output_device_id = id;
                    self.error = None;
                    self.save_settings();
                } else {
                    // Like a failed setSinkId in the TS: keep playing where we were and say why.
                    let err = self.error.clone().unwrap_or_else(|| "Output device: Unavailable device".into());
                    if old != id {
                        self.rebuild_engine(&old);
                    }
                    self.error = Some(err);
                }
                self.schedule();
            }
            C::SetSleepTimer(req) => self.set_sleep_timer(req),
            C::SetStopAfterCurrent(on) => self.set_stop_after_current(on),
        }
    }

    fn after_insert(&mut self, had: bool) {
        if !had {
            self.start_current(0.0, true, false);
        } else {
            self.update_next();
        }
        self.schedule();
    }

    fn set_repeat(&mut self, mode: RepeatMode) {
        self.queue.set_repeat(mode);
        self.st.repeat = mode;
        self.save_settings();
        self.update_next();
        self.schedule();
    }

    fn play(&mut self) {
        if self.queue.current().is_none() {
            return;
        }
        self.ended_at = None;
        if !self.engine.loaded() {
            let start = if self.dur > 0.0 && self.pos >= self.dur - 500.0 { 0.0 } else { self.pos };
            self.start_current(start, true, false);
            return;
        }
        // still silent here, so a fader left down by a fired sleep timer can jump back
        if !self.playing {
            self.sync_fader_silent();
        }
        self.playing = true;
        self.engine.play();
        self.schedule();
    }

    fn pause(&mut self) {
        self.playing = false;
        self.engine.pause();
        self.schedule();
    }

    fn next(&mut self) {
        let n = self.queue.next(false);
        self.end_listen(ListenEnd::Skipped);
        if n.is_none() {
            return self.stop_at_end(true, true);
        }
        let autoplay = self.playing || !self.engine.loaded();
        self.start_current(0.0, autoplay, true);
    }

    fn prev(&mut self) {
        let r = self.queue.prev(self.pos.max(0.0) as u64, self.prefs.prev_restart_ms as u64);
        if r.item.is_none() {
            return;
        }
        if r.restart {
            if self.engine.loaded() {
                self.seek(0.0);
            } else {
                let playing = self.playing;
                self.start_current(0.0, playing, false);
            }
            return;
        }
        self.end_listen(ListenEnd::Skipped);
        let autoplay = self.playing || !self.engine.loaded();
        self.start_current(0.0, autoplay, true);
    }

    fn seek(&mut self, ms: f64) {
        if self.queue.current().is_none() || !ms.is_finite() {
            return;
        }
        let hi = if self.dur > 0.0 { (self.dur - 50.0).max(0.0) } else { ms.max(0.0) };
        let t = clamp(ms, 0.0, hi);
        if !self.engine.loaded() {
            self.start_current(t, false, false);
            return;
        }
        self.engine.seek(t);
        self.pos = t;
        if let Some(l) = self.listen.as_mut() {
            l.last_pos = t;
        }
        self.schedule();
    }

    fn set_queue(&mut self, items: Vec<Item>, start_index: usize, source: Option<QueueSource>, start_ms: f64, autoplay: bool) {
        self.end_listen(if self.playing { ListenEnd::Skipped } else { ListenEnd::Stopped });
        self.queue.set_context(items, start_index, source);
        self.ap = AutoplayState { token: self.ap.token + 1, ..Default::default() };
        self.start_current(start_ms, autoplay, true);
    }

    fn refresh_gains(&mut self) {
        if let Some(cur) = self.queue.current().cloned() {
            let g = self.rg(Some(&cur));
            self.engine.set_gain(cur.id(), g);
        }
        self.update_next();
        self.schedule();
    }

    fn apply_eq(&mut self, eq: EqState) {
        self.st.eq = eq;
        self.save_settings();
        self.engine.dsp(DspCmd::Eq(eq));
        self.schedule();
    }

    /// Reopens the output (device switch, device lost, default device changed) and picks up
    /// where playback was, like the TS `setEngine`.
    fn rebuild_engine(&mut self, device_id: &str) {
        let cur = self.queue.current().cloned();
        let loaded = self.engine.loaded();
        let pos = if loaded { self.engine.precise_position_ms() } else { self.pos };
        let was_playing = self.playing;
        self.engine_gen += 1;
        // Close the old device first: some drivers refuse a second stream.
        let placeholder = Engine::manual(48000, true, None, Arc::new(|_, _, _, _| {})).0;
        drop(std::mem::replace(&mut self.engine, placeholder));
        let (engine, error) = Self::open_engine(&self.cfg, device_id, self.engine_gen, &self.tx);
        self.engine = engine;
        self.error = error;
        self.apply_dsp_all();
        if let (true, Some(cur)) = (loaded, cur) {
            let gain = self.rg(Some(&cur));
            self.engine.load(&cur, LoadOptions { start_ms: pos, autoplay: was_playing, gain, fade_out_ms: 0.0 });
            self.pos = pos;
            if let Some(l) = self.listen.as_mut() {
                l.last_pos = pos;
            }
            self.update_next();
        }
        self.emit(PlayerEvent::DevicesChanged);
        self.schedule();
    }
}

/// The newest `n` distinct values, oldest first.
fn last_distinct(xs: &[i64], n: usize) -> Vec<i64> {
    let mut out: Vec<i64> = Vec::new();
    for &x in xs.iter().rev() {
        if out.len() >= n {
            break;
        }
        if x > 0 && !out.contains(&x) {
            out.push(x);
        }
    }
    out.reverse();
    out
}
