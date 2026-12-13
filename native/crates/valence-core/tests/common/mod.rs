//! Test helpers: audio fixtures generated with ffmpeg (port of `tests/helpers/audio.ts`) and
//! fast index rows inserted straight into the DB (port of `tests/helpers/library-fixture.ts`).

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rusqlite::{Connection, params};
use valence_core::library::indexer::path_key;
use valence_core::media::ffmpeg::{FfmpegOptions, ffmpeg_or_throw};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GenFormat {
    Flac16,
    Flac24,
    Mp3_320,
    Mp3_128,
    Mp3V0,
    Aac,
    Alac,
    Opus,
    Vorbis,
    Wav,
    Wma,
}

fn codec_args(fmt: GenFormat) -> &'static [&'static str] {
    match fmt {
        GenFormat::Flac16 => &["-c:a", "flac", "-sample_fmt", "s16", "-ar", "44100"],
        GenFormat::Flac24 => &["-c:a", "flac", "-sample_fmt", "s32", "-bits_per_raw_sample", "24", "-ar", "96000"],
        GenFormat::Mp3_320 => &["-c:a", "libmp3lame", "-b:a", "320k", "-ar", "44100"],
        GenFormat::Mp3_128 => &["-c:a", "libmp3lame", "-b:a", "128k", "-ar", "44100"],
        GenFormat::Mp3V0 => &["-c:a", "libmp3lame", "-q:a", "0", "-ar", "44100"],
        GenFormat::Aac => &["-c:a", "aac", "-b:a", "256k", "-ar", "44100"],
        GenFormat::Alac => &["-c:a", "alac", "-ar", "44100"],
        GenFormat::Opus => &["-c:a", "libopus", "-b:a", "160k"],
        GenFormat::Vorbis => &["-c:a", "libvorbis", "-q:a", "6", "-ar", "44100"],
        GenFormat::Wav => &["-c:a", "pcm_s16le", "-ar", "44100"],
        GenFormat::Wma => &["-c:a", "wmav2", "-b:a", "192k", "-ar", "44100"],
    }
}

/// A sine tone of `seconds` at `freq` Hz in the given format, with optional container metadata.
pub fn gen_audio(path: &Path, fmt: GenFormat, seconds: f64, freq: u32, metadata: &[(&str, &str)]) -> PathBuf {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).expect("mkdir");
    }
    let rate = if fmt == GenFormat::Flac24 { 96000 } else { 48000 };
    let mut args: Vec<String> = vec![
        "-y".into(),
        "-f".into(),
        "lavfi".into(),
        "-i".into(),
        format!("sine=frequency={freq}:sample_rate={rate}:duration={seconds}"),
        "-ac".into(),
        "2".into(),
    ];
    args.extend(codec_args(fmt).iter().map(|s| s.to_string()));
    for (k, v) in metadata {
        args.push("-metadata".into());
        args.push(format!("{k}={v}"));
    }
    if matches!(fmt, GenFormat::Mp3_320 | GenFormat::Mp3_128 | GenFormat::Mp3V0) {
        args.extend(["-id3v2_version", "3", "-write_id3v1", "0"].map(String::from));
    }
    args.push(path.to_string_lossy().into_owned());
    ffmpeg_or_throw(&args, &FfmpegOptions::default()).expect("ffmpeg");
    path.to_path_buf()
}

/// A solid-color square image (JPEG/PNG by extension).
pub fn gen_image(path: &Path, size: u32, color: &str) -> PathBuf {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).expect("mkdir");
    }
    let args: Vec<String> =
        ["-y", "-f", "lavfi", "-i", &format!("color=c={color}:s={size}x{size}:d=1"), "-frames:v", "1", &path.to_string_lossy()]
            .iter()
            .map(|s| s.to_string())
            .collect();
    ffmpeg_or_throw(&args, &FfmpegOptions::default()).expect("ffmpeg image");
    path.to_path_buf()
}

pub fn have_ffmpeg() -> bool {
    valence_core::platform::binaries::ffmpeg_path().is_some()
}

// ---- index fixtures ----

#[derive(Debug, Clone, Default)]
pub struct FixtureAlbum<'a> {
    pub key: Option<&'a str>,
    pub title: &'a str,
    pub artist: &'a str,
    pub rel_dir: Option<&'a str>,
    pub year: Option<i64>,
    pub genre: Option<&'a str>,
    pub art_hash: Option<&'a str>,
    pub added_at: Option<i64>,
    pub hq_rip: &'a str,
}

