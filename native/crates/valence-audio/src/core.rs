//! Render core (port of `src/renderer/audio/worklet/player-core.ts`). Runs on the audio thread.
//!
//! Voices: `cur` (playing), `nxt` (prefetched), `out` (fading out during a crossfade). Each voice
//! reads interleaved stereo f32 at the device rate from its own lock-free SPSC ring, filled by
//! a decoder thread. Gapless joins are sample-accurate: when `cur` drains mid-block the rest of
//! the block comes from `nxt`. A single output envelope implements the seek/load (10 ms) and
//! pause/resume (30 ms by default, see [`CoreCmd::Ramps`]) ramps; load and stop can ask for a
//! longer fade-out first (manual track changes).
//!
//! Differences from the TS, all forced by the move off MessagePorts:
//! - PCM arrives through an `rtrb` ring per decoder run instead of posted chunks, so the
//!   decoder thread blocks when the ring is full; no ack/credit messages exist.
//! - A seek hands the core a *new* ring (the decoder restarts into it), which replaces the TS
//!   generation counter: stale samples can't be read because the old ring is gone.
//! - Decoder EOF/duration/error travel through [`StreamShared`] atomics.
//! - Voices and rings the core lets go of are handed back through [`CoreSink::recycle`] so
//!   memory is never freed on the audio thread.
//!
//! Nothing here allocates or locks after construction.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use rtrb::Consumer;

const HALF_PI: f64 = std::f64::consts::FRAC_PI_2;
const UNKNOWN: u64 = u64::MAX;

/// Decoder -> core state for one decoder run (one ring).
#[derive(Debug)]
pub struct StreamShared {
    eof: AtomicBool,
    /// Frames written into this ring by the time of EOF (valid once `eof`).
    end_frames: AtomicU64,
    /// Total stream length in device frames when the container knows it; `UNKNOWN` otherwise.
    duration_frames: AtomicU64,
}

impl Default for StreamShared {
    fn default() -> Self {
        Self::new()
    }
}

impl StreamShared {
    pub fn new() -> Self {
        Self { eof: AtomicBool::new(false), end_frames: AtomicU64::new(0), duration_frames: AtomicU64::new(UNKNOWN) }
    }

    /// Marks the end of this run after `frames` were written. All samples must already be in
    /// the ring: the Release store publishes them together with the flag.
    pub fn finish(&self, frames: u64) {
        self.end_frames.store(frames, Ordering::Relaxed);
        self.eof.store(true, Ordering::Release);
    }

    pub fn set_duration_frames(&self, frames: u64) {
        self.duration_frames.store(frames, Ordering::Relaxed);
    }

    pub fn is_eof(&self) -> bool {
        self.eof.load(Ordering::Acquire)
    }

    pub fn end_frames(&self) -> Option<u64> {
        self.is_eof().then(|| self.end_frames.load(Ordering::Relaxed))
    }

    fn duration_frames(&self) -> Option<u64> {
        let d = self.duration_frames.load(Ordering::Relaxed);
        (d != UNKNOWN).then_some(d)
    }
}

/// One playing / prefetched / fading stream.
pub struct Voice {
    pub id: u32,
    /// Seek sequence of the run feeding this voice (position clock bookkeeping).
    pub seq: u32,
    ring: Consumer<f32>,
    shared: Arc<StreamShared>,
    gen_start: u64,
    pub pos: u64,
    pub waiting: bool,
    pub started: bool,
    g: f64,
    pub gain: f64,
    duration_frames: Option<u64>,
    pub xf_frames: u64,
}

impl Voice {
    fn new(id: u32, ring: Consumer<f32>, shared: Arc<StreamShared>, start: u64, gain: f64, dur: Option<u64>) -> Self {
        Self {
            id,
            seq: 0,
            ring,
            shared,
            gen_start: start,
            pos: start,
            waiting: true,
            started: false,
            g: gain,
            gain,
            duration_frames: dur,
            xf_frames: 0,
        }
    }

    /// Frames ready to read.
    pub fn available(&self) -> u64 {
        (self.ring.slots() / 2) as u64
    }

    fn eof(&self) -> bool {
        self.shared.is_eof()
    }

    /// EOF seen and everything read. EOF is loaded first: once it's true every sample is
    /// already visible in the ring.
    pub fn drained(&self) -> bool {
        self.eof() && self.available() == 0
    }

    fn ready(&self, pre: u64) -> bool {
        self.eof() || self.available() >= pre
    }

    /// End frame: exact once the decoder finished, else the duration estimate.
    fn end(&self) -> Option<u64> {
        match self.shared.end_frames() {
            Some(n) => Some(self.gen_start + n),
            None => self.shared.duration_frames().or(self.duration_frames),
        }
    }

    /// Reads up to `n` frames into `l`/`r` starting at 0; returns frames read.
    fn read(&mut self, l: &mut [f32], r: &mut [f32], n: usize) -> usize {
        let m = n.min(self.ring.slots() / 2);
        if m == 0 {
            return 0;
        }
        let Ok(chunk) = self.ring.read_chunk(m * 2) else { return 0 };
        let (a, b) = chunk.as_slices();
        let mut k = 0;
        for half in [a, b] {
            for pair in half.as_chunks::<2>().0 {
                l[k] = pair[0];
                r[k] = pair[1];
                k += 1;
            }
        }
        chunk.commit_all();
        self.pos += m as u64;
        m
    }
}

/// Things the core lets go of; the owner frees them off the audio thread.
pub enum Garbage {
    Voice(Voice),
    Ring(Consumer<f32>, Arc<StreamShared>),
}

/// A new decoder run's ring for a voice.
pub struct Feed {
    pub ring: Consumer<f32>,
    pub shared: Arc<StreamShared>,
}

