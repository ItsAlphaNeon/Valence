//! Self-updating: checks the GitHub "Nightly" release for a newer native build of this system,
//! downloads it in the background (checked against the SHA-256 GitHub lists for it) and installs
//! it on "Restart to update":
//!
//! - Windows (installed with the setup exe): runs the new setup silently over the install folder;
//!   it closes this copy and starts the new one.
//! - macOS (`Valence.app`): swaps the bundle in place once this copy has quit, then opens it.
//! - Linux (AppImage): replaces the AppImage file and starts it.
//!
//! The portable zip, a plain `cargo run` and anything else only get "a new version is available"
//! with a link to the release page. Development builds don't check at all, unless testing:
//! `VALENCE_UPDATE_FROM=<version>` pretends to be that version, and `VALENCE_UPDATE_FEED=<file>`
//! reads the release JSON from a file (its download URLs may then be local paths);
//! `VALENCE_UPDATE_TEST_INSTALL=1` installs as soon as the download is ready.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use gpui::{App, AppContext, Entity, Global, SharedString};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::state::{self, ToastKind, app_state};

const RELEASE_API: &str = "https://api.github.com/repos/ItsAlphaNeon/Valence/releases/tags/nightly";
/// Device-local setting: check (and download) automatically.
pub const AUTO_KEY: &str = "updates.auto";
const FIRST_CHECK: Duration = Duration::from_secs(20);
const CHECK_EVERY: Duration = Duration::from_secs(6 * 3600);

// ---- versions ----

/// `X.Y.Z` with an optional `-nightly.YYYYMMDD`. A release outranks the nightlies of its version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    core: (u32, u32, u32),
    /// `u32::MAX` for a release, the nightly's date otherwise (so releases sort last).
    pre: u32,
}

impl Version {
    pub fn parse(s: &str) -> Option<Version> {
        let (core, pre) = match s.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (s, None),
        };
        let mut n = core.split('.').map(|p| p.parse::<u32>().ok());
        let core = (n.next()??, n.next()??, n.next()??);
        if n.next().is_some() {
            return None;
        }
        let pre = match pre {
            None => u32::MAX,
            Some(p) => p.strip_prefix("nightly.")?.parse().ok()?,
        };
        Some(Version { core, pre })
    }
}

// ---- the release ----

#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub version: String,
    pub asset: String,
    pub url: String,
    pub size: u64,
    /// Lowercase hex SHA-256, when GitHub lists one.
    pub sha256: Option<String>,
    pub page: String,
}

/// The asset name around the version for an OS/arch (`std::env::consts` names).
pub fn asset_affixes(os: &str, arch: &str) -> Option<(&'static str, &'static str)> {
    match (os, arch) {
        ("windows", "x86_64") => Some(("Valence-Native-Setup-", ".exe")),
        ("macos", "aarch64") => Some(("Valence-Native-", "-mac-arm64.zip")),
        ("macos", "x86_64") => Some(("Valence-Native-", "-mac-x64.zip")),
        ("linux", "x86_64") => Some(("Valence-Native-", "-x86_64.AppImage")),
        ("linux", "aarch64") => Some(("Valence-Native-", "-aarch64.AppImage")),
        _ => None,
    }
}

/// This system's package in a GitHub release (`GET /repos/…/releases/tags/…`).
pub fn parse_release(json: &Value, os: &str, arch: &str) -> Option<Release> {
    let (prefix, suffix) = asset_affixes(os, arch)?;
    let page = json.get("html_url").and_then(Value::as_str).unwrap_or_default().to_string();
    json.get("assets")?.as_array()?.iter().find_map(|a| {
        let name = a.get("name")?.as_str()?;
        let version = name.strip_prefix(prefix)?.strip_suffix(suffix)?;
        Version::parse(version)?;
        Some(Release {
            version: version.to_string(),
            asset: name.to_string(),
            url: a.get("browser_download_url")?.as_str()?.to_string(),
            size: a.get("size").and_then(Value::as_u64).unwrap_or(0),
            sha256: a.get("digest").and_then(Value::as_str).and_then(|d| d.strip_prefix("sha256:")).map(str::to_ascii_lowercase),
            page: page.clone(),
        })
    })
}

