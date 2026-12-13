//! ReplayGain 2.0-style loudness via ffmpeg's ebur128 filter, reference level -18 LUFS (port of
//! `src/main/media/replaygain.ts`).

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use parking_lot::Mutex;

use super::ffmpeg::{FfmpegOptions, run_ffmpeg};
use crate::error::Result;

pub const RG_REFERENCE_LUFS: f64 = -18.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Loudness {
    /// LUFS.
    pub integrated: f64,
    /// dBTP.
    pub true_peak_db: f64,
    pub duration_sec: f64,
}

fn grab(summary: &str, label: &str, unit: &str) -> Option<f64> {
    let i = summary.find(label)?;
    let rest = summary[i + label.len()..].trim_start();
    let end = rest.find(char::is_whitespace)?;
    let (num, tail) = rest.split_at(end);
    if !tail.trim_start().starts_with(unit) {
        return None;
    }
    if num == "-inf" { Some(-70.0) } else { num.parse().ok() }
}

/// Integrated loudness and true peak from ebur128's summary.
pub fn parse_ebur128(stderr: &str) -> Option<(f64, f64)> {
    let summary = &stderr[stderr.rfind("Summary:").unwrap_or(0)..];
    let integrated = grab(summary, "I:", "LUFS")?;
    let peak = grab(summary, "Peak:", "dBFS").unwrap_or(-70.0);
    Some((integrated, peak))
}

pub fn measure_loudness(file: &Path, cancel: Option<Arc<AtomicBool>>) -> Result<Option<Loudness>> {
    let duration = Arc::new(Mutex::new(0.0));
    let d = duration.clone();
    let p = file.to_string_lossy();
    let r = run_ffmpeg(
        &super::ffmpeg::args(&["-i", &p, "-map", "0:a:0", "-af", "ebur128=peak=true:framelog=quiet", "-f", "null", "-"]),
        &FfmpegOptions { on_progress_seconds: Some(Arc::new(move |s| *d.lock() = s)), cancel, ..Default::default() },
    )?;
    if r.code != 0 {
        return Ok(None);
    }
    let Some((integrated, true_peak_db)) = parse_ebur128(&r.stderr) else { return Ok(None) };
    let duration_sec = *duration.lock();
    Ok(Some(Loudness { integrated, true_peak_db, duration_sec }))
}

fn round2(x: f64) -> f64 {
    crate::js::round(x * 100.0) / 100.0
}

fn round6(x: f64) -> f64 {
    crate::js::round(x * 1e6) / 1e6
}

/// (gain dB, peak ratio) for one track.
pub fn track_gain(l: &Loudness) -> (f64, f64) {
    (round2(RG_REFERENCE_LUFS - l.integrated), round6(10f64.powf(l.true_peak_db / 20.0)))
}

/// Album loudness = duration-weighted energy mean of the tracks' integrated loudness.
pub fn album_gain(tracks: &[Loudness]) -> Option<(f64, f64)> {
    let valid: Vec<&Loudness> = tracks.iter().filter(|t| t.integrated > -70.0).collect();
    if valid.is_empty() {
        return None;
    }
    let wsum: f64 = valid.iter().map(|t| t.duration_sec.max(1.0)).sum();
    let energy: f64 = valid.iter().map(|t| t.duration_sec.max(1.0) * 10f64.powf(t.integrated / 10.0)).sum::<f64>() / wsum;
    let lufs = 10.0 * energy.log10();
    let peak_db = tracks.iter().map(|t| t.true_peak_db).fold(f64::NEG_INFINITY, f64::max);
    Some((round2(RG_REFERENCE_LUFS - lufs), round6(10f64.powf(peak_db / 20.0))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_summary() {
        let s = "[Parsed_ebur128_0 @ 0x] Summary:\n\n  Integrated loudness:\n    I:         -9.4 LUFS\n    Threshold: -19.6 LUFS\n\n  True peak:\n    Peak:       0.3 dBFS\n";
        assert_eq!(parse_ebur128(s), Some((-9.4, 0.3)));
        let l = Loudness { integrated: -9.4, true_peak_db: 0.3, duration_sec: 10.0 };
        assert_eq!(track_gain(&l).0, -8.6);
        assert_eq!(album_gain(&[l]).map(|a| a.0), Some(-8.6));
    }
}