pub enum CoreCmd {
    Load {
        stream: u32,
        feed: Feed,
        start_frame: u64,
        gain: f64,
        duration_frames: Option<u64>,
        play: bool,
        fade_out_frames: u64,
    },
    Next {
        stream: u32,
        feed: Feed,
        gain: f64,
        duration_frames: Option<u64>,
        crossfade_frames: u64,
    },
    ClearNext,
    Crossfade {
        stream: u32,
        frames: u64,
    },
    /// Restart `stream` at `frame` from a fresh ring (ignored when it is no longer current).
    Seek {
        stream: u32,
        seq: u32,
        frame: u64,
        feed: Feed,
    },
    Play,
    Pause,
    Stop {
        fade_out_frames: u64,
    },
    Gain {
        stream: u32,
        gain: f64,
    },
    /// Pause/resume ramp length.
    Ramps {
        pause_frames: u64,
    },
}

impl CoreCmd {
    /// Hands any ring this command carries to the sink (used when a command is dropped).
    fn recycle(self, sink: &mut impl CoreSink) {
        match self {
            CoreCmd::Load { feed, .. } | CoreCmd::Next { feed, .. } | CoreCmd::Seek { feed, .. } => {
                sink.recycle(Garbage::Ring(feed.ring, feed.shared))
            }
            _ => {}
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoreEvent {
    Pos { stream: Option<u32>, frame: u64, playing: bool, buffering: bool, out_frames: u64, played_frames: u64 },
    Buffering { stream: u32, buffering: bool },
    Stall { stream: u32, frame: u64 },
    Transition { from: u32, to: u32, crossfade: bool },
    Ended { stream: u32 },
    Paused,
    Playing,
}

pub trait CoreSink {
    fn event(&mut self, ev: CoreEvent);
    fn recycle(&mut self, g: Garbage);
}

#[derive(Debug, Clone, Copy)]
pub struct CoreOptions {
    pub sample_rate: u32,
    pub prebuffer_sec: f64,
    pub report_sec: f64,
    pub seek_ramp_sec: f64,
    pub pause_ramp_sec: f64,
    /// Largest block `render` is called with (scratch buffers are sized for it).
    pub max_block: usize,
    /// Commands that can wait behind a pending ramp.
    pub max_deferred: usize,
}

impl CoreOptions {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate,
            prebuffer_sec: 0.15,
            report_sec: 0.05,
            seek_ramp_sec: 0.01,
            pause_ramp_sec: 0.03,
            max_block: 8192,
            max_deferred: 256,
        }
    }
}

/// Runs once the output is silent.
enum Pending {
    Load { stream: u32, feed: Feed, start_frame: u64, gain: f64, duration_frames: Option<u64>, play: bool },
    Seek { stream: u32, seq: u32, frame: u64, feed: Feed },
    Stop,
}

pub struct PlayerCore<S: CoreSink> {
    pub sample_rate: u32,
    pub cur: Option<Voice>,
    pub nxt: Option<Voice>,
    pub out: Option<Voice>,
    pub paused: bool,
    pub env: f64,
    pub env_target: f64,
    pub env_step: f64,
    pub out_frames: u64,
    pub played_frames: u64,
    fade_len: u64,
    fade_pos: u64,
    pending: Option<Pending>,
    deferred: Vec<CoreCmd>,
    deferred_spare: Vec<CoreCmd>,
    paused_sent: bool,
    since_report: u64,
    prebuffer: u64,
    report_frames: u64,
    seek_step: f64,
    pause_step: f64,
    gk: f64,
    a_l: Vec<f32>,
    a_r: Vec<f32>,
    b_l: Vec<f32>,
    b_r: Vec<f32>,
    pub sink: S,
}

impl<S: CoreSink> PlayerCore<S> {
    pub fn new(opts: CoreOptions, sink: S) -> Self {
        let sr = opts.sample_rate as f64;
        let seek_step = 1.0 / (opts.seek_ramp_sec * sr).max(1.0);
        let block = opts.max_block.max(128);
        Self {
            sample_rate: opts.sample_rate,
            cur: None,
            nxt: None,
            out: None,
            paused: true,
            env: 0.0,
            env_target: 0.0,
            env_step: seek_step,
            out_frames: 0,
            played_frames: 0,
            fade_len: 0,
            fade_pos: 0,
            pending: None,
            deferred: Vec::with_capacity(opts.max_deferred),
            deferred_spare: Vec::with_capacity(opts.max_deferred),
            paused_sent: true,
            since_report: 0,
            prebuffer: (opts.prebuffer_sec * sr).round().max(1.0) as u64,
            report_frames: (opts.report_sec * sr).round().max(1.0) as u64,
            seek_step,
            pause_step: 1.0 / (opts.pause_ramp_sec * sr).max(1.0),
            gk: 1.0 - (-1.0 / (0.01 * sr)).exp(),
            a_l: vec![0.0; block],
            a_r: vec![0.0; block],
            b_l: vec![0.0; block],
            b_r: vec![0.0; block],
            sink,
        }
    }

    /// Largest block [`render`](Self::render) accepts.
    pub fn max_block(&self) -> usize {
        self.a_l.len()
    }

    // ---- commands -------------------------------------------------------------------------