// ---- how this copy was installed ----

#[derive(Debug, Clone, PartialEq)]
pub enum Install {
    /// Installed by the setup exe into this folder.
    WindowsSetup(PathBuf),
    /// The `.app` bundle this copy runs from.
    MacApp(PathBuf),
    /// The AppImage file this copy runs from.
    AppImage(PathBuf),
    /// Portable zip, a source build: can't replace itself.
    Manual,
}

impl Install {
    pub fn detect() -> Install {
        let Ok(exe) = std::env::current_exe() else { return Install::Manual };
        if cfg!(windows) {
            if let Some(dir) = exe.parent().filter(|d| d.join("Uninstall.exe").is_file()) {
                return Install::WindowsSetup(dir.to_path_buf());
            }
        } else if cfg!(target_os = "macos") {
            // …/Valence.app/Contents/MacOS/Valence
            if let Some(app) = exe.ancestors().nth(3).filter(|a| a.extension().is_some_and(|e| e == "app")) {
                return Install::MacApp(app.to_path_buf());
            }
        } else if let Some(p) = std::env::var_os("APPIMAGE").map(PathBuf::from).filter(|p| p.is_file()) {
            return Install::AppImage(p);
        }
        Install::Manual
    }

    pub fn can_self_update(&self) -> bool {
        !matches!(self, Install::Manual)
    }
}

// ---- state ----

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    /// Development build: no checks.
    Off,
    Idle,
    Checking,
    UpToDate,
    /// Nothing for this system in the release.
    NoBuild,
    Available(Release),
    Downloading {
        release: Release,
        done: u64,
    },
    Ready {
        release: Release,
        file: PathBuf,
    },
    Installing,
    Failed(String),
}

pub struct Updater {
    pub status: Status,
    pub current: String,
    pub install: Install,
    pub last_checked: Option<chrono::DateTime<chrono::Local>>,
    /// Bumped per check so a slow answer can't overwrite a newer one.
    generation: u64,
}

struct Handle(Entity<Updater>);
impl Global for Handle {}

pub fn model(cx: &App) -> Entity<Updater> {
    cx.global::<Handle>().0.clone()
}

/// The version this copy reports (`VALENCE_UPDATE_FROM` overrides it for testing).
fn current_version() -> String {
    std::env::var("VALENCE_UPDATE_FROM").unwrap_or_else(|_| crate::VERSION.to_string())
}

fn enabled() -> bool {
    !cfg!(debug_assertions) || std::env::var_os("VALENCE_UPDATE_FROM").is_some() || std::env::var_os("VALENCE_UPDATE_FEED").is_some()
}

pub fn init(cx: &mut App) {
    let status = if enabled() { Status::Idle } else { Status::Off };
    let m = cx.new(|_| Updater { status, current: current_version(), install: Install::detect(), last_checked: None, generation: 0 });
    cx.set_global(Handle(m));
    if !enabled() {
        return;
    }
    cx.spawn(async move |cx| {
        cx.background_executor().timer(FIRST_CHECK).await;
        loop {
            let _ = cx.update(|cx| {
                if app_state(cx).read(cx).setting_bool(AUTO_KEY, true) {
                    check(cx, false);
                }
            });
            cx.background_executor().timer(CHECK_EVERY).await;
        }
    })
    .detach();
}

fn set(cx: &mut App, status: Status) {
    model(cx).update(cx, |u, cx| {
        u.status = status;
        cx.notify();
    });
}

