//! yt-dlp, fetched on first use from the official GitHub release (checked against its
//! SHA2-256SUMS) into `<dataDir>/bin` and self-updated daily, because YouTube changes often enough
//! that a bundled copy would go stale. YouTube needs a JavaScript runtime for its challenges: the
//! Electron build used itself; this build passes Deno or Node when one is installed (yt-dlp's own
//! default is Deno).

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use regex::Regex;
use sha2::{Digest, Sha256};
use valence_import::source::{CancelToken, SourceError, SourceErrorKind};

use crate::http::{DOWNLOAD_TIMEOUT, Http, Request};

const RELEASE: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/";
const UPDATE_EVERY_MS: u64 = 24 * 3_600_000;

pub fn yt_dlp_asset(os: &str, arch: &str) -> &'static str {
    match os {
        "windows" => {
            if arch == "x86" {
                "yt-dlp_x86.exe"
            } else {
                "yt-dlp.exe"
            }
        }
        "macos" => "yt-dlp_macos",
        _ => {
            if arch == "aarch64" {
                "yt-dlp_linux_aarch64"
            } else {
                "yt-dlp_linux"
            }
        }
    }
}

static SUM_LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^([0-9a-f]{64})\s+\*?(.+)$").expect("static regex"));

/// The SHA-256 for `asset` in a SHA2-256SUMS file (`<hex>  <name>` lines).
pub fn sum_for(sums: &str, asset: &str) -> Option<String> {
    sums.lines().find_map(|l| SUM_LINE.captures(l.trim()).filter(|m| m[2].trim() == asset).map(|m| m[1].to_lowercase()))
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunResult {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Default)]
pub struct RunOptions<'a> {
    pub cancel: Option<&'a CancelToken>,
    pub on_line: Option<&'a (dyn Fn(&str) + Sync)>,
    pub timeout: Option<Duration>,
}

/// Persisted "last update check" time (ms).
pub trait LastUpdate: Send + Sync {
    fn get(&self) -> u64;
    fn set(&self, ms: u64);
}

/// Runs yt-dlp. A trait so the acquirer and service can be tested with a fake.
pub trait YtDlpRunner: Send + Sync {
    fn run(&self, args: &[String], opts: RunOptions<'_>) -> Result<RunResult, SourceError>;
    fn current_version(&self) -> Option<String>;
}

pub struct YtDlp {
    data_dir: PathBuf,
    http: Http,
    last_update: Option<Arc<dyn LastUpdate>>,
    ready: Mutex<Option<PathBuf>>,
    version: Mutex<Option<String>>,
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

fn on_path(name: &str) -> Option<PathBuf> {
    let exe = if cfg!(windows) { format!("{name}.exe") } else { name.to_string() };
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(&exe)).find(|p| p.is_file())
}

/// `--js-runtimes` value: Deno, else Node, when installed.
fn js_runtime() -> Option<String> {
    on_path("deno").map(|p| format!("deno:{}", p.display())).or_else(|| on_path("node").map(|p| format!("node:{}", p.display())))
}

fn network(m: String) -> SourceError {
    SourceError::new(SourceErrorKind::Network, m)
}

impl YtDlp {
    pub fn new(data_dir: &Path, http: Http, last_update: Option<Arc<dyn LastUpdate>>) -> Self {
        YtDlp { data_dir: data_dir.to_path_buf(), http, last_update, ready: Mutex::new(None), version: Mutex::new(None) }
    }

    pub fn path(&self) -> PathBuf {
        self.data_dir.join("bin").join(if cfg!(windows) { "yt-dlp.exe" } else { "yt-dlp" })
    }

    /// Path of a working binary: downloads it on first use and updates it at most once a day.
    pub fn ensure(&self) -> Result<PathBuf, SourceError> {
        let mut ready = self.ready.lock();
        if let Some(p) = ready.as_ref() {
            return Ok(p.clone());
        }
        let p = self.path();
        let size = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
        if size < 1_000_000 {
            self.download(&p)?;
        } else if crate::clock::now_ms().saturating_sub(self.last_update.as_ref().map(|l| l.get()).unwrap_or(0)) > UPDATE_EVERY_MS {
            let r = exec(&p, &["-U".to_string()], RunOptions { timeout: Some(Duration::from_secs(120)), ..Default::default() })
                .unwrap_or_else(|e| RunResult { code: -1, stdout: String::new(), stderr: e.message });
            if r.code != 0 {
                let tail: String = r.stderr.chars().rev().take(400).collect::<Vec<_>>().into_iter().rev().collect();
                tracing::warn!("yt-dlp: self-update failed; keeping the current version: {tail}");
            }
            if let Some(l) = &self.last_update {
                l.set(crate::clock::now_ms());
            }
        }
        let v = exec(&p, &["--version".to_string()], RunOptions { timeout: Some(Duration::from_secs(30)), ..Default::default() })?;
        *self.version.lock() = Some(v.stdout.trim().to_string()).filter(|s| !s.is_empty());
        *ready = Some(p.clone());
        Ok(p)
    }