    pub fn command(&mut self, c: CoreCmd) {
        if self.pending.is_some() {
            if self.deferred.len() < self.deferred.capacity() {
                self.deferred.push(c);
            } else {
                // Never grow on the audio thread; a flood this deep means the UI is spamming.
                c.recycle(&mut self.sink);
            }
            return;
        }
        match c {
            CoreCmd::Load { stream, feed, start_frame, gain, duration_frames, play, fade_out_frames } => {
                let step = self.fade_step(fade_out_frames);
                self.silenced(Pending::Load { stream, feed, start_frame, gain, duration_frames, play }, step);
            }
            CoreCmd::Next { stream, feed, gain, duration_frames, crossfade_frames } => {
                if let Some(v) = self.nxt.take() {
                    self.close(v);
                }
                let mut v = Voice::new(stream, feed.ring, feed.shared, 0, gain, duration_frames);
                v.xf_frames = crossfade_frames;
                self.nxt = Some(v);
            }
            CoreCmd::ClearNext => {
                if let Some(v) = self.nxt.take() {
                    self.close(v);
                }
            }
            CoreCmd::Crossfade { stream, frames } => {
                if let Some(n) = self.nxt.as_mut().filter(|n| n.id == stream) {
                    n.xf_frames = frames;
                }
            }
            CoreCmd::Seek { stream, seq, frame, feed } => {
                if self.cur.is_none() {
                    self.sink.recycle(Garbage::Ring(feed.ring, feed.shared));
                    return;
                }
                let step = self.seek_step;
                self.silenced(Pending::Seek { stream, seq, frame, feed }, step);
            }
            CoreCmd::Play => {
                self.paused = false;
                self.paused_sent = false;
                self.target(1.0, self.pause_step);
                self.sink.event(CoreEvent::Playing);
            }
            CoreCmd::Pause => {
                self.paused = true;
                self.target(0.0, self.pause_step);
                if self.env <= 0.0 {
                    self.notify_paused();
                }
            }
            CoreCmd::Stop { fade_out_frames } => {
                let step = self.fade_step(fade_out_frames);
                self.silenced(Pending::Stop, step);
            }
            CoreCmd::Gain { stream, gain } => {
                for v in [&mut self.cur, &mut self.nxt, &mut self.out].into_iter().flatten() {
                    if v.id == stream {
                        v.gain = gain;
                    }
                }
            }
            CoreCmd::Ramps { pause_frames } => {
                // applies from the next pause/play; a ramp in progress finishes at its own rate
                self.pause_step = 1.0 / (pause_frames.max(1) as f64);
            }
        }
    }

    /// Envelope step for a fade-out of `frames` (at least the 10 ms seek ramp).
    fn fade_step(&self, frames: u64) -> f64 {
        if frames > 0 { self.seek_step.min(1.0 / frames as f64) } else { self.seek_step }
    }

    fn run(&mut self, act: Pending) {
        match act {
            Pending::Load { stream, feed, start_frame, gain, duration_frames, play } => {
                self.close_all();
                self.cur = Some(Voice::new(stream, feed.ring, feed.shared, start_frame, gain, duration_frames));
                self.paused = !play;
                self.paused_sent = self.paused;
                if play {
                    self.sink.event(CoreEvent::Playing);
                }
                self.sink.event(CoreEvent::Buffering { stream, buffering: true });
            }
            Pending::Seek { stream, seq, frame, feed } => {
                if let Some(o) = self.out.take() {
                    self.close(o);
                }
                match self.cur.as_mut() {
                    Some(v) if v.id == stream => {
                        let old_ring = std::mem::replace(&mut v.ring, feed.ring);
                        let old_shared = std::mem::replace(&mut v.shared, feed.shared);
                        v.seq = seq;
                        v.gen_start = frame;
                        v.pos = frame;
                        v.waiting = true;
                        self.sink.recycle(Garbage::Ring(old_ring, old_shared));
                        self.sink.event(CoreEvent::Buffering { stream, buffering: true });
                        self.report();
                    }
                    _ => self.sink.recycle(Garbage::Ring(feed.ring, feed.shared)),
                }
            }
            Pending::Stop => {
                self.close_all();
                self.paused = true;
                self.notify_paused();
                self.report();
            }
        }
    }

    // ---- render ---------------------------------------------------------------------------

    /// Renders `l.len()` frames (at most [`max_block`](Self::max_block)).
    pub fn render(&mut self, l: &mut [f32], r: &mut [f32]) {
        let n = l.len().min(r.len()).min(self.a_l.len());
        l[..n].fill(0.0);
        r[..n].fill(0.0);
        let mut i = 0usize;
        let mut guard = 0;
        while i < n && guard < 32 {
            guard += 1;
            if self.cur.as_ref().is_none_or(|c| c.waiting) {
                self.env = 0.0;
            }
            if self.pending.is_some() && self.env <= 0.0 {
                self.run_pending();
                continue;
            }
            if self.cur.is_none() {
                break;
            }
            if self.paused && self.env <= 0.0 && self.pending.is_none() {
                self.notify_paused();
                break;
            }
            {
                let prebuffer = self.prebuffer;
                let v = self.cur.as_mut().unwrap();
                if v.waiting {
                    if v.drained() {
                        self.finish_current();
                        continue;
                    }
                    if !v.ready(prebuffer) {
                        break;
                    }
                    v.waiting = false;
                    v.started = true;
                    let id = v.id;
                    self.env = 0.0;
                    self.target(if self.paused { 0.0 } else { 1.0 }, self.seek_step);
                    self.sink.event(CoreEvent::Buffering { stream: id, buffering: false });
                }
            }
            self.maybe_crossfade();
            let mut m = n - i;
            if let Some(xf_in) = self.crossfade_in()
                && xf_in > 0
            {
                m = m.min(xf_in as usize);
            }
            if self.env_target == 0.0 && self.env > 0.0 {
                let left = ((self.env / self.env_step) - 1e-9).ceil().max(1.0) as usize;
                m = m.min(left);
            }
            let mut c = self.cur.take().unwrap();
            let got = c.read(&mut self.a_l, &mut self.a_r, m);
            let mut o = self.out.take();
            if let Some(ov) = o.as_mut() {
                let og = ov.read(&mut self.b_l, &mut self.b_r, got);
                self.b_l[og..got].fill(0.0);
                self.b_r[og..got].fill(0.0);
            }
            self.mix(l, r, i, got, &mut c, o.as_mut());
            self.played_frames += got as u64;
            i += got;
            if let Some(ov) = o {
                if self.fade_pos >= self.fade_len {
                    self.close(ov);
                } else {
                    self.out = Some(ov);
                }
            }
            if got < m {
                if c.drained() {
                    self.cur = Some(c);
                    self.finish_current();
                    continue;
                }
                c.waiting = true;
                self.env = 0.0;
                self.sink.event(CoreEvent::Stall { stream: c.id, frame: c.pos });
                self.sink.event(CoreEvent::Buffering { stream: c.id, buffering: true });
                self.cur = Some(c);
                break;
            }
            self.cur = Some(c);
        }
        self.out_frames += n as u64;
        self.since_report += n as u64;
        if self.since_report >= self.report_frames {
            self.report();
        }
    }