fn client() -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder()
        .user_agent(concat!("Valence/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(20))
        .build()
        .unwrap_or_default()
}

fn fetch_release() -> Result<Value, String> {
    if let Some(feed) = std::env::var_os("VALENCE_UPDATE_FEED") {
        let text = std::fs::read_to_string(&feed).map_err(|e| e.to_string())?;
        return serde_json::from_str(&text).map_err(|e| e.to_string());
    }
    let res = client()
        .get(RELEASE_API)
        .header("Accept", "application/vnd.github+json")
        .timeout(Duration::from_secs(30))
        .send()
        .map_err(|e| format!("couldn't reach GitHub ({e})"))?;
    if res.status() == reqwest::StatusCode::NOT_FOUND {
        // Briefly, while the Nightly is being replaced.
        return Ok(Value::Null);
    }
    if !res.status().is_success() {
        return Err(format!("GitHub answered {}", res.status()));
    }
    let text = res.text().map_err(|e| format!("couldn't read GitHub's answer ({e})"))?;
    serde_json::from_str(&text).map_err(|e| format!("unexpected answer from GitHub ({e})"))
}

/// Checks for a newer build; `manual` reports the outcome in a toast. When automatic updates are
/// on and this copy can replace itself, a new version starts downloading right away.
pub fn check(cx: &mut App, manual: bool) {
    let m = model(cx);
    let (busy, current) = {
        let u = m.read(cx);
        (matches!(u.status, Status::Checking | Status::Downloading { .. } | Status::Installing | Status::Off), u.current.clone())
    };
    if busy {
        return;
    }
    // An update already waiting to be installed: nothing to check unless asked.
    if !manual && matches!(m.read(cx).status, Status::Ready { .. }) {
        return;
    }
    let generation = m.update(cx, |u, cx| {
        u.generation += 1;
        u.status = Status::Checking;
        cx.notify();
        u.generation
    });
    cx.spawn(async move |cx| {
        let r = cx.background_spawn(async move { fetch_release() }).await;
        let _ = cx.update(|cx| {
            if model(cx).read(cx).generation != generation {
                return;
            }
            model(cx).update(cx, |u, _| u.last_checked = Some(chrono::Local::now()));
            let json = match r {
                Ok(j) => j,
                Err(e) => {
                    tracing::warn!("update check failed: {e}");
                    if manual {
                        state::toast(cx, format!("Couldn't check for updates: {e}"), ToastKind::Error);
                    }
                    set(cx, Status::Failed(e));
                    return;
                }
            };
            let Some(release) = parse_release(&json, std::env::consts::OS, std::env::consts::ARCH) else {
                if manual {
                    state::toast(cx, "There's no newer build for this system yet", ToastKind::Info);
                }
                set(cx, Status::NoBuild);
                return;
            };
            let newer = match (Version::parse(&release.version), Version::parse(&current)) {
                (Some(new), Some(cur)) => new > cur,
                // A version we can't read (a custom build): offer what's published.
                (Some(_), None) => true,
                _ => false,
            };
            if !newer {
                if manual {
                    state::toast(cx, "Valence is up to date", ToastKind::Ok);
                }
                set(cx, Status::UpToDate);
                return;
            }
            tracing::info!("update available: {}", release.version);
            let auto = app_state(cx).read(cx).setting_bool(AUTO_KEY, true);
            let can = model(cx).read(cx).install.can_self_update();
            set(cx, Status::Available(release.clone()));
            if can && (auto || manual) {
                download(cx, release);
            } else if !can {
                let page = release.page.clone();
                app_state(cx).update(cx, |s, cx| {
                    s.toast(
                        format!("Valence {} is available", release.version),
                        ToastKind::Info,
                        Some(("Download".into(), std::rc::Rc::new(move |_, _| open_page(&page)))),
                        cx,
                    )
                });
            }
        });
    })
    .detach();
}

pub fn open_page(url: &str) {
    if let Err(e) = valence_core::platform::shell::open_external(url) {
        tracing::warn!("couldn't open {url}: {e}");
    }
}

fn updates_dir(cx: &App) -> PathBuf {
    state::backend(cx).lib.data_dir().join("updates")
}

/// Downloads the release into `<data>/updates`, verifying its size and SHA-256.
pub fn download(cx: &mut App, release: Release) {
    let dir = updates_dir(cx);
    let progress = Arc::new(AtomicU64::new(0));
    set(cx, Status::Downloading { release: release.clone(), done: 0 });
    let p = progress.clone();
    let rel = release.clone();
    let task = cx.background_spawn(async move { fetch_to(&rel, &dir, &p) });
    cx.spawn(async move |cx| {
        let mut task = std::pin::pin!(task);
        let result = loop {
            let tick = cx.background_executor().timer(Duration::from_millis(300));
            match futures::future::select(task.as_mut(), tick).await {
                futures::future::Either::Left((r, _)) => break r,
                futures::future::Either::Right(_) => {
                    let done = progress.load(Ordering::Relaxed);
                    let rel = release.clone();
                    let _ = cx.update(|cx| set(cx, Status::Downloading { release: rel, done }));
                }
            }
        };
        let _ = cx.update(|cx| match result {
            Ok(file) => {
                tracing::info!("update downloaded: {}", file.display());
                set(cx, Status::Ready { release: release.clone(), file });
                if std::env::var_os("VALENCE_UPDATE_TEST_INSTALL").is_some() {
                    install(cx);
                    return;
                }
                app_state(cx).update(cx, |s, cx| {
                    s.toast(
                        format!("Valence {} is ready", release.version),
                        ToastKind::Ok,
                        Some(("Restart".into(), std::rc::Rc::new(|_, cx| install(cx)))),
                        cx,
                    )
                });
            }
            Err(e) => {
                tracing::warn!("update download failed: {e}");
                state::toast(cx, format!("Couldn't download the update: {e}"), ToastKind::Error);
                set(cx, Status::Failed(e));
            }
        });
    })
    .detach();
}

fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex::encode(h.finalize()))
}

