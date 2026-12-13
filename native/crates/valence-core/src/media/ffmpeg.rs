//! Thin wrapper around the bundled ffmpeg binary, run as a child process (port of
//! `src/main/media/ffmpeg.ts`).

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::error::{Error, Result};
use crate::platform::binaries::ffmpeg_path;

#[derive(Debug, Clone, Default)]
pub struct FfmpegResult {
    pub code: i32,
    pub stdout: Vec<u8>,
    pub stderr: String,
}

#[derive(Clone, Default)]
pub struct FfmpegOptions {
    /// Collect stdout (for md5/null muxers, image output). Default false.
    pub capture_stdout: bool,
    /// Called with the `time=` position (seconds) as ffmpeg reports progress.
    pub on_progress_seconds: Option<Arc<dyn Fn(f64) + Send + Sync>>,
    /// Set to kill the process.
    pub cancel: Option<Arc<AtomicBool>>,
}

/// `time=HH:MM:SS.ss` in a stderr chunk.
fn parse_time(s: &str) -> Option<f64> {
    let i = s.rfind("time=")?;
    let t = &s[i + 5..];
    let end = t.find(|c: char| !(c.is_ascii_digit() || c == ':' || c == '.')).unwrap_or(t.len());
    let mut parts = t[..end].split(':');
    let h: f64 = parts.next()?.parse().ok()?;
    let m: f64 = parts.next()?.parse().ok()?;
    let sec: f64 = parts.next()?.parse().ok()?;
    Some(h * 3600.0 + m * 60.0 + sec)
}

fn hide_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

/// Runs ffmpeg with `-hide_banner -nostdin` and the given arguments; returns its exit code,
/// captured stdout (when asked) and the tail of stderr.
pub fn run_ffmpeg(args: &[String], opts: &FfmpegOptions) -> Result<FfmpegResult> {
    let exe = ffmpeg_path().ok_or_else(|| Error::Ffmpeg("ffmpeg not found (set VALENCE_FFMPEG or install it next to Valence)".into()))?;
    let mut cmd = Command::new(exe);
    cmd.arg("-hide_banner").arg("-nostdin").args(args).stdin(Stdio::null()).stderr(Stdio::piped());
    cmd.stdout(if opts.capture_stdout { Stdio::piped() } else { Stdio::null() });
    hide_window(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| Error::Ffmpeg(e.to_string()))?;
    let mut stdout = child.stdout.take();
    let out_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(s) = stdout.as_mut() {
            let _ = s.read_to_end(&mut buf);
        }
        buf
    });
    let mut stderr = child.stderr.take();
    let progress = opts.on_progress_seconds.clone();
    let err_thread = std::thread::spawn(move || {
        let mut all = String::new();
        let mut chunk = [0u8; 4096];
        if let Some(s) = stderr.as_mut() {
            loop {
                match s.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let text = String::from_utf8_lossy(&chunk[..n]);
                        if let Some(cb) = &progress
                            && let Some(t) = parse_time(&text)
                        {
                            cb(t);
                        }
                        all.push_str(&text);
                        if all.len() > 1 << 20 {
                            let cut = all.len() - (1 << 19);
                            let cut = (cut..all.len()).find(|i| all.is_char_boundary(*i)).unwrap_or(all.len());
                            all.drain(..cut);
                        }
                    }
                }
            }
        }
        all
    });
    let status = loop {
        if let Some(c) = &opts.cancel
            && c.load(Ordering::SeqCst)
        {
            let _ = child.kill();
        }
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(20)),
            Err(e) => return Err(Error::Ffmpeg(e.to_string())),
        }
    };
    let stdout = out_thread.join().unwrap_or_default();
    let stderr = err_thread.join().unwrap_or_default();
    Ok(FfmpegResult { code: status.code().unwrap_or(-1), stdout, stderr })
}

/// Runs ffmpeg and fails with the tail of stderr on a non-zero exit.
pub fn ffmpeg_or_throw(args: &[String], opts: &FfmpegOptions) -> Result<FfmpegResult> {
    let r = run_ffmpeg(args, opts)?;
    if r.code != 0 {
        let lines: Vec<&str> = r.stderr.split('\n').collect();
        let tail = lines[lines.len().saturating_sub(8)..].join("\n");
        return Err(Error::Ffmpeg(format!("ffmpeg failed ({}): {tail}", r.code)));
    }
    Ok(r)
}

/// Convenience: `&str` arguments.
pub fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

/// MD5 of the decoded PCM stream, used to verify lossless conversions.
pub fn pcm_md5(path: &std::path::Path) -> Result<String> {
    let p = path.to_string_lossy();
    let r = ffmpeg_or_throw(
        &args(&["-i", &p, "-map", "0:a:0", "-f", "md5", "-"]),
        &FfmpegOptions { capture_stdout: true, ..Default::default() },
    )?;
    let s = String::from_utf8_lossy(&r.stdout).trim().to_string();
    Ok(s.strip_prefix("MD5=").unwrap_or(&s).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_progress() {
        assert_eq!(parse_time("size= 1kB time=00:01:02.50 bitrate="), Some(62.5));
        assert_eq!(parse_time("nothing"), None);
    }
}