    fn download(&self, dest: &Path) -> Result<(), SourceError> {
        let asset = yt_dlp_asset(std::env::consts::OS, std::env::consts::ARCH);
        tracing::info!("yt-dlp: downloading {asset}");
        let get = |name: &str| -> Result<Vec<u8>, SourceError> {
            let res = self
                .http
                .send(Request::get(format!("{RELEASE}{name}")).timeout(DOWNLOAD_TIMEOUT))
                .map_err(|e| network(format!("Couldn't download yt-dlp: {e}")))?;
            if !res.ok() {
                return Err(network(format!("Couldn't download yt-dlp: HTTP {}", res.status)));
            }
            res.bytes().map_err(|e| network(format!("Couldn't download yt-dlp: {e}")))
        };
        let bin = get(asset)?;
        let sums = get("SHA2-256SUMS")?;
        let want = sum_for(&String::from_utf8_lossy(&sums), asset);
        let got = hex::encode(Sha256::digest(&bin));
        if want.as_deref() != Some(got.as_str()) {
            return Err(SourceError::new(SourceErrorKind::Parse, "The downloaded yt-dlp failed its checksum check; not using it"));
        }
        let io = |e: std::io::Error| network(format!("Couldn't save yt-dlp: {e}"));
        if let Some(dir) = dest.parent() {
            std::fs::create_dir_all(dir).map_err(io)?;
        }
        let tmp = dest.with_extension("part");
        std::fs::write(&tmp, &bin).map_err(io)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).map_err(io)?;
        }
        std::fs::rename(&tmp, dest).map_err(io)?;
        if let Some(l) = &self.last_update {
            l.set(crate::clock::now_ms());
        }
        Ok(())
    }

    /// Arguments every run gets: no user config, our ffmpeg, a JS runtime when one is installed.
    pub fn base_args() -> Vec<String> {
        let mut a = vec!["--ignore-config".to_string(), "--no-colors".to_string()];
        if let Some(rt) = js_runtime() {
            a.extend(["--js-runtimes".to_string(), rt]);
        }
        // yt-dlp can still list playlists without ffmpeg.
        if let Some(ff) = valence_core::platform::binaries::ffmpeg_path() {
            a.extend(["--ffmpeg-location".to_string(), ff.to_string_lossy().into_owned()]);
        }
        a
    }
}

impl YtDlpRunner for YtDlp {
    fn run(&self, args: &[String], opts: RunOptions<'_>) -> Result<RunResult, SourceError> {
        let bin = self.ensure()?;
        let mut all = Self::base_args();
        all.extend(args.iter().cloned());
        exec(&bin, &all, opts)
    }

    fn current_version(&self) -> Option<String> {
        if let Some(v) = self.version.lock().clone() {
            return Some(v);
        }
        let p = self.path();
        if !p.exists() {
            return None;
        }
        let v = exec(&p, &["--version".to_string()], RunOptions { timeout: Some(Duration::from_secs(30)), ..Default::default() }).ok()?;
        let v = Some(v.stdout.trim().to_string()).filter(|s| !s.is_empty());
        *self.version.lock() = v.clone();
        v
    }
}

/// Runs a program, collecting stdout (and handing out complete lines) and the tail of stderr.
/// Killed on cancel or timeout.
pub fn exec(bin: &Path, args: &[String], opts: RunOptions<'_>) -> Result<RunResult, SourceError> {
    if opts.cancel.is_some_and(|c| c.is_cancelled()) {
        return Err(SourceError::cancelled());
    }
    let mut cmd = Command::new(bin);
    cmd.args(args).env("PYTHONIOENCODING", "utf-8").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    hide_window(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| network(format!("Couldn't run yt-dlp: {e}")))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let deadline = opts.timeout.map(|t| Instant::now() + t);
    let result = std::thread::scope(|s| {
        let err_thread = s.spawn(move || {
            let mut all = String::new();
            if let Some(mut e) = stderr {
                let mut buf = [0u8; 8192];
                while let Ok(n) = e.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    all.push_str(&String::from_utf8_lossy(&buf[..n]));
                    if all.len() > 1 << 20 {
                        let cut = all.len() - (1 << 19);
                        let cut = (cut..all.len()).find(|i| all.is_char_boundary(*i)).unwrap_or(all.len());
                        all.drain(..cut);
                    }
                }
            }
            all
        });
        let on_line = opts.on_line;
        let out_thread = s.spawn(move || {
            let mut all = String::new();
            if let Some(o) = stdout {
                let mut r = BufReader::new(o);
                let mut buf = Vec::new();
                // Lines end in \n, \r\n or a bare \r (progress updates).
                loop {
                    buf.clear();
                    let n = r.read_until(b'\n', &mut buf).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    let text = String::from_utf8_lossy(&buf).into_owned();
                    if let Some(cb) = on_line {
                        for l in text.split(['\r', '\n']).filter(|l| !l.is_empty()) {
                            cb(l);
                        }
                    }
                    all.push_str(&text);
                }
            }
            all
        });
        let status = loop {
            let stop = opts.cancel.is_some_and(|c| c.is_cancelled()) || deadline.is_some_and(|d| Instant::now() >= d);
            if stop {
                let _ = child.kill();
            }
            match child.try_wait() {
                Ok(Some(st)) => break Ok(st),
                Ok(None) => std::thread::sleep(Duration::from_millis(50)),
                Err(e) => break Err(network(format!("Couldn't run yt-dlp: {e}"))),
            }
        };
        let stdout = out_thread.join().unwrap_or_default();
        let stderr = err_thread.join().unwrap_or_default();
        status.map(|st| RunResult { code: st.code().unwrap_or(-1), stdout, stderr })
    });
    if opts.cancel.is_some_and(|c| c.is_cancelled()) {
        return Err(SourceError::cancelled());
    }
    result
}