fn fetch_to(release: &Release, dir: &Path, progress: &AtomicU64) -> Result<PathBuf, String> {
    let io = |e: std::io::Error| e.to_string();
    std::fs::create_dir_all(dir).map_err(io)?;
    // Older downloads go; only the one being fetched stays.
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            if e.file_name() != std::ffi::OsStr::new(&release.asset) {
                let p = e.path();
                let _ = if p.is_dir() { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
            }
        }
    }
    let file = dir.join(&release.asset);
    let verified = |path: &Path| -> Result<(), String> {
        let len = std::fs::metadata(path).map_err(io)?.len();
        if release.size > 0 && len != release.size {
            return Err(format!("the download is {len} bytes, expected {}", release.size));
        }
        if let Some(want) = &release.sha256
            && sha256_file(path).map_err(io)? != *want
        {
            return Err("the download didn't match its checksum".into());
        }
        Ok(())
    };
    if file.is_file() && verified(&file).is_ok() {
        progress.store(release.size, Ordering::Relaxed);
        return Ok(file);
    }
    let part = dir.join(format!("{}.part", release.asset));
    if !release.url.starts_with("http") {
        // Test feeds point at local files.
        std::fs::copy(&release.url, &part).map_err(io)?;
    } else {
        let mut res = client().get(&release.url).send().map_err(|e| e.to_string())?;
        if !res.status().is_success() {
            return Err(format!("GitHub answered {}", res.status()));
        }
        let mut out = std::fs::File::create(&part).map_err(io)?;
        let mut buf = vec![0u8; 1 << 16];
        let mut done = 0u64;
        loop {
            let n = res.read(&mut buf).map_err(io)?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n]).map_err(io)?;
            done += n as u64;
            progress.store(done, Ordering::Relaxed);
        }
        out.flush().map_err(io)?;
    }
    if let Err(e) = verified(&part) {
        let _ = std::fs::remove_file(&part);
        return Err(e);
    }
    std::fs::rename(&part, &file).map_err(io)?;
    Ok(file)
}

// ---- installing ----

#[cfg(windows)]
fn detach(cmd: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
}

#[cfg(not(windows))]
fn detach(cmd: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;
    cmd.process_group(0);
}

