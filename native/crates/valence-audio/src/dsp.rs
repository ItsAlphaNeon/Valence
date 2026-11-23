//! Output DSP chain (port of `src/renderer/audio/graph.ts`):
//! engine -> preamp -> 10-band peaking EQ -> (limiter) -> fader -> channels (mono mix, balance)
//! -> master volume -> device.
//!
//! Everything here runs on the audio thread: no allocation, no locks. Parameter changes glide
//! like Web Audio's `setTargetAtTime(v, t, 0.015)` so nothing clicks. When a stage sits at
//! unity it passes samples through untouched, so the chain is bit-exact at default settings
//! (the gapless tests rely on that).

use crate::policy::{balance_gains, clamp, db_to_gain};
use crate::types::{EqPreset, EqState};

pub const EQ_FREQS: [f64; 10] = [31.0, 62.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0];
pub const EQ_Q: f64 = 1.41;
pub const EQ_MAX_DB: f32 = 12.0;

/// Gains (dB) of each named preset.
pub fn eq_preset_gains(p: EqPreset) -> Option<[f32; 10]> {
    Some(match p {
        EqPreset::Flat => [0.0; 10],
        EqPreset::BassBoost => [6.0, 5.0, 4.0, 2.5, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        EqPreset::TrebleBoost => [0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 2.5, 4.0, 5.0, 6.0],
        EqPreset::Vocal => [-2.0, -3.0, -3.0, 1.0, 3.5, 3.5, 3.0, 1.5, 0.0, -1.5],
        EqPreset::Loudness => [6.0, 4.0, 0.0, 0.0, -2.0, 0.0, -1.0, -5.0, 5.0, 1.0],
        EqPreset::Electronic => [4.0, 3.5, 1.0, 0.0, -2.0, 2.0, 1.0, 1.0, 4.0, 5.0],
        EqPreset::Rock => [5.0, 4.0, 3.0, 1.5, -0.5, -1.0, 0.5, 2.5, 3.5, 4.5],
        EqPreset::Acoustic => [4.5, 4.5, 3.5, 1.0, 1.5, 1.5, 3.0, 3.5, 3.0, 1.5],
        EqPreset::Custom => return None,
    })
}

/// Clamps gains into ±12 dB (the TS `normalizeEq`; a wrong-length list keeps `base`'s gains).
pub fn normalize_eq(enabled: Option<bool>, preset: Option<EqPreset>, gains: Option<&[f32]>, base: &EqState) -> EqState {
    let gains = match gains {
        Some(g) if g.len() == 10 => {
            let mut out = [0f32; 10];
            for (o, v) in out.iter_mut().zip(g) {
                *o = if v.is_finite() { v.clamp(-EQ_MAX_DB, EQ_MAX_DB) } else { 0.0 };
            }
            out
        }
        _ => base.gains,
    };
    EqState { enabled: enabled.unwrap_or(base.enabled), preset: preset.unwrap_or(base.preset), gains }
}

/// The limiter is engaged whenever the chain can add gain.
pub fn needs_limiter(eq: &EqState, preamp_db: f32) -> bool {
    preamp_db > 0.0 || (eq.enabled && eq.gains.iter().any(|g| *g > 0.0))
}

/// Parameter changes for the chain, sent to the audio thread.
// Kept inline (no Box) on purpose: a boxed payload would be freed on the audio thread.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, Copy)]
pub enum DspCmd {
    Preamp(f32),
    Eq(EqState),
    /// Linear master gain (volume curve and mute already applied).
    Master(f32),
    Mono(bool),
    Balance(f32),
    Fader(FaderCmd),
}

/// Up to this many breakpoints in one fader plan (the sleep fade needs 26).
pub const FADER_MAX_POINTS: usize = 32;

/// Sleep-timer fader automation (Web Audio `linearRampToValueAtTime` semantics).
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, Copy)]
pub enum FaderCmd {
    /// Jump to a value now.
    Set(f32),
    /// Hold the current value, then follow linear ramps to `(at_frames_from_now, gain)` points.
    Plan { points: [(u64, f32); FADER_MAX_POINTS], len: usize },
}

