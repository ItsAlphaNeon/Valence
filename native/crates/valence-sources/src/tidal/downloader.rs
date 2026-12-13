//! Fetches a decoded [`StreamManifest`] into staging and normalizes it: FLAC (raw or in MP4) is
//! re-encoded to FLAC and verified bit-exact via PCM MD5; AAC is remuxed to .m4a without
//! re-encoding.

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use valence_core::media::ffmpeg::{FfmpegOptions, ffmpeg_or_throw, pcm_md5, run_ffmpeg};
use valence_import::source::{CancelToken, SourceError, SourceErrorKind};

use super::manifest::{ManifestKind, StreamManifest};
use crate::http::{DOWNLOAD_TIMEOUT, Http, Request, Response, copy_body, url_path};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadPhase {
    Downloading,
    Processing,
}

pub struct DownloadOptions<'a> {
    pub dir: &'a Path,
    /// ASCII-only file stem, e.g. "t001-12345".
    pub base_name: &'a str,
    pub http: &'a Http,
    pub cancel: &'a CancelToken,
    /// 0..1 over download + processing.
    pub on_progress: &'a (dyn Fn(f64, DownloadPhase) + Sync),
    /// Segment requests in flight (1–4, default 4).
    pub parallel: usize,
    pub segment_attempts: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DownloadedAudio {
    pub file: PathBuf,
    pub lossless: bool,
    pub codec: String,
    pub sample_rate: Option<u32>,
    pub bit_depth: Option<u32>,
    pub bitrate_kbps: Option<u32>,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProbeInfo {
    pub codec: String,
    pub sample_rate: Option<u32>,
    pub bit_depth: Option<u32>,
    pub bitrate_kbps: Option<u32>,
}

fn err(kind: SourceErrorKind, m: impl Into<String>) -> SourceError {
    SourceError::new(kind, m)
}

static STREAM_LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"Stream #\d+:\d+.*Audio:").expect("static regex"));
static CODEC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"Audio: (\w+)").expect("static regex"));
static HZ: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+) Hz").expect("static regex"));
static KBPS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+) kb/s").expect("static regex"));
static BITS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\((\d+) bit\)").expect("static regex"));
static S16: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bs16p?\b").expect("static regex"));
static S32: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bs32p?\b").expect("static regex"));

fn ffopts(cancel: &CancelToken) -> FfmpegOptions {
    FfmpegOptions { cancel: Some(cancel.flag()), ..Default::default() }
}

/// Parses codec/rate/depth of the first audio stream from ffmpeg's banner.
pub fn parse_probe(stderr: &str) -> Option<ProbeInfo> {
    let line = stderr.split('\n').find(|l| STREAM_LINE.is_match(l))?;
    let cap = |re: &Regex| re.captures(line).and_then(|c| c[1].parse::<u32>().ok());
    let bits = cap(&BITS).or_else(|| {
        if S16.is_match(line) {
            Some(16)
        } else if S32.is_match(line) {
            Some(32)
        } else {
            None
        }
    });
    Some(ProbeInfo {
        codec: CODEC.captures(line).map(|c| c[1].to_lowercase()).unwrap_or_else(|| "unknown".into()),
        sample_rate: cap(&HZ),
        bit_depth: bits,
        bitrate_kbps: cap(&KBPS),
    })
}