/// Starts the platform's installer for the downloaded update; returns once it's running (the app
/// then quits).
fn start_install(install: &Install, file: &Path, work: &Path) -> Result<(), String> {
    use std::process::{Command, Stdio};
    let io = |e: std::io::Error| e.to_string();
    let mut cmd = match install {
        Install::WindowsSetup(dir) => {
            // `/D=` must come last and unquoted (NSIS rule). The installer closes this copy, and
            // `/RELAUNCH` starts the new one when it's done.
            let mut c = Command::new(file);
            c.arg("/S").arg("/RELAUNCH").arg(format!("/D={}", dir.display()));
            c
        }
        Install::MacApp(app) => {
            let staging = work.join("unpacked");
            let _ = std::fs::remove_dir_all(&staging);
            std::fs::create_dir_all(&staging).map_err(io)?;
            let ok = Command::new("ditto").arg("-x").arg("-k").arg(file).arg(&staging).status().map_err(io)?.success();
            let new_app = staging.join("Valence.app");
            if !ok || !new_app.is_dir() {
                return Err("couldn't unpack the update".into());
            }
            // Waits for this copy to quit, swaps the bundles (putting the old one back if that
            // fails), then opens the result.
            let script = r#"while kill -0 "$1" 2>/dev/null; do sleep 0.2; done
rm -rf "$2.old"
if mv "$2" "$2.old" && mv "$3" "$2"; then rm -rf "$2.old"; else mv "$2.old" "$2"; fi
open "$2""#;
            let mut c = Command::new("/bin/sh");
            c.arg("-c").arg(script).arg("valence-update").arg(std::process::id().to_string()).arg(app).arg(new_app);
            c
        }
        Install::AppImage(path) => {
            let dir = path.parent().ok_or("the AppImage has no folder")?;
            let tmp = dir.join(format!(".{}.update", path.file_name().unwrap_or_default().to_string_lossy()));
            std::fs::copy(file, &tmp).map_err(|e| format!("couldn't write next to the AppImage: {e}"))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).map_err(io)?;
            }
            // Replacing the file is safe while it runs (the old one stays mounted).
            std::fs::rename(&tmp, path).map_err(io)?;
            let mut c = Command::new("/bin/sh");
            c.arg("-c").arg(r#"while kill -0 "$1" 2>/dev/null; do sleep 0.2; done; exec "$2""#);
            c.arg("valence-update").arg(std::process::id().to_string()).arg(path);
            c
        }
        Install::Manual => return Err("this copy of Valence can't update itself".into()),
    };
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    detach(&mut cmd);
    cmd.spawn().map_err(|e| format!("couldn't start the installer: {e}"))?;
    Ok(())
}

/// "Restart to update": hands over to the installer and quits.
pub fn install(cx: &mut App) {
    let m = model(cx);
    let Status::Ready { release, file } = m.read(cx).status.clone() else { return };
    let inst = m.read(cx).install.clone();
    set(cx, Status::Installing);
    match start_install(&inst, &file, &updates_dir(cx)) {
        Ok(()) => {
            tracing::info!("installing Valence {}", release.version);
            cx.quit();
        }
        Err(e) => {
            state::toast(cx, format!("Couldn't install the update: {e}"), ToastKind::Error);
            set(cx, Status::Ready { release, file });
        }
    }
}

// ---- Settings › About ----

