//! Test audio, generated with the same ffmpeg the Electron tests used
//! (`node_modules/ffmpeg-static`), into temp dirs. Port of `tests/helpers/audio.ts`.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use valence_audio::QueueItem;
use valence_core::model::TrackRow;

pub fn ffmpeg() -> Option<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let exe = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    let p = root.join("node_modules/ffmpeg-static").join(exe);
    if p.exists() {
        return Some(p);
    }
    valence_audio::decode::find_ffmpeg()
}

/// Skips the test (returns None) when ffmpeg isn't available.
#[macro_export]
macro_rules! need_ffmpeg {
    () => {
        match common::ffmpeg() {
            Some(f) => f,
            None => {
                eprintln!("ffmpeg not found; skipping");
                return;
            }
        }
    };
}

#[derive(Clone, Copy, Debug)]
pub enum Fmt {
    Flac16,
    Flac24,
    Flac48,
    Mp3_320,
    Mp3V0,
    Aac,
    Alac,
    Opus,
    Vorbis,
    Wav,
    Wma,
}

fn codec(f: Fmt) -> &'static [&'static str] {
    match f {
        Fmt::Flac16 => &["-c:a", "flac", "-sample_fmt", "s16", "-ar", "44100"],
        Fmt::Flac24 => &["-c:a", "flac", "-sample_fmt", "s32", "-bits_per_raw_sample", "24", "-ar", "96000"],
        Fmt::Flac48 => &["-c:a", "flac", "-sample_fmt", "s16", "-ar", "48000"],
        Fmt::Mp3_320 => &["-c:a", "libmp3lame", "-b:a", "320k", "-ar", "44100"],
        Fmt::Mp3V0 => &["-c:a", "libmp3lame", "-q:a", "0", "-ar", "44100"],
        Fmt::Aac => &["-c:a", "aac", "-b:a", "256k", "-ar", "44100"],
        Fmt::Alac => &["-c:a", "alac", "-ar", "44100"],
        Fmt::Opus => &["-c:a", "libopus", "-b:a", "160k"],
        Fmt::Vorbis => &["-c:a", "libvorbis", "-q:a", "6", "-ar", "44100"],
        Fmt::Wav => &["-c:a", "pcm_s16le", "-ar", "44100"],
        Fmt::Wma => &["-c:a", "wmav2", "-b:a", "192k", "-ar", "44100"],
    }
}

pub fn run(ff: &Path, args: &[&str]) {
    let out = Command::new(ff).args(["-hide_banner", "-loglevel", "error", "-y"]).args(args).output().expect("run ffmpeg");
    assert!(out.status.success(), "ffmpeg failed: {}", String::from_utf8_lossy(&out.stderr));
}

/// A sine tone (stereo by default) in `fmt`.
pub fn gen_tone(ff: &Path, path: &Path, fmt: Fmt, seconds: f64, freq: f64) -> PathBuf {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let rate = if matches!(fmt, Fmt::Flac24) { 96000 } else { 48000 };
    let src = format!("sine=frequency={freq}:sample_rate={rate}:duration={seconds}");
    let mut args: Vec<&str> = vec!["-f", "lavfi", "-i", &src, "-ac", "2"];
    args.extend_from_slice(codec(fmt));
    if matches!(fmt, Fmt::Mp3_320 | Fmt::Mp3V0) {
        args.extend_from_slice(&["-id3v2_version", "3", "-write_id3v1", "0"]);
    }
    let p = path.to_string_lossy().into_owned();
    args.push(&p);
    run(ff, &args);
    path.to_path_buf()
}

/// A stereo signal whose channels differ (sine left, a different sine right), `seconds` long at
/// 48 kHz, written as 16-bit FLAC. Returns the path.
pub fn gen_continuous(ff: &Path, path: &Path, seconds: f64) -> PathBuf {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let src = format!("aevalsrc=0.5*sin(2*PI*997*t)|0.4*sin(2*PI*331*t+1):s=48000:d={seconds}");
    let p = path.to_string_lossy().into_owned();
    run(ff, &["-f", "lavfi", "-i", &src, "-c:a", "flac", "-sample_fmt", "s16", &p]);
    path.to_path_buf()
}

/// Cuts samples [from, to) of `src` into `dst` (re-encoded with `codec_args`).
pub fn cut(ff: &Path, src: &Path, dst: &Path, from: u64, to: Option<u64>, codec_args: &[&str]) -> PathBuf {
    let filter = match to {
        Some(t) => format!("atrim=start_sample={from}:end_sample={t},asetpts=PTS-STARTPTS"),
        None => format!("atrim=start_sample={from},asetpts=PTS-STARTPTS"),
    };
    let s = src.to_string_lossy().into_owned();
    let d = dst.to_string_lossy().into_owned();
    let mut args: Vec<&str> = vec!["-i", &s, "-af", &filter];
    args.extend_from_slice(codec_args);
    args.push(&d);
    run(ff, &args);
    dst.to_path_buf()
}

pub fn item(id: i64, path: &Path, duration_ms: u64) -> Arc<QueueItem> {
    Arc::new(QueueItem::new(
        TrackRow { id, title: format!("t{id}"), artist: "A".into(), album: "X".into(), duration_ms, ..Default::default() },
        path,
    ))
}

pub fn item_in_album(id: i64, path: &Path, duration_ms: u64, album: i64, track: u32) -> QueueItem {
    let mut q = QueueItem::new(
        TrackRow {
            id,
            title: format!("t{id}"),
            artist: "A".into(),
            album: "X".into(),
            duration_ms,
            album_id: Some(album),
            track_no: Some(track),
            ..Default::default()
        },
        path,
    );
    q.track.album_id = Some(album);
    q
}

/// Left channel of an interleaved buffer.
pub fn left(v: &[f32]) -> Vec<f32> {
    v.as_chunks::<2>().0.iter().map(|c| c[0]).collect()
}

pub fn peak(v: &[f32]) -> f32 {
    v.iter().fold(0f32, |m, x| m.max(x.abs()))
}

/// Longest run of near-silent samples.
pub fn longest_zero_run(x: &[f32], eps: f32) -> usize {
    let (mut best, mut run) = (0, 0);
    for v in x {
        if v.abs() < eps {
            run += 1;
            best = best.max(run);
        } else {
            run = 0;
        }
    }
    best
}

pub fn max_delta(x: &[f32]) -> f32 {
    x.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max)
}

/// Lag in [-max, max] where `a` best matches `b` (normalized cross-correlation over `len`).
pub fn best_lag(a: &[f32], b: &[f32], at: usize, len: usize, max: isize) -> isize {
    let mut best = (f64::MIN, 0isize);
    for lag in -max..=max {
        let mut s = 0f64;
        for i in 0..len {
            let j = at as isize + i as isize + lag;
            if j < 0 || j as usize >= b.len() || at + i >= a.len() {
                continue;
            }
            s += a[at + i] as f64 * b[j as usize] as f64;
        }
        if s > best.0 {
            best = (s, lag);
        }
    }
    best.1
}
