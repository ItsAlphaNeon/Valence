//! Gapless handoff and seek accuracy through the real engine: decoder threads, rings, render
//! core and DSP graph, pumped by hand instead of a sound card (no audible output).

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use valence_audio::decode::{DecodeMsg, decode_to_vec};
use valence_audio::dsp::DspCmd;
use valence_audio::engine::{Engine, EngineEvent, LoadOptions, NextOptions};
use valence_audio::output::Renderer;

const SR: u32 = 48000;
const BLOCK: usize = 480;

struct Rig {
    engine: Engine,
    renderer: Renderer,
    msgs: mpsc::Receiver<(u64, u32, u32, DecodeMsg)>,
    events: Vec<EngineEvent>,
    l: Vec<f32>,
    r: Vec<f32>,
}

impl Rig {
    fn new(ff: &Path) -> Rig {
        Self::at_rate(ff, SR)
    }

    fn at_rate(ff: &Path, rate: u32) -> Rig {
        let (tx, rx) = mpsc::channel();
        let notify = Arc::new(move |e, s, r, m| {
            let _ = tx.send((e, s, r, m));
        });
        let (mut engine, mut renderer) = Engine::manual(rate, false, Some(ff.to_path_buf()), notify);
        // unity master, settled, so the chain is bit-exact
        engine.dsp(DspCmd::Master(1.0));
        let mut l = vec![0f32; SR as usize];
        let mut r = vec![0f32; SR as usize];
        renderer.render_stereo(&mut l, &mut r);
        Rig { engine, renderer, msgs: rx, events: Vec::new(), l: Vec::new(), r: Vec::new() }
    }

    fn pump_events(&mut self) {
        while let Ok((e, s, r, m)) = self.msgs.try_recv() {
            let ev = self.engine.on_decoder(e, s, r, m);
            self.events.extend(ev);
        }
        let ev = self.engine.poll();
        self.events.extend(ev);
    }

    /// Renders one block once the decoders can feed it without an underrun.
    fn step(&mut self) {
        let t0 = Instant::now();
        while !self.renderer.ready_for(BLOCK) {
            self.pump_events();
            assert!(t0.elapsed() < Duration::from_secs(20), "decoder starved the test pump");
            std::thread::sleep(Duration::from_millis(1));
        }
        let mut l = [0f32; BLOCK];
        let mut r = [0f32; BLOCK];
        self.renderer.render_stereo(&mut l, &mut r);
        self.l.extend_from_slice(&l);
        self.r.extend_from_slice(&r);
        self.pump_events();
    }

    fn run_until_ended(&mut self, max_frames: usize) {
        while !self.events.iter().any(|e| matches!(e, EngineEvent::Ended { .. })) {
            self.step();
            assert!(self.l.len() < max_frames, "never ended");
        }
    }

    fn render_frames(&mut self, n: usize) {
        let target = self.l.len() + n;
        while self.l.len() < target {
            self.step();
        }
    }
}

fn split(ff: &Path, dir: &Path, full: &Path, at: u64, codec: &[&str], ext: &str) -> (PathBuf, PathBuf) {
    let a = common::cut(ff, full, &dir.join(format!("a.{ext}")), 0, Some(at), codec);
    let b = common::cut(ff, full, &dir.join(format!("b.{ext}")), at, None, codec);
    (a, b)
}

fn interleave_check(rig: &Rig, reference: &[f32], from: usize, to: usize) {
    for i in from..to {
        assert!(
            rig.l[i] == reference[i * 2] && rig.r[i] == reference[i * 2 + 1],
            "mismatch at frame {i}: {} vs {}",
            rig.l[i],
            reference[i * 2]
        );
    }
}

#[test]
fn gapless_handoff_is_sample_exact_at_the_device_rate() {
    let ff = need_ffmpeg!();
    let dir = tempfile::tempdir().unwrap();
    let full = common::gen_continuous(&ff, &dir.path().join("full.flac"), 4.0);
    let reference = decode_to_vec(&full, SR, 0.0, None).unwrap();
    assert_eq!(reference.len() / 2, 4 * SR as usize);
    // an odd split point, so no block or packet boundary lines up with it
    let at = 100_003u64;
    let (a, b) = split(&ff, dir.path(), &full, at, &["-c:a", "flac", "-sample_fmt", "s16"], "flac");
    let ia = common::item(1, &a, 2083);
    let ib = common::item(2, &b, 1917);
    let mut rig = Rig::new(&ff);
    rig.engine.load(&ia, LoadOptions { start_ms: 0.0, autoplay: true, gain: 1.0, fade_out_ms: 0.0 });
    rig.engine.set_next(Some(&ib), NextOptions { gain: 1.0, crossfade_sec: 0.0 });
    rig.run_until_ended(SR as usize * 6);
    let total = reference.len() / 2;
    // after the 10 ms start ramp the output is the original, untouched, across the boundary
    interleave_check(&rig, &reference, 480, total);
    assert!(rig.l[total..].iter().all(|x| *x == 0.0));
    let transitions: Vec<_> = rig
        .events
        .iter()
        .filter_map(|e| if let EngineEvent::Transition { item, crossfade } = e { Some((item.id(), *crossfade)) } else { None })
        .collect();
    assert_eq!(transitions, vec![(2, false)]);
}

