//! Engine (port of `src/renderer/audio/worklet-engine.ts`): owns the output, maps queue items to
//! decoder streams, prefetches the next item when < 30 s remain (or at decoder EOF), and turns
//! core events into item-level events for the player. Lives on the player's control thread.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use rtrb::RingBuffer;

use crate::core::{CoreCmd, CoreEvent, Feed, StreamShared};
use crate::decode::{DecodeMsg, DecodeSpec, DecoderHandle, NextSlot as NextPath, spawn_decoder};
use crate::dsp::DspCmd;
use crate::output::{OutputFault, OutputHandle, OutputTarget, PositionClock, RenderCmd, Renderer, RendererLink, open_output};
use crate::types::Item;

/// Seconds of decoded audio a voice's ring holds (the TS kept ~4 s in the worklet plus up to
/// 8 s in flight).
pub const RING_SEC: f64 = 6.0;

/// Decoder thread -> control thread: which engine, stream and seek run the message is for.
pub type DecodeNotifier = Arc<dyn Fn(u64, u32, u32, DecodeMsg) + Send + Sync>;

#[derive(Debug, Clone)]
pub enum EngineEvent {
    Position {
        item_id: i64,
        position_ms: f64,
    },
    /// Playback moved to the prefetched next item (gapless or crossfade start).
    Transition {
        item: Item,
        crossfade: bool,
    },
    /// Current item finished and nothing was queued in the engine.
    Ended {
        item: Option<Item>,
    },
    Buffering(bool),
    Error {
        item: Option<Item>,
        message: String,
    },
    Duration {
        item_id: i64,
        duration_ms: f64,
    },
}

#[derive(Debug, Clone, Copy, Default)]
pub struct LoadOptions {
    pub start_ms: f64,
    pub autoplay: bool,
    /// Linear ReplayGain factor.
    pub gain: f64,
    /// Ramp whatever is playing out over this long first (manual track changes); 0 = ~10 ms.
    pub fade_out_ms: f64,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct NextOptions {
    pub gain: f64,
    pub crossfade_sec: f64,
}

struct StreamRec {
    item: Item,
    duration_ms: Option<f64>,
    decoder: Option<DecoderHandle>,
    /// Seek run (bumped per seek; decoder messages from older runs are stale).
    run: u32,
    /// Device frame the current run started at.
    run_start: u64,
    /// What follows this stream gaplessly, for the decoder's resampler flush.
    next_path: NextPath,
}

struct Upcoming {
    item: Item,
    gain: f64,
    crossfade_sec: f64,
    stream: Option<u32>,
}

/// Where the engine renders.
pub enum Sink {
    /// A device (or null sink) on its own thread.
    Output(OutputHandle),
    /// The caller pumps the [`Renderer`] (tests).
    Manual,
}

pub struct EngineConfig {
    pub target: OutputTarget,
    pub force_mute: bool,
    pub ffmpeg: Option<PathBuf>,
    pub prefetch_sec: f64,
}

pub struct Engine {
    /// Distinguishes engine instances (an output rebuild makes a new one).
    pub epoch: u64,
    pub rate: u32,
    link: RendererLink,
    sink: Sink,
    pub warning: Option<String>,
    ffmpeg: Option<PathBuf>,
    notify: DecodeNotifier,
    prefetch_sec: f64,
    ids: u32,
    streams: HashMap<u32, StreamRec>,
    cur: Option<u32>,
    nxt: Option<Upcoming>,
    pos: f64,
    played: u64,
    cur_eof: bool,
    want_play: bool,
    pause_ramp_ms: f64,
    out: Vec<EngineEvent>,
    /// The device stream is paused (nothing to play). Commands that pile up while it sleeps
    /// are coalesced: only the latest DSP setting of each kind and the latest seek survive.
    suspended: bool,
    pending_dsp: Vec<DspCmd>,
    pending_seek: Option<CoreCmd>,
}

impl Engine {
    /// Opens the output and starts rendering silence.
    pub fn open(
        cfg: EngineConfig,
        epoch: u64,
        notify: DecodeNotifier,
        on_fault: Arc<dyn Fn(OutputFault) + Send + Sync>,
    ) -> Result<Engine, String> {
        let (handle, link, warning) = open_output(cfg.target, cfg.force_mute, on_fault)?;
        let mut e = Self::with_link(link, Sink::Output(handle), epoch, cfg.ffmpeg, notify, cfg.prefetch_sec);
        e.warning = warning;
        // Nothing to play yet: keep the device asleep until the first play.
        e.suspend_output();
        Ok(e)
    }