    fn mix(&mut self, l: &mut [f32], r: &mut [f32], at: usize, n: usize, c: &mut Voice, o: Option<&mut Voice>) {
        let gk = self.gk;
        let mut env = self.env;
        let tgt = self.env_target;
        let step = self.env_step;
        let mut g = c.g;
        let gt = c.gain;
        let (a_l, a_r) = (&self.a_l, &self.a_r);
        match o {
            None => {
                for k in 0..n {
                    if g != gt {
                        g += if (gt - g).abs() < 1e-6 { gt - g } else { (gt - g) * gk };
                    }
                    if env != tgt {
                        env = if env < tgt { tgt.min(env + step) } else { tgt.max(env - step) };
                    }
                    let s = g * env;
                    l[at + k] = (a_l[k] as f64 * s) as f32;
                    r[at + k] = (a_r[k] as f64 * s) as f32;
                }
            }
            Some(o) => {
                let (b_l, b_r) = (&self.b_l, &self.b_r);
                let mut og = o.g;
                let ogt = o.gain;
                let len = self.fade_len;
                let mut p = self.fade_pos;
                for k in 0..n {
                    if g != gt {
                        g += if (gt - g).abs() < 1e-6 { gt - g } else { (gt - g) * gk };
                    }
                    if og != ogt {
                        og += if (ogt - og).abs() < 1e-6 { ogt - og } else { (ogt - og) * gk };
                    }
                    if env != tgt {
                        env = if env < tgt { tgt.min(env + step) } else { tgt.max(env - step) };
                    }
                    let t = if p >= len { 1.0 } else { p as f64 / len as f64 };
                    let gin = (t * HALF_PI).sin() * g * env;
                    let gout = (t * HALF_PI).cos() * og * env;
                    l[at + k] = (a_l[k] as f64 * gin + b_l[k] as f64 * gout) as f32;
                    r[at + k] = (a_r[k] as f64 * gin + b_r[k] as f64 * gout) as f32;
                    p += 1;
                }
                o.g = og;
                self.fade_pos = p;
            }
        }
        c.g = g;
        self.env = env;
    }

    // ---- internals ------------------------------------------------------------------------

    fn target(&mut self, t: f64, step: f64) {
        self.env_target = t;
        self.env_step = step;
    }

    /// Runs `act` once the output is silent (a ramp first when audible: 10 ms, or `step` per frame).
    fn silenced(&mut self, act: Pending, step: f64) {
        if self.env <= 0.0 || self.cur.as_ref().is_none_or(|c| c.waiting) {
            self.env = 0.0;
            self.run(act);
            if !self.paused {
                self.target(1.0, self.seek_step);
            }
            return;
        }
        self.pending = Some(act);
        // never slower than a fade already in progress (e.g. a pause ramp)
        let s = if self.env_target == 0.0 { step.max(self.env_step) } else { step };
        self.target(0.0, s);
    }

    fn run_pending(&mut self) {
        if let Some(act) = self.pending.take() {
            self.run(act);
        }
        self.target(if self.paused { 0.0 } else { 1.0 }, self.seek_step);
        // Swap in the spare (empty) list so replaying can defer again without allocating.
        std::mem::swap(&mut self.deferred, &mut self.deferred_spare);
        let mut q = std::mem::take(&mut self.deferred_spare);
        let mut it = q.drain(..);
        while let Some(c) = it.next() {
            if self.pending.is_some() {
                self.deferred.push(c);
                for rest in it.by_ref() {
                    self.deferred.push(rest);
                }
                break;
            }
            self.command(c);
        }
        drop(it);
        self.deferred_spare = q;
    }

    fn notify_paused(&mut self) {
        if self.paused_sent {
            return;
        }
        self.paused_sent = true;
        self.sink.event(CoreEvent::Paused);
    }

    /// Frames until the crossfade into `nxt` starts (None when none is pending).
    fn crossfade_in(&self) -> Option<i64> {
        let c = self.cur.as_ref()?;
        let nx = self.nxt.as_ref()?;
        if nx.xf_frames == 0 || self.out.is_some() {
            return None;
        }
        let end = c.end()?;
        Some(end as i64 - nx.xf_frames as i64 - c.pos as i64)
    }

    fn maybe_crossfade(&mut self) {
        let (Some(c), Some(nx)) = (self.cur.as_ref(), self.nxt.as_ref()) else { return };
        if nx.xf_frames == 0 || self.out.is_some() {
            return;
        }
        let Some(end) = c.end() else { return };
        let remaining = end as i64 - c.pos as i64;
        if remaining > nx.xf_frames as i64 || !nx.ready(self.prebuffer) {
            return;
        }
        let c = self.cur.take().unwrap();
        let mut nx = self.nxt.take().unwrap();
        self.fade_len = if remaining >= 1 { remaining as u64 } else { nx.xf_frames };
        self.fade_pos = 0;
        nx.waiting = false;
        nx.started = true;
        let (from, to) = (c.id, nx.id);
        self.out = Some(c);
        self.cur = Some(nx);
        self.sink.event(CoreEvent::Transition { from, to, crossfade: true });
    }

    fn finish_current(&mut self) {
        let Some(v) = self.cur.take() else { return };
        let from = v.id;
        self.close(v);
        let Some(mut nx) = self.nxt.take() else {
            self.sink.event(CoreEvent::Ended { stream: from });
            self.report();
            return;
        };
        let to = nx.id;
        self.sink.event(CoreEvent::Transition { from, to, crossfade: false });
        if nx.available() > 0 || nx.eof() {
            nx.waiting = false;
            nx.started = true;
        } else {
            self.env = 0.0;
            self.sink.event(CoreEvent::Stall { stream: to, frame: nx.pos });
            self.sink.event(CoreEvent::Buffering { stream: to, buffering: true });
        }
        self.cur = Some(nx);
    }

