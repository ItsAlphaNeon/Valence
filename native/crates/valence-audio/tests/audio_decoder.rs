//! Port of tests/unit/audio-decoder.test.ts: decoding to interleaved float at the device rate,
//! exact frame counts, flow control, seeking, MP3 gapless trimming, ffmpeg fallback formats.

mod common;

use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use common::Fmt;
use rtrb::RingBuffer;
use valence_audio::core::StreamShared;
use valence_audio::decode::{DecodeMsg, DecodeSpec, decode_to_vec, ffmpeg_pcm_args, spawn_decoder};

struct Run {
    rx_pcm: rtrb::Consumer<f32>,
    shared: Arc<StreamShared>,
    msgs: mpsc::Receiver<DecodeMsg>,
    _h: valence_audio::decode::DecoderHandle,
}

fn start(path: &std::path::Path, start_frame: u64, rate: u32, ring_frames: usize, ff: Option<std::path::PathBuf>) -> Run {
    let (tx, rx) = RingBuffer::new(ring_frames * 2);
    let shared = Arc::new(StreamShared::new());
    let (mtx, mrx) = mpsc::channel();
    let h = spawn_decoder(
        DecodeSpec { path: path.to_path_buf(), start_frame, out_rate: rate, ffmpeg: ff, prev: None, next: None },
        tx,
        shared.clone(),
        Box::new(move |m| {
            let _ = mtx.send(m);
        }),
    );
    Run { rx_pcm: rx, shared, msgs: mrx, _h: h }
}