    /// An engine the caller drives by pumping the returned renderer (tests).
    pub fn manual(rate: u32, force_mute: bool, ffmpeg: Option<PathBuf>, notify: DecodeNotifier) -> (Engine, Renderer) {
        let (renderer, link) = Renderer::new(rate, force_mute);
        (Self::with_link(link, Sink::Manual, 1, ffmpeg, notify, 30.0), renderer)
    }

    fn with_link(link: RendererLink, sink: Sink, epoch: u64, ffmpeg: Option<PathBuf>, notify: DecodeNotifier, prefetch_sec: f64) -> Engine {
        Engine {
            epoch,
            rate: link.rate,
            link,
            sink,
            warning: None,
            ffmpeg,
            notify,
            prefetch_sec,
            ids: 0,
            streams: HashMap::new(),
            cur: None,
            nxt: None,
            pos: 0.0,
            played: 0,
            cur_eof: false,
            want_play: false,
            pause_ramp_ms: 30.0,
            out: Vec::new(),
            suspended: false,
            pending_dsp: Vec::new(),
            pending_seek: None,
        }
    }

    pub fn output_label(&self) -> Option<&str> {
        match &self.sink {
            Sink::Output(h) => Some(&h.label),
            Sink::Manual => None,
        }
    }

    pub fn output_device_id(&self) -> Option<&str> {
        match &self.sink {
            Sink::Output(h) => Some(&h.device_id),
            Sink::Manual => None,
        }
    }

    pub fn loaded(&self) -> bool {
        self.cur.is_some()
    }

    pub fn position_ms(&self) -> f64 {
        self.pos
    }

    pub fn frames_rendered(&self) -> u64 {
        self.played
    }

    /// Sample-accurate position of the current item from the audio thread's clock, falling back
    /// to the last report (e.g. right after a seek, before the core applied it).
    pub fn precise_position_ms(&self) -> f64 {
        if let Some(s) = self.cur.and_then(|id| self.streams.get(&id).map(|r| (id, r.run))) {
            let got = self.link.clock.load();
            if PositionClock::matches(s.0, s.1, got) {
                return got.2 as f64 * 1000.0 / self.rate as f64;
            }
        }
        self.pos
    }

    /// Identity of the current stream run, for [`PositionClock::matches`].
    pub fn current_run(&self) -> Option<(u32, u32)> {
        self.cur.and_then(|id| self.streams.get(&id).map(|r| (id, r.run)))
    }

    pub fn clock(&self) -> Arc<PositionClock> {
        self.link.clock.clone()
    }

    fn frames(&self, ms: f64) -> u64 {
        ((ms / 1000.0) * self.rate as f64).round().max(0.0) as u64
    }

    fn push(&mut self, c: RenderCmd) {
        if self.link.cmds.push(c).is_err() {
            tracing::warn!("audio command queue full; command dropped");
        }
    }

    fn core(&mut self, c: CoreCmd) {
        if self.suspended && matches!(c, CoreCmd::Seek { .. }) {
            // Scrubbing while paused: only the last seek matters (the others' rings and
            // decoders are released here, off the audio thread).
            self.pending_seek = Some(c);
            return;
        }
        self.push(RenderCmd::Core(c));
    }

    pub fn dsp(&mut self, d: DspCmd) {
        if self.suspended {
            let kind = std::mem::discriminant(&d);
            self.pending_dsp.retain(|p| std::mem::discriminant(p) != kind);
            self.pending_dsp.push(d);
            return;
        }
        self.push(RenderCmd::Dsp(d));
    }