    fn close(&mut self, v: Voice) {
        self.sink.recycle(Garbage::Voice(v));
    }

    fn close_all(&mut self) {
        for v in [self.out.take(), self.cur.take(), self.nxt.take()].into_iter().flatten() {
            self.close(v);
        }
    }

    pub fn report(&mut self) {
        self.since_report = 0;
        let (stream, frame, buffering) = match &self.cur {
            Some(c) => (Some(c.id), c.pos, c.waiting),
            None => (None, 0, false),
        };
        self.sink.event(CoreEvent::Pos {
            stream,
            frame,
            playing: !self.paused,
            buffering,
            out_frames: self.out_frames,
            played_frames: self.played_frames,
        });
    }

    /// Whether `n` frames can render without an underrun (tests drive the core with a manual
    /// pump and wait on this instead of racing the decoder threads).
    pub fn ready_for(&self, n: usize) -> bool {
        let Some(c) = &self.cur else { return true };
        if self.pending.is_some() || self.paused {
            return true;
        }
        let a = c.available() as usize;
        if c.waiting && !c.ready(self.prebuffer) {
            return false;
        }
        if a >= n {
            return true;
        }
        if !c.eof() {
            return false;
        }
        match &self.nxt {
            None => true,
            Some(nx) => nx.eof() || nx.available() as usize >= n - a,
        }
    }
}

#[cfg(test)]
mod tests {
    // Port of tests/unit/audio-player-core.test.ts. The TS fed PCM through posted chunks; here
    // each stream gets a ring the test writes into, as the decoder thread would.
    use super::*;
    use rtrb::{Producer, RingBuffer};

    const SR: u32 = 48000;

    #[derive(Default)]
    struct Rec {
        events: Vec<CoreEvent>,
        garbage: Vec<Garbage>,
    }
    impl CoreSink for Rec {
        fn event(&mut self, ev: CoreEvent) {
            self.events.push(ev);
        }
        fn recycle(&mut self, g: Garbage) {
            self.garbage.push(g);
        }
    }

    type Core = PlayerCore<Rec>;

    fn rng(seed: u32) -> impl FnMut() -> f64 {
        let mut s = seed;
        move || {
            s = s.wrapping_mul(1664525).wrapping_add(1013904223);
            s as f64 / 4294967296.0
        }
    }

    fn setup() -> Core {
        PlayerCore::new(CoreOptions::new(SR), Rec::default())
    }

    struct Src {
        tx: Producer<f32>,
        shared: Arc<StreamShared>,
        written: u64,
    }

    impl Src {
        fn push(&mut self, data: &[f32]) {
            let (done, rest) = self.tx.push_partial_slice(data);
            assert!(rest.is_empty(), "test ring too small");
            self.written += (done.len() / 2) as u64;
        }
        fn eof(&self) {
            self.shared.finish(self.written);
        }
    }

    fn feed_pair(cap_frames: usize) -> (Feed, Src) {
        let (tx, rx) = RingBuffer::new(cap_frames * 2);
        let shared = Arc::new(StreamShared::new());
        (Feed { ring: rx, shared: shared.clone() }, Src { tx, shared, written: 0 })
    }

    fn load_ex(core: &mut Core, stream: u32, play: bool, start: u64, dur: Option<u64>, gain: f64, fade: u64) -> Src {
        let (feed, src) = feed_pair(SR as usize * 4);
        core.command(CoreCmd::Load { stream, feed, start_frame: start, gain, duration_frames: dur, play, fade_out_frames: fade });
        src
    }

    fn load(core: &mut Core, stream: u32) -> Src {
        load_ex(core, stream, true, 0, None, 1.0, 0)
    }

    fn next(core: &mut Core, stream: u32, xf: u64) -> Src {
        let (feed, src) = feed_pair(SR as usize * 4);
        core.command(CoreCmd::Next { stream, feed, gain: 1.0, duration_frames: None, crossfade_frames: xf });
        src
    }

    fn stereo(n: usize, l: impl Fn(usize) -> f32, r: impl Fn(usize) -> f32) -> Vec<f32> {
        let mut a = vec![0f32; n * 2];
        for i in 0..n {
            a[i * 2] = l(i);
            a[i * 2 + 1] = r(i);
        }
        a
    }

    fn mono(n: usize, v: impl Fn(usize) -> f32) -> Vec<f32> {
        stereo(n, &v, &v)
    }

    /// Pushes in random-size chunks (as the decoder would), then EOF.
    fn feed(src: &mut Src, data: &[f32], rand: &mut impl FnMut() -> f64, eof: bool) {
        let frames = data.len() / 2;
        let mut off = 0;
        while off < frames {
            let n = (frames - off).min(1 + (rand() * 5000.0).floor() as usize);
            src.push(&data[off * 2..(off + n) * 2]);
            off += n;
        }
        if eof {
            src.eof();
        }
    }

    fn render(core: &mut Core, frames: usize) -> (Vec<f32>, Vec<f32>) {
        let q = 128;
        let mut ll = vec![0f32; frames];
        let mut rr = vec![0f32; frames];
        let mut l = vec![0f32; q];
        let mut r = vec![0f32; q];
        let mut i = 0;
        while i < frames {
            core.render(&mut l, &mut r);
            let k = q.min(frames - i);
            ll[i..i + k].copy_from_slice(&l[..k]);
            rr[i..i + k].copy_from_slice(&r[..k]);
            i += q;
        }
        (ll, rr)
    }

    fn zero_runs(x: &[f32], from: usize, to: usize) -> usize {
        let (mut runs, mut run) = (0, 0);
        for v in &x[from..to] {
            if v.abs() < 1e-4 {
                run += 1;
                if run == 32 {
                    runs += 1;
                }
            } else {
                run = 0;
            }
        }
        runs
    }