#[test]
fn gapless_handoff_with_resampling_leaves_no_gap() {
    let ff = need_ffmpeg!();
    let dir = tempfile::tempdir().unwrap();
    let full48 = common::gen_continuous(&ff, &dir.path().join("full48.flac"), 4.0);
    let full = common::cut(&ff, &full48, &dir.path().join("full.flac"), 0, None, &["-c:a", "flac", "-sample_fmt", "s16", "-ar", "44100"]);
    let reference = decode_to_vec(&full, SR, 0.0, None).unwrap();
    let at = 91_237u64; // at 44.1 kHz
    let (a, b) = split(&ff, dir.path(), &full, at, &["-c:a", "flac", "-sample_fmt", "s16"], "flac");
    let mut rig = Rig::new(&ff);
    rig.engine.load(&common::item(1, &a, 2069), LoadOptions { start_ms: 0.0, autoplay: true, gain: 1.0, fade_out_ms: 0.0 });
    rig.engine.set_next(Some(&common::item(2, &b, 1931)), NextOptions { gain: 1.0, crossfade_sec: 0.0 });
    rig.run_until_ended(SR as usize * 6);
    let total = reference.len() / 2;
    let boundary = (at as f64 * SR as f64 / 44100.0).round() as usize;
    assert!((rig.l.len() as i64 - total as i64).abs() <= BLOCK as i64 + 2, "length {} vs {total}", rig.l.len());
    let window = &rig.l[boundary - 2400..boundary + 2400];
    assert!(common::longest_zero_run(window, 1e-3) < 4, "a gap at the boundary");
    // Each track is resampled on its own, so the resampler's edges differ slightly from
    // resampling the whole file; away from the boundary the two agree closely.
    let mut worst = 0f32;
    let mut worst_far = 0f32;
    for i in 480..total.min(rig.l.len()) {
        let d = (rig.l[i] - reference[i * 2]).abs();
        if i.abs_diff(boundary) < 2400 {
            worst = worst.max(d);
        } else {
            worst_far = worst_far.max(d);
        }
    }
    eprintln!("resampled handoff: max error {worst:.5} near the boundary, {worst_far:.6} elsewhere");
    // Each track is resampled on its own, but with its neighbour's audio as resampler context, so
    // the junction is as clean as the rest of the track (per-track resampling against silence,
    // as ffmpeg -ar did in the TS, rang up to ~0.2 here).
    assert!(worst < 0.04, "boundary error {worst}");
    // and the second track sits within a sample of where a whole-file resample puts it
    assert!(worst_far < 0.04, "error away from the boundary {worst_far}");
}

#[test]
fn gapless_mp3_album_leaves_no_gap() {
    let ff = need_ffmpeg!();
    let dir = tempfile::tempdir().unwrap();
    let full48 = common::gen_continuous(&ff, &dir.path().join("full48.flac"), 4.0);
    let wav = common::cut(&ff, &full48, &dir.path().join("full.wav"), 0, None, &["-c:a", "pcm_s16le", "-ar", "44100"]);
    let at = 88_200u64;
    let (a, b) = split(&ff, dir.path(), &wav, at, &["-c:a", "libmp3lame", "-b:a", "320k"], "mp3");
    let mut rig = Rig::new(&ff);
    rig.engine.load(&common::item(1, &a, 2000), LoadOptions { start_ms: 0.0, autoplay: true, gain: 1.0, fade_out_ms: 0.0 });
    rig.engine.set_next(Some(&common::item(2, &b, 2000)), NextOptions { gain: 1.0, crossfade_sec: 0.0 });
    rig.run_until_ended(SR as usize * 6);
    let boundary = SR as usize * 2;
    let window = &rig.l[boundary - 4800..boundary + 4800];
    assert!(common::longest_zero_run(window, 1e-3) < 4, "a gap at the boundary");
    // the signal's own steepest step is 2*pi*997*0.5/48000 ~ 0.065; a gap or a jump would be far larger
    let md = common::max_delta(window);
    eprintln!("mp3 handoff: max step {md:.4}");
    assert!(md < 0.12, "discontinuity {md}");
    assert!((rig.l.len() as i64 - 4 * SR as i64).abs() < 2 * 1152 + BLOCK as i64, "length {}", rig.l.len());
}

/// Index in `out` where `reference[at..at + n]` (interleaved) starts matching exactly.
fn find_exact(out_l: &[f32], out_r: &[f32], reference: &[f32], at: usize, from: usize, to: usize, n: usize) -> Option<usize> {
    (from..to).find(|&j| {
        (0..n).all(|k| j + k < out_l.len() && out_l[j + k] == reference[(at + k) * 2] && out_r[j + k] == reference[(at + k) * 2 + 1])
    })
}