    fn suspend_output(&mut self) {
        if let Sink::Output(h) = &mut self.sink {
            h.suspend(true);
            self.suspended = true;
        }
    }

    fn resume_output(&mut self) {
        if !self.suspended {
            return;
        }
        if let Sink::Output(h) = &mut self.sink {
            h.suspend(false);
        }
        self.suspended = false;
        for d in std::mem::take(&mut self.pending_dsp) {
            self.push(RenderCmd::Dsp(d));
        }
        if let Some(s) = self.pending_seek.take() {
            self.push(RenderCmd::Core(s));
        }
    }

    /// Whether the device stream is asleep.
    pub fn is_suspended(&self) -> bool {
        self.suspended
    }

    /// Starts a decoder run for `stream` at `start` (device frames) and returns its ring.
    fn start_run(
        &mut self,
        stream: u32,
        run: u32,
        item: &Item,
        start: u64,
        prev: Option<PathBuf>,
        next_path: NextPath,
    ) -> (Feed, DecoderHandle) {
        let cap = (RING_SEC * self.rate as f64) as usize * 2;
        let (tx, rx) = RingBuffer::new(cap);
        let shared = Arc::new(StreamShared::new());
        if let Some(d) = Some(item.duration_ms()).filter(|d| *d > 0) {
            shared.set_duration_frames(self.frames(d as f64));
        }
        let notify = self.notify.clone();
        let epoch = self.epoch;
        let spec = DecodeSpec {
            path: item.path.clone(),
            start_frame: start,
            out_rate: self.rate,
            ffmpeg: self.ffmpeg.clone(),
            prev,
            next: Some(next_path),
        };
        let handle = spawn_decoder(spec, tx, shared.clone(), Box::new(move |m| notify(epoch, stream, run, m)));
        (Feed { ring: rx, shared }, handle)
    }

    fn new_stream(&mut self, item: &Item, start: u64, prev: Option<PathBuf>) -> (u32, Feed) {
        self.ids = self.ids.wrapping_add(1).max(1);
        let id = self.ids;
        let next_path: NextPath = Arc::default();
        let (feed, handle) = self.start_run(id, 0, item, start, prev, next_path.clone());
        let duration_ms = (item.duration_ms() > 0).then(|| item.duration_ms() as f64);
        self.streams.insert(id, StreamRec { item: item.clone(), duration_ms, decoder: Some(handle), run: 0, run_start: start, next_path });
        (id, feed)
    }

    pub fn load(&mut self, item: &Item, o: LoadOptions) {
        // Old streams' decoders stop here; the core fades out what they already buffered.
        self.streams.clear();
        self.nxt = None;
        self.cur_eof = false;
        self.pos = o.start_ms.max(0.0);
        let start = self.frames(self.pos);
        let (id, feed) = self.new_stream(item, start, None);
        self.cur = Some(id);
        self.want_play = o.autoplay;
        if o.autoplay {
            self.resume_output();
        }
        let duration_frames = (item.duration_ms() > 0).then(|| self.frames(item.duration_ms() as f64));
        let fade = self.frames(o.fade_out_ms.max(0.0));
        self.core(CoreCmd::Load {
            stream: id,
            feed,
            start_frame: start,
            gain: o.gain,
            duration_frames,
            play: o.autoplay,
            fade_out_frames: fade,
        });
    }

    /// The item to prefetch/join after the current one (None clears).
    pub fn set_next(&mut self, item: Option<&Item>, o: NextOptions) {
        let crossfade_sec = o.crossfade_sec.max(0.0);
        if let (Some(it), Some(n)) = (item, self.nxt.as_mut())
            && n.item.id() == it.id()
        {
            n.gain = o.gain;
            n.crossfade_sec = crossfade_sec;
            if let Some(s) = n.stream {
                let frames = self.frames(crossfade_sec * 1000.0);
                self.core(CoreCmd::Crossfade { stream: s, frames });
                self.core(CoreCmd::Gain { stream: s, gain: o.gain });
            }
            self.sync_next_path();
            return;
        }
        if let Some(s) = self.nxt.as_ref().and_then(|n| n.stream) {
            self.core(CoreCmd::ClearNext);
            self.streams.remove(&s);
        }
        self.nxt = item.map(|it| Upcoming { item: it.clone(), gain: o.gain, crossfade_sec, stream: None });
        self.sync_next_path();
        self.maybe_prefetch();
    }

