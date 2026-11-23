//! Resolves Valence's directories. Library root defaults to the OS Music folder; app data lives
//! in a local (non-roaming) location; everything is overridable by env for tests.

use std::path::PathBuf;

fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

/// The OS Music folder (`xdg-user-dir MUSIC` on Linux, Known Folder on Windows), else `~/Music`.
pub fn default_music_dir() -> PathBuf {
    dirs::audio_dir().unwrap_or_else(|| home().join("Music"))
}

/// `VALENCE_LIBRARY_ROOT`, else the Music folder.
pub fn library_root() -> PathBuf {
    std::env::var_os("VALENCE_LIBRARY_ROOT").map(PathBuf::from).unwrap_or_else(default_music_dir)
}

/// Local app data dir: `VALENCE_DATA_DIR` (or the older `VALENCE_USER_DATA`), else
/// `%LOCALAPPDATA%\Valence` on Windows (so caches don't roam), `$XDG_DATA_HOME/valence` on Linux,
/// `~/Library/Application Support/Valence` on macOS (Electron's `appData`).
pub fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("VALENCE_DATA_DIR").or_else(|| std::env::var_os("VALENCE_USER_DATA")) {
        return PathBuf::from(dir);
    }
    if cfg!(windows) {
        let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|| home().join("AppData").join("Local"));
        local.join("Valence")
    } else if cfg!(target_os = "linux") {
        let base = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".local").join("share"));
        base.join("valence")
    } else {
        dirs::config_dir().unwrap_or_else(|| home().join("Library").join("Application Support")).join("Valence")
    }
}

/// `VALENCE_INBOX`, else `~/Valence Inbox`.
pub fn default_inbox_dir() -> PathBuf {
    std::env::var_os("VALENCE_INBOX").map(PathBuf::from).unwrap_or_else(|| home().join("Valence Inbox"))
}

/// Node's `process.platform` spelling (written into device.json, shown in About).
pub fn platform_name() -> &'static str {
    if cfg!(windows) {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else {
        std::env::consts::OS
    }
}