    fn max_delta(x: &[f32], from: usize, to: usize) -> f32 {
        (from + 1..to).map(|i| (x[i] - x[i - 1]).abs()).fold(0.0, f32::max)
    }

    fn count(core: &Core, pred: impl Fn(&CoreEvent) -> bool) -> usize {
        core.sink.events.iter().filter(|e| pred(e)).count()
    }

    fn last_pos(core: &Core) -> Option<CoreEvent> {
        core.sink.events.iter().rev().find(|e| matches!(e, CoreEvent::Pos { .. })).copied()
    }

    #[test]
    fn gapless_joins_one_sine_sample_accurately_at_random_offsets() {
        let mut rand = rng(42);
        let f = 997.0f64;
        let a = 0.5f64;
        let n = (SR as f64 * 0.6).round() as usize;
        let sr = SR as f64;
        let sine = stereo(
            n,
            |i| (a * (2.0 * std::f64::consts::PI * f * i as f64 / sr).sin()) as f32,
            |i| (a * (2.0 * std::f64::consts::PI * f * i as f64 / sr).cos()) as f32,
        );
        let slope = (2.0 * std::f64::consts::PI * f * a / sr) as f32;
        for trial in 0..25 {
            let b = 2000 + (rand() * (n - 4000) as f64).floor() as usize;
            let mut core = setup();
            let mut s1 = load(&mut core, 1);
            feed(&mut s1, &sine[..b * 2], &mut rand, true);
            let mut s2 = next(&mut core, 2, 0);
            feed(&mut s2, &sine[b * 2..], &mut rand, true);
            let (l, r) = render(&mut core, n + 2048);
            let ramp = (SR as f64 * 0.01).round() as usize;
            for i in ramp..n {
                assert!(l[i] == sine[i * 2] && r[i] == sine[i * 2 + 1], "trial {trial} b={b}: mismatch at {i}");
            }
            assert!(max_delta(&l, 0, n) <= slope * 1.0001);
            assert!(max_delta(&r, 0, n) <= slope * 1.0001);
            assert_eq!(zero_runs(&l, 1, n), 0);
            assert!(l[n..].iter().all(|x| *x == 0.0));
            let tr: Vec<_> = core.sink.events.iter().filter(|e| matches!(e, CoreEvent::Transition { .. })).collect();
            assert_eq!(tr, vec![&CoreEvent::Transition { from: 1, to: 2, crossfade: false }]);
            assert_eq!(count(&core, |e| matches!(e, CoreEvent::Stall { .. })), 0);
            assert_eq!(count(&core, |e| *e == CoreEvent::Ended { stream: 2 }), 1);
            assert_eq!(core.played_frames, n as u64);
        }
    }

    #[test]
    fn streams_through_a_small_ring_with_flow_control() {
        let mut rand = rng(7);
        let n = SR as usize * 2;
        let sig = mono(n, |i| (i as f32 * 0.01).sin() * 0.3);
        let mut core = PlayerCore::new(CoreOptions { prebuffer_sec: 0.02, ..CoreOptions::new(SR) }, Rec::default());
        // a 0.1 s ring: the feeder can only push what fits, like a decoder thread blocking
        let (feed_, mut src) = feed_pair((SR as f64 * 0.1) as usize);
        core.command(CoreCmd::Load {
            stream: 1,
            feed: feed_,
            start_frame: 0,
            gain: 1.0,
            duration_frames: None,
            play: true,
            fade_out_frames: 0,
        });
        let mut sent = 0usize;
        let mut pump = |src: &mut Src, sent: &mut usize| {
            while *sent < n {
                let k = (n - *sent).min(1 + (rand() * 3000.0).floor() as usize);
                let (done, _) = src.tx.push_partial_slice(&sig[*sent * 2..(*sent + k) * 2]);
                let pushed = done.len() / 2;
                *sent += pushed;
                src.written += pushed as u64;
                if pushed < k {
                    break;
                }
            }
            if *sent == n && !src.shared.is_eof() {
                src.eof();
            }
        };
        pump(&mut src, &mut sent);
        let total = n + 1024;
        let mut out = vec![0f32; total];
        let mut l = vec![0f32; 128];
        let mut r = vec![0f32; 128];
        let mut i = 0;
        while i < total {
            core.render(&mut l, &mut r);
            let k = 128.min(total - i);
            out[i..i + k].copy_from_slice(&l[..k]);
            i += 128;
            pump(&mut src, &mut sent);
        }
        let ramp = (SR as f64 * 0.01) as usize;
        for i in ramp..n {
            assert_eq!(out[i], sig[i * 2], "mismatch at {i}");
        }
    }

    #[test]
    fn crossfade_is_equal_power_and_starts_n_frames_before_the_end() {
        let mut rand = rng(3);
        let len = SR as usize;
        let xf = (SR as f64 * 0.25).round() as usize;
        let mut core = setup();
        let mut s1 = load(&mut core, 1);
        feed(&mut s1, &stereo(len, |_| 1.0, |_| 0.0), &mut rand, true);
        let mut s2 = next(&mut core, 2, xf as u64);
        feed(&mut s2, &stereo(len, |_| 0.0, |_| 1.0), &mut rand, true);
        let total = len * 2 - xf;
        let (l, r) = render(&mut core, total + 1024);
        let ramp = (SR as f64 * 0.01) as usize;
        let start = len - xf;
        for i in ramp..start {
            assert_eq!(l[i], 1.0);
            assert_eq!(r[i], 0.0);
        }
        for i in start..start + xf {
            let p = l[i] as f64 * l[i] as f64 + r[i] as f64 * r[i] as f64;
            assert!((p - 1.0).abs() < 1e-5, "power {p} at {i}");
        }
        assert!(l[start + 1] > r[start + 1]);
        assert!(r[start + xf - 2] > l[start + xf - 2]);
        for i in start + xf..total {
            assert!(l[i].abs() < 1e-6);
            assert_eq!(r[i], 1.0);
        }
        assert!(r[total..].iter().all(|x| *x == 0.0));
        let tr: Vec<_> = core.sink.events.iter().filter(|e| matches!(e, CoreEvent::Transition { .. })).collect();
        assert_eq!(tr, vec![&CoreEvent::Transition { from: 1, to: 2, crossfade: true }]);
    }