    /// Tells the current decoder what follows gaplessly (crossfades don't need the context).
    fn sync_next_path(&self) {
        let Some(c) = self.cur.and_then(|c| self.streams.get(&c)) else { return };
        let next = self.nxt.as_ref().filter(|n| n.crossfade_sec <= 0.0).map(|n| n.item.path.clone());
        *c.next_path.lock() = next;
    }

    fn maybe_prefetch(&mut self) {
        let Some(c) = self.cur else { return };
        let Some(n) = self.nxt.as_ref() else { return };
        if n.stream.is_some() {
            return;
        }
        let window = self.prefetch_sec.max(n.crossfade_sec + 10.0) * 1000.0;
        let remaining = self.streams.get(&c).and_then(|s| s.duration_ms).map_or(f64::INFINITY, |d| d - self.pos);
        if !self.cur_eof && remaining >= window {
            return;
        }
        let item = n.item.clone();
        let (gain, xf) = (n.gain, n.crossfade_sec);
        // a gapless join: the next decoder warms its resampler with the end of this one
        let prev = (xf <= 0.0).then(|| self.streams.get(&c).map(|s| s.item.path.clone())).flatten();
        let (id, feed) = self.new_stream(&item, 0, prev);
        if let Some(n) = self.nxt.as_mut() {
            n.stream = Some(id);
        }
        let duration_frames = (item.duration_ms() > 0).then(|| self.frames(item.duration_ms() as f64));
        let frames = self.frames(xf * 1000.0);
        self.core(CoreCmd::Next { stream: id, feed, gain, duration_frames, crossfade_frames: frames });
    }

    /// Drains the renderer's events and frees what it let go of. Returns item-level events.
    pub fn poll(&mut self) -> Vec<EngineEvent> {
        while self.link.garbage.pop().is_ok() {}
        while let Ok(ev) = self.link.events.pop() {
            self.on_core(ev);
        }
        std::mem::take(&mut self.out)
    }

    fn on_core(&mut self, ev: CoreEvent) {
        let sr = self.rate as f64;
        match ev {
            CoreEvent::Pos { stream, frame, played_frames, .. } => {
                self.played = played_frames;
                if let (Some(c), Some(s)) = (self.cur, stream)
                    && c == s
                {
                    self.pos = frame as f64 / sr * 1000.0;
                    let item_id = self.streams.get(&c).map(|r| r.item.id()).unwrap_or_default();
                    self.out.push(EngineEvent::Position { item_id, position_ms: self.pos });
                    self.maybe_prefetch();
                }
            }
            CoreEvent::Transition { from, to, crossfade } => {
                let Some(item) = self.streams.get(&to).map(|s| s.item.clone()) else { return };
                self.streams.remove(&from);
                self.cur = Some(to);
                self.cur_eof = self.streams.get(&to).is_some_and(|s| s.decoder.is_none());
                self.pos = 0.0;
                if self.nxt.as_ref().and_then(|n| n.stream) == Some(to) {
                    self.nxt = None;
                }
                self.out.push(EngineEvent::Transition { item, crossfade });
            }
            CoreEvent::Ended { stream } => {
                if self.cur == Some(stream) {
                    let item = self.streams.remove(&stream).map(|s| s.item);
                    self.cur = None;
                    self.out.push(EngineEvent::Ended { item });
                }
            }
            CoreEvent::Buffering { stream, buffering } => {
                if self.cur == Some(stream) {
                    self.out.push(EngineEvent::Buffering(buffering));
                }
            }
            CoreEvent::Paused => {
                // Let the device stream sleep while paused (the TS suspended its AudioContext),
                // so an idle player neither burns CPU nor keeps the system awake.
                if !self.want_play {
                    self.suspend_output();
                }
            }
            CoreEvent::Playing | CoreEvent::Stall { .. } => {}
        }
    }