impl FaderCmd {
    /// A single linear ramp from the current value to `to` over `frames`.
    pub fn ramp(to: f32, frames: u64) -> Self {
        let mut points = [(0u64, 0f32); FADER_MAX_POINTS];
        points[0] = (frames.max(1), to);
        FaderCmd::Plan { points, len: 1 }
    }
}

/// One-pole glide toward a target (`setTargetAtTime` with a 15 ms time constant).
#[derive(Debug, Clone, Copy)]
struct Smoothed {
    value: f64,
    target: f64,
    k: f64,
}

impl Smoothed {
    fn new(v: f64, k: f64) -> Self {
        Self { value: v, target: v, k }
    }
    #[inline]
    fn settled(&self) -> bool {
        self.value == self.target
    }
    #[inline]
    fn tick(&mut self) -> f64 {
        if self.value != self.target {
            let d = self.target - self.value;
            self.value = if d.abs() < 1e-7 { self.target } else { self.value + d * self.k };
        }
        self.value
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct BiquadState {
    x1: f64,
    x2: f64,
    y1: f64,
    y2: f64,
}

/// Peaking EQ band (RBJ cookbook, as Web Audio's BiquadFilterNode 'peaking').
struct Band {
    freq: f64,
    gain_db: Smoothed,
    /// The dB value the coefficients were computed for.
    coef_db: f64,
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    st: [BiquadState; 2],
}

impl Band {
    fn new(freq: f64, k: f64) -> Self {
        Self {
            freq,
            gain_db: Smoothed::new(0.0, k),
            coef_db: f64::NAN,
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            st: [BiquadState::default(); 2],
        }
    }

    fn update_coefs(&mut self, rate: f64) {
        let db = self.gain_db.value;
        if db == self.coef_db {
            return;
        }
        self.coef_db = db;
        let f = self.freq.min(rate * 0.49);
        let a = 10f64.powf(db / 40.0);
        let w0 = 2.0 * std::f64::consts::PI * f / rate;
        let alpha = w0.sin() / (2.0 * EQ_Q);
        let cos = w0.cos();
        let a0 = 1.0 + alpha / a;
        self.b0 = (1.0 + alpha * a) / a0;
        self.b1 = (-2.0 * cos) / a0;
        self.b2 = (1.0 - alpha * a) / a0;
        self.a1 = (-2.0 * cos) / a0;
        self.a2 = (1.0 - alpha / a) / a0;
    }

    /// Bypassed: exactly 0 dB with nothing left to glide.
    #[inline]
    fn bypassed(&self) -> bool {
        self.gain_db.value == 0.0 && self.gain_db.settled()
    }

    #[inline]
    fn process(&mut self, ch: usize, x: f64) -> f64 {
        let s = &mut self.st[ch];
        let y = self.b0 * x + self.b1 * s.x1 + self.b2 * s.x2 - self.a1 * s.y1 - self.a2 * s.y2;
        s.x2 = s.x1;
        s.x1 = x;
        s.y2 = s.y1;
        s.y1 = y;
        y
    }

    /// Keeps the delay line current while bypassed (an identity filter has y = x), so turning
    /// the band on later doesn't start from stale state.
    #[inline]
    fn pass(&mut self, ch: usize, x: f64) {
        let s = &mut self.st[ch];
        s.x2 = s.x1;
        s.x1 = x;
        s.y2 = s.y1;
        s.y1 = x;
    }
}

/// Peak limiter standing in for the TS DynamicsCompressorNode (threshold -1 dBFS, hard knee,
/// ratio 20, attack 3 ms, release 250 ms). Stereo-linked, no makeup gain.
struct Limiter {
    engaged: bool,
    /// Current gain reduction in dB (>= 0).
    gr: f64,
    attack: f64,
    release: f64,
}

const LIMIT_THRESHOLD_DB: f64 = -1.0;
const LIMIT_RATIO: f64 = 20.0;

impl Limiter {
    fn new(rate: f64) -> Self {
        Self { engaged: false, gr: 0.0, attack: 1.0 - (-1.0 / (0.003 * rate)).exp(), release: 1.0 - (-1.0 / (0.25 * rate)).exp() }
    }

    #[inline]
    fn active(&self) -> bool {
        self.engaged || self.gr > 0.0
    }

    #[inline]
    fn gain(&mut self, l: f64, r: f64) -> f64 {
        let peak = l.abs().max(r.abs());
        let target = if self.engaged && peak > 0.0 {
            let over = 20.0 * peak.log10() - LIMIT_THRESHOLD_DB;
            if over > 0.0 { over * (1.0 - 1.0 / LIMIT_RATIO) } else { 0.0 }
        } else {
            0.0
        };
        let k = if target > self.gr { self.attack } else { self.release };
        self.gr += (target - self.gr) * k;
        if !self.engaged && self.gr < 1e-6 {
            self.gr = 0.0;
        }
        db_to_gain(-self.gr)
    }
}

/// The sleep-timer fader: linear segments toward breakpoints.
struct Fader {
    value: f64,
    points: [(u64, f32); FADER_MAX_POINTS],
    len: usize,
    next: usize,
    /// Frames since the plan started.
    clock: u64,
    /// Value and frame where the current segment started.
    seg_from: f64,
    seg_start: u64,
}

impl Fader {
    fn new() -> Self {
        Self { value: 1.0, points: [(0, 0.0); FADER_MAX_POINTS], len: 0, next: 0, clock: 0, seg_from: 1.0, seg_start: 0 }
    }

    fn apply(&mut self, c: FaderCmd) {
        match c {
            FaderCmd::Set(v) => {
                self.value = v as f64;
                self.len = 0;
                self.next = 0;
            }
            FaderCmd::Plan { points, len } => {
                self.points = points;
                self.len = len.min(FADER_MAX_POINTS);
                self.next = 0;
                self.clock = 0;
                self.seg_from = self.value;
                self.seg_start = 0;
            }
        }
    }

    #[inline]
    fn idle(&self) -> bool {
        self.next >= self.len
    }

    #[inline]
    fn tick(&mut self) -> f64 {
        while self.next < self.len {
            let (at, to) = self.points[self.next];
            if self.clock >= at {
                // reached this breakpoint: start the next segment from it
                self.value = to as f64;
                self.seg_from = self.value;
                self.seg_start = at;
                self.next += 1;
                continue;
            }
            let span = (at - self.seg_start).max(1) as f64;
            let t = (self.clock - self.seg_start) as f64 / span;
            self.value = self.seg_from + (to as f64 - self.seg_from) * t;
            break;
        }
        self.clock += 1;
        self.value
    }
}

/// The whole chain for one stereo stream.
pub struct Graph {
    rate: f64,
    force_mute: bool,
    preamp: Smoothed,
    bands: [Band; 10],
    eq: EqState,
    preamp_db: f32,
    limiter: Limiter,
    fader: Fader,
    stereo: Smoothed,
    mono: Smoothed,
    left: Smoothed,
    right: Smoothed,
    master: Smoothed,
    /// Frames between EQ coefficient refreshes while a band glides.
    coef_block: usize,
}

impl Graph {
    pub fn new(rate: u32, force_mute: bool) -> Self {
        let rate = rate as f64;
        let k = 1.0 - (-1.0 / (0.015 * rate)).exp();
        let bands = EQ_FREQS.map(|f| Band::new(f, k));
        Self {
            rate,
            force_mute,
            preamp: Smoothed::new(1.0, k),
            bands,
            eq: EqState::default(),
            preamp_db: 0.0,
            limiter: Limiter::new(rate),
            fader: Fader::new(),
            stereo: Smoothed::new(1.0, k),
            mono: Smoothed::new(0.0, k),
            left: Smoothed::new(1.0, k),
            right: Smoothed::new(1.0, k),
            // the master starts silent and glides up, like the TS graph
            master: Smoothed::new(0.0, k),
            coef_block: 32,
        }
    }

    pub fn fader_value(&self) -> f64 {
        self.fader.value
    }

    pub fn limiter_engaged(&self) -> bool {
        self.limiter.engaged
    }

    pub fn apply(&mut self, c: DspCmd) {
        match c {
            DspCmd::Preamp(db) => {
                self.preamp_db = db.clamp(-12.0, 12.0);
                self.preamp.target = db_to_gain(self.preamp_db as f64);
                self.update_limiter();
            }
            DspCmd::Eq(eq) => {
                self.eq = eq;
                for (b, g) in self.bands.iter_mut().zip(eq.gains) {
                    b.gain_db.target = if eq.enabled { clamp(g as f64, -12.0, 12.0) } else { 0.0 };
                }
                self.update_limiter();
            }
            DspCmd::Master(g) => self.master.target = if self.force_mute { 0.0 } else { g.max(0.0) as f64 },
            DspCmd::Mono(on) => {
                self.stereo.target = if on { 0.0 } else { 1.0 };
                self.mono.target = if on { 1.0 } else { 0.0 };
            }
            DspCmd::Balance(b) => {
                let [l, r] = balance_gains(b as f64);
                self.left.target = l;
                self.right.target = r;
            }
            DspCmd::Fader(f) => self.fader.apply(f),
        }
    }

    fn update_limiter(&mut self) {
        self.limiter.engaged = needs_limiter(&self.eq, self.preamp_db);
    }

    /// Processes `l`/`r` in place.
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        let n = l.len().min(r.len());
        let mut i = 0;
        while i < n {
            let end = (i + self.coef_block).min(n);
            // EQ gains glide per small block; coefficients follow.
            for b in &mut self.bands {
                if !b.gain_db.settled() {
                    for _ in i..end {
                        b.gain_db.tick();
                    }
                    let rate = self.rate;
                    b.update_coefs(rate);
                } else if !b.bypassed() {
                    let rate = self.rate;
                    b.update_coefs(rate);
                }
            }
            for k in i..end {
                let mut x = [l[k] as f64, r[k] as f64];
                let pre = self.preamp.tick();
                if pre != 1.0 {
                    x[0] *= pre;
                    x[1] *= pre;
                }
                for b in &mut self.bands {
                    if b.bypassed() {
                        b.pass(0, x[0]);
                        b.pass(1, x[1]);
                    } else {
                        x[0] = b.process(0, x[0]);
                        x[1] = b.process(1, x[1]);
                    }
                }
                if self.limiter.active() {
                    let g = self.limiter.gain(x[0], x[1]);
                    x[0] *= g;
                    x[1] *= g;
                }
                if !self.fader.idle() || self.fader.value != 1.0 {
                    let f = self.fader.tick();
                    x[0] *= f;
                    x[1] *= f;
                }
                let st = self.stereo.tick();
                let mo = self.mono.tick();
                if mo != 0.0 || st != 1.0 {
                    let m = (x[0] + x[1]) * 0.5;
                    x[0] = x[0] * st + m * mo;
                    x[1] = x[1] * st + m * mo;
                }
                let gl = self.left.tick();
                let gr = self.right.tick();
                let master = self.master.tick();
                l[k] = (x[0] * gl * master) as f32;
                r[k] = (x[1] * gr * master) as f32;
            }
            i = end;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settle(g: &mut Graph) {
        let mut l = vec![0f32; 48000];
        let mut r = vec![0f32; 48000];
        g.process(&mut l, &mut r);
    }

    #[test]
    fn unity_chain_is_bit_exact() {
        let mut g = Graph::new(48000, false);
        g.apply(DspCmd::Master(1.0));
        settle(&mut g);
        let src: Vec<f32> = (0..4800).map(|i| (i as f32 * 0.013).sin() * 0.7).collect();
        let mut l = src.clone();
        let mut r = src.clone();
        g.process(&mut l, &mut r);
        assert_eq!(l, src);
        assert_eq!(r, src);
    }

    #[test]
    fn force_mute_renders_silence() {
        let mut g = Graph::new(48000, true);
        g.apply(DspCmd::Master(1.0));
        let mut l = vec![0.5f32; 4800];
        let mut r = vec![0.5f32; 4800];
        g.process(&mut l, &mut r);
        assert!(l.iter().chain(r.iter()).all(|x| *x == 0.0));
    }

    #[test]
    fn eq_band_boosts_its_frequency() {
        let rate = 48000.0;
        let mut g = Graph::new(48000, false);
        g.apply(DspCmd::Master(1.0));
        let mut gains = [0f32; 10];
        gains[5] = 6.0; // 1 kHz
        g.apply(DspCmd::Eq(EqState { enabled: true, preset: EqPreset::Custom, gains }));
        settle(&mut g);
        let n = 48000;
        let mut l: Vec<f32> = (0..n).map(|i| (2.0 * std::f64::consts::PI * 1000.0 * i as f64 / rate).sin() as f32 * 0.25).collect();
        let mut r = l.clone();
        g.process(&mut l, &mut r);
        let peak = l[n / 2..].iter().fold(0f32, |m, x| m.max(x.abs()));
        // +6 dB on a 0.25 sine is ~0.5
        assert!((peak - 0.25 * db_to_gain(6.0) as f32).abs() < 0.01, "peak {peak}");
    }

    #[test]
    fn limiter_holds_boosted_peaks_near_threshold() {
        let mut g = Graph::new(48000, false);
        g.apply(DspCmd::Master(1.0));
        g.apply(DspCmd::Preamp(12.0));
        assert!(g.limiter_engaged());
        settle(&mut g);
        let mut l: Vec<f32> = (0..48000).map(|i| (i as f32 * 0.05).sin() * 0.9).collect();
        let mut r = l.clone();
        g.process(&mut l, &mut r);
        let peak = l[24000..].iter().fold(0f32, |m, x| m.max(x.abs()));
        // 0.9 * 4 (+12 dB) would be 3.6; the limiter brings it back near 0 dBFS
        assert!(peak < 1.2, "peak {peak}");
    }

    #[test]
    fn mono_and_balance() {
        let mut g = Graph::new(48000, false);
        g.apply(DspCmd::Master(1.0));
        g.apply(DspCmd::Mono(true));
        g.apply(DspCmd::Balance(0.5));
        settle(&mut g);
        let mut l = vec![1f32; 100];
        let mut r = vec![0f32; 100];
        g.process(&mut l, &mut r);
        assert!((l[99] - 0.25).abs() < 1e-4, "{}", l[99]);
        assert!((r[99] - 0.5).abs() < 1e-4, "{}", r[99]);
    }

    #[test]
    fn fader_follows_linear_plan() {
        let mut g = Graph::new(1000, false);
        g.apply(DspCmd::Master(1.0));
        settle(&mut g);
        let mut points = [(0u64, 0f32); FADER_MAX_POINTS];
        points[0] = (100, 1.0);
        points[1] = (200, 0.0);
        g.apply(DspCmd::Fader(FaderCmd::Plan { points, len: 2 }));
        let mut l = vec![1f32; 300];
        let mut r = vec![1f32; 300];
        g.process(&mut l, &mut r);
        assert!((l[50] - 1.0).abs() < 1e-6);
        assert!((l[150] - 0.5).abs() < 0.02, "{}", l[150]);
        assert_eq!(l[250], 0.0);
        g.apply(DspCmd::Fader(FaderCmd::Set(1.0)));
        let mut l = vec![1f32; 10];
        let mut r = vec![1f32; 10];
        g.process(&mut l, &mut r);
        assert_eq!(l[0], 1.0);
    }
}