    #[test]
    fn crossfade_uses_the_duration_estimate_before_eof() {
        let mut core = setup();
        let mut s1 = load_ex(&mut core, 1, true, 0, Some(SR as u64), 1.0, 0);
        s1.push(&stereo(SR as usize, |_| 1.0, |_| 0.0));
        let mut s2 = next(&mut core, 2, SR as u64 / 4);
        s2.push(&stereo(SR as usize / 2, |_| 0.0, |_| 1.0));
        render(&mut core, (SR - SR / 4 + 256) as usize);
        assert_eq!(count(&core, |e| matches!(e, CoreEvent::Transition { crossfade: true, .. })), 1);
    }

    #[test]
    fn applies_per_voice_gain() {
        let mut core = setup();
        let mut s1 = load_ex(&mut core, 1, true, 0, None, 0.5, 0);
        s1.push(&mono(SR as usize / 2, |_| 1.0));
        let (l, _) = render(&mut core, SR as usize / 4);
        assert!((l[SR as usize / 8] - 0.5).abs() < 1e-6);
        core.command(CoreCmd::Gain { stream: 1, gain: 0.25 });
        let (l2, _) = render(&mut core, SR as usize / 8);
        assert!((l2[SR as usize / 8 - 1] - 0.25).abs() < 1e-4);
    }

    #[test]
    fn underrun_outputs_silence_stalls_then_resumes_with_a_ramp() {
        let mut core = setup();
        let mut s1 = load(&mut core, 1);
        let half = SR as usize / 2;
        s1.push(&mono(half, |_| 0.5));
        let (a, _) = render(&mut core, SR as usize);
        assert_eq!(a[half - 10], 0.5);
        assert!(a[half..].iter().all(|x| *x == 0.0));
        assert_eq!(count(&core, |e| matches!(e, CoreEvent::Stall { .. })), 1);
        match last_pos(&core) {
            Some(CoreEvent::Pos { buffering, frame, .. }) => {
                assert!(buffering);
                assert_eq!(frame, half as u64);
            }
            other => panic!("{other:?}"),
        }
        s1.push(&mono(half, |_| 0.5));
        let (b, _) = render(&mut core, 2048);
        assert!(b[0] < 0.01);
        assert_eq!(b[1000], 0.5);
        let last_buf = core.sink.events.iter().rev().find(|e| matches!(e, CoreEvent::Buffering { .. })).copied();
        assert_eq!(last_buf, Some(CoreEvent::Buffering { stream: 1, buffering: false }));
    }

    #[test]
    fn seek_ramps_down_swaps_ring_and_drops_stale_samples() {
        let mut rand = rng(11);
        let mut core = setup();
        let mut s1 = load(&mut core, 1);
        feed(&mut s1, &mono(SR as usize, |_| 0.8), &mut rand, false);
        render(&mut core, SR as usize / 5);
        let (feed_new, mut s1b) = feed_pair(SR as usize * 4);
        core.command(CoreCmd::Seek { stream: 1, seq: 1, frame: 30000, feed: feed_new });
        let (ramp, _) = render(&mut core, 1024);
        let ramp_frames = (SR as f64 * 0.01) as usize;
        assert!(ramp[0] > 0.7);
        for i in 1..ramp_frames {
            assert!(ramp[i] <= ramp[i - 1]);
        }
        assert!(ramp[ramp_frames..].iter().all(|x| *x == 0.0));
        // more samples into the old run's ring are never heard
        s1.push(&mono(1000, |_| 0.8));
        let (silent, _) = render(&mut core, 1024);
        assert!(silent.iter().all(|x| *x == 0.0));
        s1b.push(&mono(SR as usize, |_| -0.3));
        let (after, _) = render(&mut core, 2048);
        assert!(after[0].abs() < 0.01);
        assert!((after[1000] + 0.3).abs() < 1e-6);
        core.report();
        match last_pos(&core) {
            Some(CoreEvent::Pos { frame, .. }) => assert_eq!(frame, 30000 + 2048),
            other => panic!("{other:?}"),
        }
        assert_eq!(core.cur.as_ref().unwrap().seq, 1);
        // the old ring went back for freeing off the audio thread
        assert!(core.sink.garbage.iter().any(|g| matches!(g, Garbage::Ring(..))));
    }

    #[test]
    fn pause_resume_ramps_30ms_and_freeze_consumption() {
        let mut core = setup();
        let mut s1 = load(&mut core, 1);
        s1.push(&mono(SR as usize * 2, |_| 1.0));
        render(&mut core, SR as usize / 10);
        core.command(CoreCmd::Pause);
        let (p, _) = render(&mut core, 4096);
        let ramp = (SR as f64 * 0.03) as usize;
        assert!(p[0] > 0.99);
        assert!((p[ramp / 2] - 0.5).abs() < 0.01);
        assert!(p[ramp..].iter().all(|x| *x == 0.0));
        assert_eq!(count(&core, |e| *e == CoreEvent::Paused), 1);
        core.report();
        let f1 = match last_pos(&core) {
            Some(CoreEvent::Pos { frame, .. }) => frame,
            _ => unreachable!(),
        };
        render(&mut core, SR as usize / 10);
        core.report();
        assert!(matches!(last_pos(&core), Some(CoreEvent::Pos { frame, .. }) if frame == f1));
        core.command(CoreCmd::Play);
        let (r, _) = render(&mut core, 4096);
        assert!(r[0] < 0.01);
        assert!((r[ramp / 2] - 0.5).abs() < 0.01);
        assert_eq!(r[ramp + 10], 1.0);
    }