pub fn insert_album(db: &Connection, a: &FixtureAlbum) -> i64 {
    let rel_dir = a.rel_dir.map(str::to_string).unwrap_or_else(|| format!("{}/{}", a.artist, a.title));
    let key = a.key.map(str::to_string).unwrap_or_else(|| format!("{}|{}", rel_dir.to_lowercase(), a.title.to_lowercase()));
    db.execute(
        "INSERT INTO albums(album_key, title, album_artist, rel_dir, year, genre, art_hash, added_at, hq_rip) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        params![key, a.title, a.artist, rel_dir, a.year, a.genre, a.art_hash, a.added_at.unwrap_or(1), a.hq_rip],
    )
    .expect("insert album");
    db.last_insert_rowid()
}

#[derive(Debug, Clone, Default)]
pub struct FixtureTrack<'a> {
    pub rel: &'a str,
    pub title: &'a str,
    pub artist: Option<&'a str>,
    pub album_artist: Option<&'a str>,
    pub album: Option<&'a str>,
    pub album_id: Option<i64>,
    pub valence_id: Option<&'a str>,
    pub genre: Option<&'a str>,
    pub year: Option<i64>,
    pub track_no: Option<i64>,
    pub codec: Option<&'a str>,
    pub bitrate: Option<i64>,
    pub lossless: bool,
    pub sample_rate: Option<i64>,
    pub bit_depth: Option<i64>,
    pub duration_ms: Option<i64>,
    pub rating: Option<i64>,
    pub added_at: Option<i64>,
    pub hq_rip: &'a str,
    pub art_hash: Option<&'a str>,
    pub compilation: bool,
    pub rip_game: Option<&'a str>,
}

pub fn insert_track(db: &Connection, t: &FixtureTrack) -> i64 {
    let album_artist = t.album_artist.or(t.artist).unwrap_or("");
    db.execute(
        "INSERT INTO tracks(valence_id, rel_path, path_key, size, mtime_ms, duration_ms, codec, bitrate, sample_rate, bit_depth, lossless,
           title, artist, album, album_artist, track_no, year, genre, compilation, rating, art_hash, album_id, added_at, scanned_at, hq_rip, rip_game)
         VALUES (?, ?, ?, 1000, 1, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        params![
            t.valence_id,
            t.rel,
            path_key(t.rel),
            t.duration_ms.unwrap_or(200_000),
            t.codec.unwrap_or("mp3"),
            t.bitrate.unwrap_or(320_000),
            t.sample_rate.unwrap_or(44100),
            t.bit_depth.unwrap_or(0),
            i64::from(t.lossless),
            t.title,
            t.artist.unwrap_or(album_artist),
            t.album.unwrap_or(""),
            album_artist,
            t.track_no,
            t.year,
            t.genre,
            i64::from(t.compilation),
            t.rating.unwrap_or(0),
            t.art_hash,
            t.album_id,
            t.added_at.unwrap_or(1),
            t.added_at.unwrap_or(1),
            t.hq_rip,
            t.rip_game,
        ],
    )
    .expect("insert track");
    db.last_insert_rowid()
}

static PLAY_SEQ: AtomicU64 = AtomicU64::new(0);

/// One row in the plays table (as if ingested from a device log).
pub fn insert_play(db: &Connection, key: &str, at: i64, ms: i64, skipped: bool, device: &str) {
    let seq = PLAY_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
    let hlc = valence_core::sync::hlc::encode_hlc(&valence_core::sync::hlc::Hlc { ms: at.max(0) as u64, c: seq, d: "fixture".into() });
    db.execute(
        "INSERT INTO plays(device_id, hlc, track_key, played_at, ms, completed, skipped) VALUES (?, ?, ?, ?, ?, ?, ?)",
        params![device, hlc, key, at, ms, i64::from(!skipped), i64::from(skipped)],
    )
    .expect("insert play");
}

/// The plays/favorites key of a track row.
pub fn track_key(db: &Connection, id: i64) -> String {
    db.query_row("SELECT coalesce(valence_id, 'path:' || rel_path) AS k FROM tracks WHERE id = ?", [id], |r| r.get(0)).expect("key")
}