static RATE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)HTTP Error 429|Too Many Requests|rate.?limit").expect("static regex"));
static BOT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)Sign in to confirm you.?re not a bot|confirm you are not a robot|captcha").expect("static regex"));
static GONE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)Private video|Video unavailable|has been removed|not available in your country|members-only|This video is no longer available").expect("static regex")
});
static NET: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)Unable to download|Connection|timed out|getaddrinfo|ECONN").expect("static regex"));
static ERROR_LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"ERROR|error").expect("static regex"));

/// A yt-dlp failure → an error the import queue can act on.
pub fn yt_dlp_error(stderr: &str, what: &str) -> SourceError {
    let lines: Vec<&str> = stderr.lines().filter(|l| ERROR_LINE.is_match(l)).collect();
    let joined = lines[lines.len().saturating_sub(2)..].join(" ");
    let tail = joined.strip_prefix("ERROR:").map(|s| s.trim_start().to_string()).unwrap_or(joined);
    let tail = if tail.is_empty() { stderr.trim().lines().last().unwrap_or("unknown error").to_string() } else { tail };
    let tail = if tail.is_empty() { "unknown error".to_string() } else { tail };
    if RATE.is_match(stderr) {
        return SourceError::rate_limit(format!("YouTube is rate limiting: {tail}"), Some(15 * 60_000));
    }
    if BOT.is_match(stderr) {
        return SourceError::new(
            SourceErrorKind::Abuse,
            format!("YouTube asked to confirm you're not a bot. Wait a while, then resume from Import. ({tail})"),
        );
    }
    if GONE.is_match(stderr) {
        return SourceError::new(SourceErrorKind::Unavailable, format!("{what}: {tail}"));
    }
    if NET.is_match(stderr) {
        return SourceError::new(SourceErrorKind::Network, format!("{what}: {tail}"));
    }
    SourceError::new(SourceErrorKind::Parse, format!("{what}: {tail}"))
}

static PERCENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[download\]\s+(\d+(?:\.\d+)?)%").expect("static regex"));

/// `"[download]  45.3% of ~ 3.10MiB …"` → 0.453
pub fn download_fraction(line: &str) -> Option<f64> {
    PERCENT.captures(line).and_then(|m| m[1].parse::<f64>().ok()).map(|p| (p / 100.0).min(1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_asset_and_checksum() {
        assert_eq!(yt_dlp_asset("windows", "x86_64"), "yt-dlp.exe");
        assert_eq!(yt_dlp_asset("macos", "aarch64"), "yt-dlp_macos");
        assert_eq!(yt_dlp_asset("linux", "aarch64"), "yt-dlp_linux_aarch64");
        let sums = format!("{}  yt-dlp\n{}  yt-dlp.exe\n", "a".repeat(64), "b".repeat(64));
        assert_eq!(sum_for(&sums, "yt-dlp.exe"), Some("b".repeat(64)));
        assert_eq!(sum_for(&sums, "yt-dlp_macos"), None);
    }

    #[test]
    fn failures_become_queue_errors() {
        assert_eq!(yt_dlp_error("ERROR: [youtube] x: Sign in to confirm you’re not a bot", "dl").kind, SourceErrorKind::Abuse);
        assert_eq!(yt_dlp_error("ERROR: [youtube] x: Video unavailable", "dl").kind, SourceErrorKind::Unavailable);
        assert_eq!(
            yt_dlp_error("ERROR: unable to download video data: HTTP Error 429: Too Many Requests", "dl").kind,
            SourceErrorKind::RateLimit
        );
        assert!((download_fraction("[download]  45.3% of ~ 3.10MiB at 1.2MiB/s ETA 00:02").unwrap() - 0.453).abs() < 1e-9);
        assert_eq!(download_fraction("[ExtractAudio] Destination: x.opus"), None);
    }
}