/// Reads codec/rate/depth of the first audio stream of a file.
pub fn probe_audio(path: &Path, cancel: &CancelToken) -> Result<ProbeInfo, SourceError> {
    let r = run_ffmpeg(&["-i".to_string(), path.to_string_lossy().into_owned()], &ffopts(cancel))
        .map_err(|e| err(SourceErrorKind::Parse, format!("Processing failed: {e}")))?;
    parse_probe(&r.stderr).ok_or_else(|| {
        let lines: Vec<&str> = r.stderr.split('\n').collect();
        err(SourceErrorKind::Parse, format!("No audio stream in downloaded file: {}", lines[lines.len().saturating_sub(3)..].join(" ")))
    })
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

/// Defense in depth: refuses MP4 files whose moov declares protection (sinf/tenc/pssh/enca), even
/// if the manifest claimed none.
pub fn assert_unprotected_mp4(path: &Path) -> Result<(), SourceError> {
    let mut f = File::open(path).map_err(|e| err(SourceErrorKind::Parse, format!("Processing failed: {e}")))?;
    let mut head = Vec::new();
    Read::by_ref(&mut f)
        .take(8 << 20)
        .read_to_end(&mut head)
        .map_err(|e| err(SourceErrorKind::Parse, format!("Processing failed: {e}")))?;
    if head.len() < 8 || (&head[4..8] != b"ftyp" && &head[4..8] != b"moov") {
        return Ok(());
    }
    let mut off = 0usize;
    while off + 8 <= head.len() {
        let mut size = u32::from_be_bytes([head[off], head[off + 1], head[off + 2], head[off + 3]]) as u64;
        let kind = &head[off + 4..off + 8];
        if size == 1 && off + 16 <= head.len() {
            size = u64::from_be_bytes(head[off + 8..off + 16].try_into().unwrap_or([0; 8]));
        }
        if size < 8 {
            break;
        }
        if kind == b"moov" || kind == b"pssh" {
            let end = (off as u64 + size).min(head.len() as u64) as usize;
            let bx = &head[off..end];
            for marker in [b"pssh", b"tenc", b"sinf", b"enca", b"encv"] {
                if contains(bx, marker) {
                    return Err(err(SourceErrorKind::Drm, format!("Protected MP4 ({}) refused", String::from_utf8_lossy(marker))));
                }
            }
            if kind == b"moov" {
                return Ok(());
            }
        }
        off = off.saturating_add(size as usize);
    }
    Ok(())
}

fn fetch_ok(url: &str, http: &Http, cancel: &CancelToken) -> Result<Response, SourceError> {
    cancel.check()?;
    let res = http.send(Request::get(url).timeout(DOWNLOAD_TIMEOUT)).map_err(|e| {
        if cancel.is_cancelled() { SourceError::cancelled() } else { err(SourceErrorKind::Network, format!("Download failed: {e}")) }
    })?;
    if !res.ok() {
        return Err(err(SourceErrorKind::Network, format!("Download failed: HTTP {} for {}", res.status, url_path(url))));
    }
    Ok(res)
}

fn with_retry<T>(attempts: u32, cancel: &CancelToken, mut f: impl FnMut() -> Result<T, SourceError>) -> Result<T, SourceError> {
    let mut i = 1;
    loop {
        match f() {
            Ok(v) => return Ok(v),
            Err(e) => {
                cancel.check()?;
                if i >= attempts || e.kind != SourceErrorKind::Network {
                    return Err(e);
                }
                cancel.sleep(500 * u64::from(i))?;
                i += 1;
            }
        }
    }
}

fn write_err(e: std::io::Error) -> SourceError {
    err(SourceErrorKind::Network, format!("Download failed: could not write: {e}"))
}

/// Downloads `urls` in order into `file`, up to `parallel` requests in flight.
fn download_all(file: &Path, urls: &[String], o: &DownloadOptions<'_>) -> Result<(), SourceError> {
    let attempts = if o.segment_attempts == 0 { 3 } else { o.segment_attempts };
    let report = |f: f64| (o.on_progress)(f.min(1.0) * 0.9, DownloadPhase::Downloading);

    if urls.len() == 1 {
        // A single (BTS) file is streamed; a broken read restarts it from scratch.
        with_retry(attempts, o.cancel, || {
            let mut out = File::create(file).map_err(write_err)?;
            let res = fetch_ok(&urls[0], o.http, o.cancel)?;
            copy_body(
                res,
                &mut out,
                o.cancel,
                |d, t| {
                    if t > 0 {
                        report(d as f64 / t as f64)
                    }
                },
                "Download",
            )?;
            out.flush().map_err(write_err)
        })?;
        report(1.0);
        return Ok(());
    }

    let mut out = File::create(file).map_err(write_err)?;
    let parallel = o.parallel.clamp(1, 4);
    let mut done = 0usize;
    for window in urls.chunks(parallel) {
        o.cancel.check()?;
        let results: Vec<Result<Vec<u8>, SourceError>> = std::thread::scope(|s| {
            let handles: Vec<_> = window
                .iter()
                .map(|url| {
                    s.spawn(move || {
                        with_retry(attempts, o.cancel, || {
                            let mut buf = Vec::new();
                            copy_body(fetch_ok(url, o.http, o.cancel)?, &mut buf, o.cancel, |_, _| {}, "Download")?;
                            Ok(buf)
                        })
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap_or_else(|_| Err(err(SourceErrorKind::Network, "Download failed")))).collect()
        });
        for r in results {
            let buf = r?;
            out.write_all(&buf).map_err(write_err)?;
            done += 1;
            report(done as f64 / urls.len() as f64);
        }
    }
    out.flush().map_err(write_err)
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// Downloads and normalizes one track. The caller owns `o.dir`.
pub fn download_stream(m: &StreamManifest, o: &DownloadOptions<'_>) -> Result<DownloadedAudio, SourceError> {
    o.cancel.check()?;
    std::fs::create_dir_all(o.dir).map_err(write_err)?;
    let raw_ext = if m.kind == ManifestKind::Bts && m.mime_type.to_lowercase().contains("flac") { "flac" } else { "mp4" };
    let raw = o.dir.join(format!("{}.src.{raw_ext}", o.base_name));
    let result = (|| -> Result<DownloadedAudio, SourceError> {
        download_all(&raw, &m.urls, o)?;
        o.cancel.check()?;
        if raw_ext == "mp4" {
            assert_unprotected_mp4(&raw)?;
        }
        let probe = probe_audio(&raw, o.cancel)?;
        (o.on_progress)(0.9, DownloadPhase::Processing);
        let ff = |args: &[&str]| {
            ffmpeg_or_throw(&args.iter().map(|a| a.to_string()).collect::<Vec<_>>(), &ffopts(o.cancel))
                .map(|_| ())
                .map_err(|e| err(SourceErrorKind::Parse, format!("Processing failed: {e}")))
        };
        let (out, lossless) = match probe.codec.as_str() {
            "flac" | "alac" => {
                let out = o.dir.join(format!("{}.flac", o.base_name));
                ff(&["-y", "-i", &s(&raw), "-map", "0:a:0", "-c:a", "flac", "-compression_level", "8", "-map_metadata", "-1", &s(&out)])?;
                let a = pcm_md5(&raw).ok().filter(|x| !x.is_empty());
                let b = pcm_md5(&out).ok();
                if a.is_none() || a != b {
                    let _ = std::fs::remove_file(&out);
                    return Err(err(
                        SourceErrorKind::Parse,
                        format!("FLAC verification failed (pcm md5 {} != {})", a.unwrap_or_default(), b.unwrap_or_default()),
                    ));
                }
                (out, true)
            }
            "aac" => {
                let out = o.dir.join(format!("{}.m4a", o.base_name));
                ff(&["-y", "-i", &s(&raw), "-map", "0:a:0", "-c", "copy", "-map_metadata", "-1", "-movflags", "+faststart", &s(&out)])?;
                (out, false)
            }
            other => return Err(err(SourceErrorKind::Unavailable, format!("Unsupported TIDAL codec: {other}"))),
        };
        (o.on_progress)(1.0, DownloadPhase::Processing);
        let bytes = std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0);
        Ok(DownloadedAudio {
            file: out,
            lossless,
            codec: probe.codec,
            sample_rate: probe.sample_rate,
            bit_depth: probe.bit_depth,
            bitrate_kbps: probe.bitrate_kbps,
            bytes,
        })
    })();
    let _ = std::fs::remove_file(&raw);
    if o.cancel.is_cancelled() {
        return Err(SourceError::cancelled());
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_ffmpeg_banner() {
        let banner = "Input #0, flac, from 'x':\n  Duration: 00:00:03.00\n  Stream #0:0: Audio: flac, 44100 Hz, stereo, s16\n";
        assert_eq!(
            parse_probe(banner),
            Some(ProbeInfo { codec: "flac".into(), sample_rate: Some(44100), bit_depth: Some(16), bitrate_kbps: None })
        );
        let aac = "  Stream #0:0[0x1](und): Audio: aac (LC) (mp4a / 0x6134706D), 44100 Hz, stereo, fltp, 128 kb/s (default)";
        assert_eq!(parse_probe(aac).unwrap().bitrate_kbps, Some(128));
        let hires = "  Stream #0:0: Audio: flac, 96000 Hz, stereo, s32 (24 bit)";
        assert_eq!(parse_probe(hires).unwrap().bit_depth, Some(24));
        assert_eq!(parse_probe("nothing"), None);
    }

    #[test]
    fn refuses_protected_mp4() {
        let dir = tempfile::tempdir().unwrap();
        let mk = |inner: &[u8]| {
            let mut v = Vec::new();
            v.extend_from_slice(&16u32.to_be_bytes());
            v.extend_from_slice(b"ftypisom\0\0\0\0");
            let size = (8 + inner.len()) as u32;
            v.extend_from_slice(&size.to_be_bytes());
            v.extend_from_slice(b"moov");
            v.extend_from_slice(inner);
            v
        };
        let clean = dir.path().join("clean.mp4");
        std::fs::write(&clean, mk(b"mvhd....trak....")).unwrap();
        assert!(assert_unprotected_mp4(&clean).is_ok());
        let prot = dir.path().join("prot.mp4");
        std::fs::write(&prot, mk(b"trak....sinf....tenc")).unwrap();
        assert_eq!(assert_unprotected_mp4(&prot).unwrap_err().kind, SourceErrorKind::Drm);
    }
}