#[test]
fn starts_and_seeks_sample_accurately() {
    let ff = need_ffmpeg!();
    let dir = tempfile::tempdir().unwrap();
    let full = common::gen_continuous(&ff, &dir.path().join("full.flac"), 6.0);
    let reference = decode_to_vec(&full, SR, 0.0, None).unwrap();
    let item = common::item(1, &full, 6000);
    let mut rig = Rig::new(&ff);
    // start mid-file (resume after restart)
    rig.engine.load(&item, LoadOptions { start_ms: 1250.0, autoplay: true, gain: 1.0, fade_out_ms: 0.0 });
    rig.render_frames(SR as usize / 2);
    let start = 60_000usize;
    for i in 480..SR as usize / 2 {
        assert!(rig.l[i] == reference[(start + i) * 2], "start mismatch at {i}");
    }
    // seek while playing: after the ramp out and back in, the exact sample at 3.000 s
    let seek_at = rig.l.len();
    rig.engine.seek(3000.0);
    rig.render_frames(SR as usize / 2);
    let target = 3 * SR as usize + 480;
    let j = find_exact(&rig.l, &rig.r, &reference, target, seek_at, seek_at + 4000, 2000).expect("seek target never appeared");
    assert!(j <= seek_at + 960 + BLOCK, "seek landed late: {}", j - seek_at);
    // and the position report agrees with the sample clock
    let pos = rig.engine.precise_position_ms();
    let expected = 3000.0 + (rig.l.len() - j + 480) as f64 * 1000.0 / SR as f64;
    assert!((pos - expected).abs() < 1.0, "position {pos} vs {expected}");
}

#[test]
fn crossfades_between_unrelated_tracks() {
    let ff = need_ffmpeg!();
    let dir = tempfile::tempdir().unwrap();
    let a = common::gen_tone(&ff, &dir.path().join("a.flac"), common::Fmt::Flac48, 3.0, 440.0);
    let b = common::gen_tone(&ff, &dir.path().join("b.flac"), common::Fmt::Flac48, 3.0, 660.0);
    let mut rig = Rig::new(&ff);
    rig.engine.load(&common::item(1, &a, 3000), LoadOptions { start_ms: 0.0, autoplay: true, gain: 1.0, fade_out_ms: 0.0 });
    rig.engine.set_next(Some(&common::item(2, &b, 3000)), NextOptions { gain: 1.0, crossfade_sec: 1.0 });
    rig.run_until_ended(SR as usize * 8);
    // 3 s + 3 s overlapping by 1 s
    assert!((rig.l.len() as i64 - 5 * SR as i64).abs() <= BLOCK as i64 * 2, "length {}", rig.l.len());
    assert!(rig.events.iter().any(|e| matches!(e, EngineEvent::Transition { crossfade: true, .. })));
    assert!(common::longest_zero_run(&rig.l[480..SR as usize * 5 - 480], 1e-4) < 8);
}

#[test]
fn mp3_seeks_are_exact_at_the_file_rate_and_within_a_sample_when_resampled() {
    let ff = need_ffmpeg!();
    let dir = tempfile::tempdir().unwrap();
    // pink noise: a seek that's off by even one sample shows up as a clear correlation lag
    let noise = dir.path().join("noise.flac");
    common::run(
        &ff,
        &[
            "-f",
            "lavfi",
            "-i",
            "anoisesrc=color=pink:seed=42:amplitude=0.3:r=48000:d=6",
            "-ac",
            "2",
            "-c:a",
            "flac",
            "-sample_fmt",
            "s16",
            &noise.to_string_lossy(),
        ],
    );
    let mp3 = common::cut(&ff, &noise, &dir.path().join("a.mp3"), 0, None, &["-c:a", "libmp3lame", "-b:a", "320k", "-ar", "44100"]);
    for rate in [44100u32, 48000] {
        let reference = common::left(&decode_to_vec(&mp3, rate, 0.0, None).unwrap());
        for ms in [700.0, 2345.0, 4999.0] {
            let mut rig = Rig::at_rate(&ff, rate);
            rig.engine.load(&common::item(1, &mp3, 6000), LoadOptions { start_ms: ms, autoplay: true, gain: 1.0, fade_out_ms: 0.0 });
            rig.render_frames(rate as usize / 4);
            let at = (ms / 1000.0 * rate as f64).round() as usize;
            let shifted = &reference[at..];
            let lag = common::best_lag(&rig.l, shifted, 2000, 4000, 200);
            if rate == 44100 {
                assert_eq!(lag, 0, "seek to {ms} ms is off by {lag} frames");
                assert!((2000..6000).all(|i| rig.l[i] == shifted[i]), "seek to {ms} ms is not sample-exact");
            } else {
                // a seek point between two source samples can't be hit exactly after resampling
                assert!(lag.abs() <= 1, "seek to {ms} ms is off by {lag} frames");
            }
        }
    }
}