/// One line for Settings: what the updater is doing.
pub fn describe(u: &Updater) -> SharedString {
    let when = u.last_checked.map(|t| format!(" (checked {})", t.format("%H:%M"))).unwrap_or_default();
    match &u.status {
        Status::Off => "Development builds don't update themselves.".into(),
        Status::Idle => "Valence checks the Nightly release for newer builds.".into(),
        Status::Checking => "Checking for updates\u{2026}".into(),
        Status::UpToDate => format!("Up to date{when}.").into(),
        Status::NoBuild => format!("No build for this system in the Nightly yet{when}.").into(),
        Status::Available(r) if u.install.can_self_update() => format!("Valence {} is available.", r.version).into(),
        Status::Available(r) => {
            format!("Valence {} is available. This copy can't replace itself: download it from the release page.", r.version).into()
        }
        Status::Downloading { release, done } => {
            let pct = if release.size > 0 { (*done as f64 / release.size as f64 * 100.0).min(100.0) } else { 0.0 };
            format!("Downloading Valence {}\u{2026} {pct:.0}%", release.version).into()
        }
        Status::Ready { release, .. } => format!("Valence {} is ready to install.", release.version).into(),
        Status::Installing => "Starting the installer\u{2026}".into(),
        Status::Failed(e) => format!("The last check failed: {e}.").into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_order() {
        let v = |s| Version::parse(s).unwrap();
        assert!(v("0.1.0-nightly.20261211") > v("0.1.0-nightly.20261210"));
        assert!(v("0.1.0") > v("0.1.0-nightly.20991231"));
        assert!(v("0.2.0-nightly.20200101") > v("0.1.0"));
        assert!(v("0.1.10") > v("0.1.9"));
        assert_eq!(Version::parse("0.1"), None);
        assert_eq!(Version::parse("0.1.0-beta.1"), None);
        assert_eq!(Version::parse("1.2.3.4"), None);
    }

    fn release_json() -> Value {
        serde_json::json!({
            "html_url": "https://github.com/x/y/releases/tag/nightly",
            "assets": [
                { "name": "Valence-Setup-0.1.0-nightly.20261211.exe", "browser_download_url": "https://e/1", "size": 1 },
                { "name": "Valence-Native-0.1.0-nightly.20261211-windows-x64-portable.zip", "browser_download_url": "https://e/2", "size": 2 },
                { "name": "Valence-Native-Setup-0.1.0-nightly.20261211.exe", "browser_download_url": "https://e/3", "size": 3,
                  "digest": "sha256:ABCDEF" },
                { "name": "Valence-Native-0.1.0-nightly.20261211-mac-arm64.zip", "browser_download_url": "https://e/4", "size": 4 },
                { "name": "Valence-0.1.0-nightly.20261211-mac-x64.zip", "browser_download_url": "https://e/5", "size": 5 },
                { "name": "Valence-Native-0.1.0-nightly.20261211-x86_64.AppImage", "browser_download_url": "https://e/6", "size": 6 }
            ]
        })
    }

    #[test]
    fn picks_this_systems_native_package() {
        let j = release_json();
        let w = parse_release(&j, "windows", "x86_64").unwrap();
        assert_eq!(w.asset, "Valence-Native-Setup-0.1.0-nightly.20261211.exe");
        assert_eq!(w.version, "0.1.0-nightly.20261211");
        assert_eq!(w.sha256.as_deref(), Some("abcdef"));
        assert_eq!(w.page, "https://github.com/x/y/releases/tag/nightly");
        assert_eq!(parse_release(&j, "macos", "aarch64").unwrap().url, "https://e/4");
        // The Electron build's Intel zip isn't ours.
        assert_eq!(parse_release(&j, "macos", "x86_64"), None);
        assert_eq!(parse_release(&j, "linux", "x86_64").unwrap().size, 6);
        assert_eq!(parse_release(&Value::Null, "linux", "x86_64"), None);
    }

    #[test]
    fn downloads_and_verifies_a_local_feed() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src.bin");
        std::fs::write(&src, b"new valence").unwrap();
        let sum = hex::encode(Sha256::digest(b"new valence"));
        let mut r = Release {
            version: "0.1.0-nightly.20261211".into(),
            asset: "Valence-Native-Setup-0.1.0-nightly.20261211.exe".into(),
            url: src.display().to_string(),
            size: 11,
            sha256: Some(sum),
            page: String::new(),
        };
        let out = dir.path().join("updates");
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(out.join("old-download.exe"), b"x").unwrap();
        let p = AtomicU64::new(0);
        let file = fetch_to(&r, &out, &p).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"new valence");
        assert!(!out.join("old-download.exe").exists(), "older downloads are cleared");
        r.sha256 = Some("00".into());
        std::fs::remove_file(&file).unwrap();
        assert!(fetch_to(&r, &out, &p).unwrap_err().contains("checksum"));
        assert!(!out.join(format!("{}.part", r.asset)).exists());
    }
}