    /// A decoder thread's message (see [`DecodeNotifier`]).
    pub fn on_decoder(&mut self, epoch: u64, stream: u32, run: u32, msg: DecodeMsg) -> Vec<EngineEvent> {
        if epoch != self.epoch {
            return Vec::new();
        }
        let sr = self.rate as f64;
        let is_cur = self.cur == Some(stream);
        let Some(s) = self.streams.get_mut(&stream) else { return Vec::new() };
        if s.run != run {
            return Vec::new();
        }
        let item_id = s.item.id();
        match msg {
            DecodeMsg::Format { duration_frames: Some(d) } => {
                // A container duration from the start of the stream only (a seek run counts from
                // its start too, but the frame count it reports is the whole track's).
                s.duration_ms = Some(d as f64 / sr * 1000.0);
                let duration_ms = s.duration_ms.unwrap_or_default();
                self.out.push(EngineEvent::Duration { item_id, duration_ms });
            }
            DecodeMsg::Format { duration_frames: None } => {}
            DecodeMsg::Eof { frames } => {
                let end = s.run_start + frames;
                s.duration_ms = Some(end as f64 / sr * 1000.0);
                s.decoder = None;
                let duration_ms = s.duration_ms.unwrap_or_default();
                self.out.push(EngineEvent::Duration { item_id, duration_ms });
                if is_cur {
                    self.cur_eof = true;
                    self.maybe_prefetch();
                }
            }
            DecodeMsg::Error { message } => {
                let item = s.item.clone();
                s.decoder = None;
                self.out.push(EngineEvent::Error { item: Some(item), message });
            }
        }
        std::mem::take(&mut self.out)
    }

    pub fn play(&mut self) {
        if self.cur.is_none() {
            return;
        }
        self.want_play = true;
        self.resume_output();
        self.core(CoreCmd::Play);
    }

    pub fn pause(&mut self) {
        self.want_play = false;
        self.core(CoreCmd::Pause);
    }

    pub fn stop(&mut self, fade_out_ms: f64) {
        self.want_play = false;
        let frames = self.frames(fade_out_ms.max(0.0));
        self.core(CoreCmd::Stop { fade_out_frames: frames });
        self.cur = None;
        self.nxt = None;
        self.streams.clear();
        self.pos = 0.0;
    }

    pub fn seek(&mut self, ms: f64) {
        let Some(c) = self.cur else { return };
        self.pos = ms.max(0.0);
        self.cur_eof = false;
        let frame = self.frames(self.pos);
        let Some((item, run, next_path)) = self.streams.get(&c).map(|s| (s.item.clone(), s.run.wrapping_add(1), s.next_path.clone()))
        else {
            return;
        };
        let (feed, handle) = self.start_run(c, run, &item, frame, None, next_path);
        if let Some(s) = self.streams.get_mut(&c) {
            s.run = run;
            s.run_start = frame;
            s.decoder = Some(handle);
        }
        self.core(CoreCmd::Seek { stream: c, seq: run, frame, feed });
    }

    pub fn set_pause_ramp(&mut self, ms: f64) {
        self.pause_ramp_ms = ms.max(1.0);
        let frames = self.frames(self.pause_ramp_ms).max(1);
        self.core(CoreCmd::Ramps { pause_frames: frames });
    }

    pub fn set_gain(&mut self, item_id: i64, gain: f64) {
        let ids: Vec<u32> = self.streams.iter().filter(|(_, s)| s.item.id() == item_id).map(|(k, _)| *k).collect();
        for s in ids {
            self.core(CoreCmd::Gain { stream: s, gain });
        }
        if let Some(n) = self.nxt.as_mut().filter(|n| n.item.id() == item_id) {
            n.gain = gain;
        }
    }

    /// The item currently loaded, if any.
    pub fn current_item(&self) -> Option<Item> {
        self.cur.and_then(|c| self.streams.get(&c)).map(|s| s.item.clone())
    }
}
