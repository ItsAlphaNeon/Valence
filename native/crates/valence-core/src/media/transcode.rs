//! Library format profiles and the ffmpeg invocations that produce them (port of
//! `src/main/media/transcode.ts`). Tags are never copied by ffmpeg (`-map_metadata -1`); the
//! pipeline writes them afterwards with the tag writer.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use super::ffmpeg::{FfmpegOptions, ffmpeg_or_throw};
use crate::error::Result;
use crate::model::AudioFormat;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum ProfileId {
    #[serde(rename = "mp3-320")]
    Mp3_320,
    #[serde(rename = "mp3-v0")]
    Mp3V0,
    #[serde(rename = "aac-256")]
    Aac256,
    #[serde(rename = "opus-192")]
    Opus192,
    #[serde(rename = "flac")]
    Flac,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Profile {
    pub id: ProfileId,
    pub label: &'static str,
    pub ext: &'static str,
    pub lossless: bool,
}

pub fn profile(id: ProfileId) -> Profile {
    match id {
        ProfileId::Mp3_320 => Profile { id, label: "MP3 320 kbps CBR", ext: "mp3", lossless: false },
        ProfileId::Mp3V0 => Profile { id, label: "MP3 V0 (VBR ~245 kbps)", ext: "mp3", lossless: false },
        ProfileId::Aac256 => Profile { id, label: "AAC 256 kbps (M4A)", ext: "m4a", lossless: false },
        ProfileId::Opus192 => Profile { id, label: "Opus 192 kbps", ext: "opus", lossless: false },
        ProfileId::Flac => Profile { id, label: "FLAC (keep lossless)", ext: "flac", lossless: true },
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TranscodePlan {
    /// Keep the stream; place it with this extension.
    Copy {
        ext: String,
    },
    Encode {
        profile: Profile,
    },
}

/// Lossy codecs kept as-is (never lossy→lossy). Everything else lossy is re-encoded to MP3 320.
pub fn plan_for(format: &AudioFormat, profile_id: ProfileId, src_ext: &str) -> TranscodePlan {
    if format.lossless {
        return TranscodePlan::Encode { profile: profile(profile_id) };
    }
    let keep_container = match format.codec.as_str() {
        "mp3" => Some("mp3"),
        "aac" => Some("m4a"),
        "opus" => Some("opus"),
        "vorbis" => Some("ogg"),
        _ => None,
    };
    if let Some(default_ext) = keep_container {
        let ext = src_ext.to_lowercase();
        // Keep the original container when it is a normal one for the codec.
        let ok = match format.codec.as_str() {
            "aac" => ["m4a", "mp4", "aac"].contains(&ext.as_str()),
            "vorbis" => ["ogg", "oga"].contains(&ext.as_str()),
            _ => true,
        };
        let ext = if ok { if ext == "mp4" { "m4a".to_string() } else { ext } } else { default_ext.to_string() };
        return TranscodePlan::Copy { ext };
    }
    TranscodePlan::Encode { profile: profile(ProfileId::Mp3_320) }
}

/// MP3 sample rate: keep 32/44.1/48 kHz; multiples of 44.1k → 44.1k; everything else → 48k.
pub fn mp3_rate(rate: u32) -> u32 {
    if [32000, 44100, 48000].contains(&rate) {
        return rate;
    }
    if rate.is_multiple_of(44100) || rate == 22050 || rate == 11025 {
        return 44100;
    }
    48000
}

pub fn encode_args(input: &Path, output: &Path, profile: &Profile, format: &AudioFormat) -> Vec<String> {
    let i = input.to_string_lossy().into_owned();
    let o = output.to_string_lossy().into_owned();
    let mut a: Vec<String> =
        ["-y", "-i", &i, "-map", "0:a:0", "-vn", "-map_metadata", "-1", "-map_chapters", "-1"].map(String::from).to_vec();
    let ch: Vec<String> = if format.channels > 2 { vec!["-ac".into(), "2".into()] } else { Vec::new() };
    let rate = mp3_rate(if format.sample_rate != 0 { format.sample_rate } else { 44100 }).to_string();
    let push = |a: &mut Vec<String>, xs: &[&str]| a.extend(xs.iter().map(|s| s.to_string()));
    match profile.id {
        ProfileId::Mp3_320 => {
            a.extend(ch);
            push(
                &mut a,
                &["-c:a", "libmp3lame", "-b:a", "320k", "-ar", &rate, "-write_id3v1", "0", "-id3v2_version", "0", "-write_xing", "1", &o],
            );
        }
        ProfileId::Mp3V0 => {
            a.extend(ch);
            push(
                &mut a,
                &["-c:a", "libmp3lame", "-q:a", "0", "-ar", &rate, "-write_id3v1", "0", "-id3v2_version", "0", "-write_xing", "1", &o],
            );
        }
        ProfileId::Aac256 => {
            a.extend(ch);
            push(
                &mut a,
                &["-c:a", if cfg!(target_os = "macos") { "aac_at" } else { "aac" }, "-b:a", "256k", "-movflags", "+faststart", &o],
            );
        }
        ProfileId::Opus192 => {
            a.extend(ch);
            push(&mut a, &["-c:a", "libopus", "-b:a", "192k", "-vbr", "on", &o]);
        }
        ProfileId::Flac => push(&mut a, &["-c:a", "flac", "-compression_level", "8", &o]),
    }
    a
}

pub fn encode(input: &Path, output: &Path, profile: &Profile, format: &AudioFormat, cancel: Option<Arc<AtomicBool>>) -> Result<()> {
    ffmpeg_or_throw(&encode_args(input, output, profile, format), &FfmpegOptions { cancel, ..Default::default() })?;
    Ok(())
}

/// Lossless master for the archive: FLAC as-is when already FLAC, else ALAC/WAV/AIFF/APE/WV → FLAC.
pub fn to_flac_master(input: &Path, output: &Path, cancel: Option<Arc<AtomicBool>>) -> Result<()> {
    let (i, o) = (input.to_string_lossy(), output.to_string_lossy());
    let a = super::ffmpeg::args(&[
        "-y",
        "-i",
        &i,
        "-map",
        "0:a:0",
        "-vn",
        "-map_metadata",
        "-1",
        "-c:a",
        "flac",
        "-compression_level",
        "8",
        &o,
    ]);
    ffmpeg_or_throw(&a, &FfmpegOptions { cancel, ..Default::default() })?;
    Ok(())
}

/// Remuxes a lossy stream into a clean container without re-encoding (drops junk tags/streams).
pub fn remux(input: &Path, output: &Path, cancel: Option<Arc<AtomicBool>>) -> Result<()> {
    let (i, o) = (input.to_string_lossy(), output.to_string_lossy());
    let a = super::ffmpeg::args(&["-y", "-i", &i, "-map", "0:a:0", "-vn", "-map_metadata", "-1", "-c:a", "copy", &o]);
    ffmpeg_or_throw(&a, &FfmpegOptions { cancel, ..Default::default() })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans() {
        let lossless = AudioFormat { codec: "flac".into(), lossless: true, ..Default::default() };
        assert_eq!(plan_for(&lossless, ProfileId::Mp3_320, "flac"), TranscodePlan::Encode { profile: profile(ProfileId::Mp3_320) });
        let aac = AudioFormat { codec: "aac".into(), ..Default::default() };
        assert_eq!(plan_for(&aac, ProfileId::Mp3_320, "MP4"), TranscodePlan::Copy { ext: "m4a".into() });
        let vorbis = AudioFormat { codec: "vorbis".into(), ..Default::default() };
        assert_eq!(plan_for(&vorbis, ProfileId::Mp3_320, "webm"), TranscodePlan::Copy { ext: "ogg".into() });
        let wma = AudioFormat { codec: "wma".into(), ..Default::default() };
        assert_eq!(plan_for(&wma, ProfileId::Flac, "wma"), TranscodePlan::Encode { profile: profile(ProfileId::Mp3_320) });
        assert_eq!(mp3_rate(96000), 48000);
        assert_eq!(mp3_rate(88200), 44100);
    }
}
