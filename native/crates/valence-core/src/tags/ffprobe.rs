//! Probing through `ffmpeg -i` for containers lofty can't read (WMA, Matroska/WebM, DSF/DFF,
//! AC-3, TTA). The Electron build read these with music-metadata; here the report ffmpeg prints
//! gives duration, bitrate, the audio stream (codec, rate, channels, sample format) and the
//! container's metadata block. Embedded pictures aren't extracted from these formats.

use std::path::Path;

use super::ProbeResult;
use super::read::{codec_id, tags_from_ffmpeg_metadata, unsupported};
use crate::error::Result;
use crate::media::ffmpeg::{FfmpegOptions, args, run_ffmpeg};
use crate::model::AudioFormat;

fn parse_duration(line: &str) -> Option<f64> {
    let i = line.find("Duration:")?;
    let t = line[i + 9..].trim_start();
    let end = t.find(',').unwrap_or(t.len());
    let mut p = t[..end].split(':');
    let h: f64 = p.next()?.trim().parse().ok()?;
    let m: f64 = p.next()?.trim().parse().ok()?;
    let s: f64 = p.next()?.trim().parse().ok()?;
    Some(h * 3600.0 + m * 60.0 + s)
}

fn kbps_after(s: &str, label: &str) -> Option<u32> {
    let i = s.find(label)?;
    let t = s[i + label.len()..].trim_start();
    let n: String = t.chars().take_while(|c| c.is_ascii_digit()).collect();
    n.parse().ok()
}

pub(crate) fn probe_with_ffmpeg(path: &Path, _covers: bool) -> Result<ProbeResult> {
    let p = path.to_string_lossy();
    // `-i` alone exits non-zero ("At least one output file must be specified") but prints the report.
    let r = run_ffmpeg(&args(&["-i", &p]), &FfmpegOptions::default())?;
    let text = r.stderr;
    if !text.contains("Stream #") {
        return Err(unsupported(path));
    }
    let mut format = AudioFormat { channels: 2, ..Default::default() };
    let mut meta: Vec<(String, String)> = Vec::new();
    let mut container = String::new();
    let mut in_input_meta = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Input #0, ") {
            container = rest.split(',').next().unwrap_or("").trim().to_lowercase();
            continue;
        }
        if trimmed == "Metadata:" && line.starts_with("  Metadata") {
            in_input_meta = true;
            continue;
        }
        if trimmed.starts_with("Duration:") {
            in_input_meta = false;
            if let Some(d) = parse_duration(trimmed) {
                format.duration_ms = crate::js::round(d * 1000.0) as u64;
            }
            if let Some(b) = kbps_after(trimmed, "bitrate:") {
                format.bitrate = b * 1000;
            }
            continue;
        }
        if in_input_meta {
            if let Some((k, v)) = trimmed.split_once(':') {
                meta.push((k.trim().to_string(), v.trim().to_string()));
            }
            continue;
        }
        if trimmed.starts_with("Stream #") && trimmed.contains("Audio:") && format.codec.is_empty() {
            let audio = &trimmed[trimmed.find("Audio:").map(|i| i + 6).unwrap_or(0)..];
            let parts: Vec<&str> = audio.split(',').map(str::trim).collect();
            let codec_name = parts.first().map(|c| c.split_whitespace().next().unwrap_or("")).unwrap_or("");
            format.codec = match codec_name {
                n if n.starts_with("wma") => "wma".into(),
                n if n.starts_with("dsd") => "dsd".into(),
                n if n.starts_with("pcm") => "pcm".into(),
                "tta" => "tta".into(),
                "vorbis" => "vorbis".into(),
                "opus" => "opus".into(),
                "ac3" | "eac3" => "ac3".into(),
                n => codec_id(Some(n), Some(&container)),
            };
            for part in &parts[1..] {
                if let Some(hz) = part.strip_suffix(" Hz") {
                    format.sample_rate = hz.trim().parse().unwrap_or(0);
                } else if *part == "mono" {
                    format.channels = 1;
                } else if *part == "stereo" {
                    format.channels = 2;
                } else if part.contains("channels") {
                    format.channels = part.split_whitespace().next().and_then(|n| n.parse().ok()).unwrap_or(2);
                } else if let Some(kb) = part.strip_suffix(" kb/s") {
                    format.bitrate = kb.trim().parse::<u32>().unwrap_or(0) * 1000;
                } else if part.starts_with('s') && part.len() <= 5 {
                    // Sample formats: s16, s32, s24le...
                    let bits: String = part.chars().skip(1).take_while(|c| c.is_ascii_digit()).collect();
                    format.bit_depth = bits.parse().unwrap_or(0);
                }
            }
        }
    }
    format.container = container;
    format.lossless = ["pcm", "tta", "dsd", "flac", "alac", "ape", "wavpack"].contains(&format.codec.as_str())
        || format.codec == "wma" && text.contains("wmalossless");
    if !format.lossless {
        format.bit_depth = 0;
    }
    let mut tag_types = Vec::new();
    if !meta.is_empty() {
        tag_types.push(format!("ffmpeg:{}", format.container));
    }
    Ok(ProbeResult { tags: tags_from_ffmpeg_metadata(&meta), format, picture: None, tag_types })
}