    #[test]
    fn defers_commands_behind_a_pending_ramp() {
        let mut core = setup();
        let mut s1 = load(&mut core, 1);
        s1.push(&mono(SR as usize, |_| 1.0));
        render(&mut core, 4096);
        let _s5 = load(&mut core, 5);
        let _s6 = next(&mut core, 6, 0);
        // still fading the old track out: nothing switched yet
        assert_eq!(core.cur.as_ref().unwrap().id, 1);
        assert!(core.nxt.is_none());
        render(&mut core, 1024);
        assert_eq!(core.cur.as_ref().unwrap().id, 5);
        assert_eq!(core.nxt.as_ref().unwrap().id, 6);
        assert!(core.sink.garbage.iter().any(|g| matches!(g, Garbage::Voice(v) if v.id == 1)));
    }

    #[test]
    fn decoder_error_ends_the_stream_and_moves_on() {
        let mut core = setup();
        let s1 = load(&mut core, 1);
        let mut s2 = next(&mut core, 2, 0);
        // the decoder thread reports an error by finishing the run where it stopped
        s1.eof();
        s2.push(&mono(SR as usize / 2, |_| 0.2));
        let (l, _) = render(&mut core, 4096);
        assert_eq!(count(&core, |e| matches!(e, CoreEvent::Transition { to: 2, .. })), 1);
        assert!((l[2000] - 0.2).abs() < 1e-6);
    }

    #[test]
    fn accepts_stop_and_a_new_load_after_the_queue_ended() {
        let mut core = setup();
        let mut s1 = load(&mut core, 1);
        s1.push(&mono(2000, |_| 0.3));
        s1.eof();
        render(&mut core, 4096);
        assert_eq!(count(&core, |e| matches!(e, CoreEvent::Ended { .. })), 1);
        core.command(CoreCmd::Stop { fade_out_frames: 0 });
        let mut s2 = load(&mut core, 2);
        s2.push(&mono(SR as usize, |_| 0.4));
        let (l, _) = render(&mut core, 8192);
        assert_eq!(core.cur.as_ref().unwrap().id, 2);
        assert!((l[8000] - 0.4).abs() < 1e-6);
    }

    fn playing() -> (Core, Src) {
        let mut core = setup();
        let mut s1 = load(&mut core, 1);
        s1.push(&mono(SR as usize * 2, |_| 1.0));
        render(&mut core, SR as usize / 10);
        (core, s1)
    }

    #[test]
    fn ramps_command_sets_the_pause_ramp() {
        let (mut core, _s) = playing();
        let frames = (SR as f64 * 0.12).round() as usize;
        core.command(CoreCmd::Ramps { pause_frames: frames as u64 });
        core.command(CoreCmd::Pause);
        let (p, _) = render(&mut core, 8192);
        assert!((p[frames / 2] - 0.5).abs() < 0.01);
        assert!(p[(SR as f64 * 0.03) as usize] > 0.7);
        assert!(p[frames..].iter().all(|x| *x == 0.0));
        assert_eq!(count(&core, |e| *e == CoreEvent::Paused), 1);
        core.command(CoreCmd::Play);
        let (r, _) = render(&mut core, 8192);
        assert!((r[frames / 2] - 0.5).abs() < 0.01);
        assert_eq!(r[frames + 10], 1.0);
    }

    #[test]
    fn load_with_fade_out_fades_the_old_track_first() {
        let frames = (SR as f64 * 0.1).round() as usize;
        let (mut core, _s) = playing();
        let mut s2 = load_ex(&mut core, 2, true, 0, None, 1.0, frames as u64);
        let (out, _) = render(&mut core, 2048);
        assert!((out[1024] - (1.0 - 1024.0 / frames as f32)).abs() < 0.01);
        assert_eq!(core.cur.as_ref().unwrap().id, 1);
        let (rest, _) = render(&mut core, frames);
        assert_eq!(core.cur.as_ref().unwrap().id, 2);
        assert_eq!(rest[frames - 2048 - 1], 0.0);
        s2.push(&mono(SR as usize, |_| 0.5));
        let (after, _) = render(&mut core, 4096);
        assert!((after[4000] - 0.5).abs() < 1e-6);
    }

    #[test]
    fn plain_load_switches_after_the_10ms_ramp() {
        let (mut core, _s) = playing();
        let _s2 = load(&mut core, 2);
        render(&mut core, 256);
        assert_eq!(core.cur.as_ref().unwrap().id, 1);
        render(&mut core, (SR as f64 * 0.01) as usize);
        assert_eq!(core.cur.as_ref().unwrap().id, 2);
    }

    #[test]
    fn stop_with_fade_ramps_then_pauses_short_values_keep_10ms() {
        let (mut core, _s) = playing();
        let frames = (SR as f64 * 0.2).round() as usize;
        core.command(CoreCmd::Stop { fade_out_frames: frames as u64 });
        let (out, _) = render(&mut core, frames + 1024);
        assert!((out[frames / 2] - 0.5).abs() < 0.01);
        assert_eq!(out[frames + 512], 0.0);
        assert_eq!(count(&core, |e| *e == CoreEvent::Paused), 1);

        let (mut core, _s) = playing();
        core.command(CoreCmd::Stop { fade_out_frames: 10 });
        let (o, _) = render(&mut core, 1024);
        assert!((o[(SR as f64 * 0.005).round() as usize] - 0.5).abs() < 0.01);
        assert_eq!(o[(SR as f64 * 0.01).round() as usize + 1], 0.0);
    }

    #[test]
    fn seek_for_a_stream_that_is_no_longer_current_is_dropped() {
        let (mut core, _s) = playing();
        let (feed_new, _src) = feed_pair(1024);
        core.command(CoreCmd::Seek { stream: 99, seq: 1, frame: 100, feed: feed_new });
        render(&mut core, 2048);
        assert_eq!(core.cur.as_ref().unwrap().seq, 0);
        assert!(core.cur.as_ref().unwrap().pos > 100);
    }
}