/// Drains the ring until EOF; returns all samples and messages.
fn drain(r: &mut Run) -> (Vec<f32>, Vec<DecodeMsg>) {
    let mut out = Vec::new();
    let mut msgs = Vec::new();
    let t0 = Instant::now();
    loop {
        let n = r.rx_pcm.slots();
        if n > 0 {
            let chunk = r.rx_pcm.read_chunk(n).unwrap();
            let (a, b) = chunk.as_slices();
            out.extend_from_slice(a);
            out.extend_from_slice(b);
            chunk.commit_all();
        } else if r.shared.is_eof() && r.rx_pcm.slots() == 0 {
            break;
        } else {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(t0.elapsed() < Duration::from_secs(30), "decode timed out");
    }
    while let Ok(m) = r.msgs.recv_timeout(Duration::from_millis(200)) {
        msgs.push(m);
    }
    (out, msgs)
}

#[test]
fn decodes_flac_to_float_at_the_device_rate_with_exact_frames_and_duration() {
    let ff = need_ffmpeg!();
    let dir = tempfile::tempdir().unwrap();
    let flac = common::gen_tone(&ff, &dir.path().join("a.flac"), Fmt::Flac16, 12.0, 440.0);
    let mut r = start(&flac, 0, 48000, 48000 * 4, None);
    let (pcm, msgs) = drain(&mut r);
    assert_eq!(pcm.len() / 2, 12 * 48000);
    assert!(msgs.contains(&DecodeMsg::Eof { frames: 12 * 48000 }), "{msgs:?}");
    assert!(common::peak(&pcm[..8192]) > 0.05);
    let dur = msgs.iter().find_map(|m| match m {
        DecodeMsg::Format { duration_frames } => *duration_frames,
        _ => None,
    });
    assert!((dur.unwrap() as f64 / 48000.0 - 12.0).abs() < 0.1, "{dur:?}");
}

#[test]
fn flow_control_stops_at_a_full_ring_and_resumes_as_it_drains() {
    let ff = need_ffmpeg!();
    let dir = tempfile::tempdir().unwrap();
    let flac = common::gen_tone(&ff, &dir.path().join("a.flac"), Fmt::Flac16, 12.0, 440.0);
    let ring = 44100 * 8;
    let mut r = start(&flac, 0, 44100, ring, None);
    let t0 = Instant::now();
    while r.rx_pcm.slots() < ring * 2 {
        assert!(t0.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(r.rx_pcm.slots(), ring * 2, "decoder must wait for space");
    assert!(!r.shared.is_eof());
    let (pcm, _) = drain(&mut r);
    assert_eq!(pcm.len() / 2, 12 * 44100);
}

#[test]
fn starts_at_an_offset() {
    let ff = need_ffmpeg!();
    let dir = tempfile::tempdir().unwrap();
    let flac = common::gen_tone(&ff, &dir.path().join("a.flac"), Fmt::Flac16, 12.0, 440.0);
    let mut r = start(&flac, 10 * 48000, 48000, 48000 * 4, None);
    let (pcm, msgs) = drain(&mut r);
    assert_eq!(pcm.len() / 2, 2 * 48000);
    assert!(msgs.contains(&DecodeMsg::Eof { frames: 2 * 48000 }));
}

#[test]
fn applies_mp3_gapless_trimming() {
    let ff = need_ffmpeg!();
    let dir = tempfile::tempdir().unwrap();
    let mp3 = common::gen_tone(&ff, &dir.path().join("b.mp3"), Fmt::Mp3_320, 3.0, 440.0);
    let mut r = start(&mp3, 0, 48000, 48000 * 4, None);
    let (pcm, _) = drain(&mut r);
    let frames = (pcm.len() / 2) as i64;
    assert!((frames - 3 * 48000).abs() <= 1152, "{frames}");
}

#[test]
fn reports_missing_and_undecodable_files() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = start(&dir.path().join("nope.flac"), 0, 48000, 4800, None);
    let (pcm, msgs) = drain(&mut r);
    assert!(pcm.is_empty());
    assert!(matches!(msgs.as_slice(), [DecodeMsg::Error { .. }]), "{msgs:?}");
    let junk = dir.path().join("junk.mp3");
    std::fs::write(&junk, b"definitely not audio").unwrap();
    let mut r = start(&junk, 0, 48000, 4800, None);
    let (_, msgs) = drain(&mut r);
    assert!(matches!(msgs.as_slice(), [DecodeMsg::Error { .. }]), "{msgs:?}");
}

#[test]
fn every_library_format_decodes_to_the_right_length() {
    let ff = need_ffmpeg!();
    let dir = tempfile::tempdir().unwrap();
    // (format, extension, tolerance in frames): lossy codecs without gapless metadata may be
    // off by an encoder frame or two.
    let cases = [
        (Fmt::Flac24, "flac", 0),
        (Fmt::Alac, "m4a", 0),
        (Fmt::Wav, "wav", 0),
        (Fmt::Vorbis, "ogg", 0),
        (Fmt::Mp3V0, "mp3", 1152),
        // ffmpeg (as in the TS) honours the MP4 edit list's priming trim but keeps the encoder's
        // end padding (< one AAC frame).
        (Fmt::Aac, "m4a", 1200),
        (Fmt::Opus, "opus", 0),
        (Fmt::Wma, "wma", 2048),
    ];
    for (i, (fmt, ext, tol)) in cases.into_iter().enumerate() {
        let p = common::gen_tone(&ff, &dir.path().join(format!("f{i}.{ext}")), fmt, 2.0, 523.0);
        let pcm = decode_to_vec(&p, 48000, 0.0, Some(&ff)).unwrap_or_else(|e| panic!("{fmt:?}: {e}"));
        let frames = (pcm.len() / 2) as i64;
        assert!((frames - 96000).abs() <= tol, "{fmt:?}: {frames} frames");
        assert!(common::peak(&pcm[pcm.len() / 2..pcm.len() / 2 + 2000]) > 0.05, "{fmt:?} is silent");
    }
}

#[test]
fn ffmpeg_args_match_the_ts_decoder() {
    let a = ffmpeg_pcm_args(std::path::Path::new("/x/a.flac"), 1.5, 48000);
    assert_eq!(
        a,
        [
            "-nostdin",
            "-loglevel",
            "error",
            "-ss",
            "1.500000",
            "-i",
            "/x/a.flac",
            "-map",
            "0:a:0",
            "-vn",
            "-f",
            "f32le",
            "-ac",
            "2",
            "-ar",
            "48000",
            "-"
        ]
    );
    let b = ffmpeg_pcm_args(std::path::Path::new("/x/a.flac"), 0.0, 44100);
    assert!(!b.contains(&"-ss".to_string()));
}
