//! Recursive watch on the library with debouncing, plus a periodic full rescan as a safety net
//! (watch events can be dropped, e.g. when Syncthing writes many files at once). Port of
//! `src/main/library/watcher.ts`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;
use std::time::Duration;

use crossbeam_channel::{RecvTimeoutError, Sender};
use parking_lot::Mutex;

use crate::error::Result;
use crate::shared::sanitize::is_ignored_name;
use crate::tags::is_audio_path;
use crate::watch::{DebouncedWatcher, WatchMode};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChangeKind {
    Audio,
    /// Something under `.valence/` (device logs, playlist docs, themes, settings).
    Valence,
    /// An m3u/m3u8 under `Playlists/`.
    Playlist,
}

pub fn classify_change(rel: &str) -> Option<ChangeKind> {
    let parts: Vec<&str> = rel.split('/').collect();
    let name = *parts.last()?;
    if name.is_empty() || (is_ignored_name(name) && !name.contains(".sync-conflict-")) {
        return None;
    }
    if parts[0] == ".valence" {
        return Some(ChangeKind::Valence);
    }
    let lower = name.to_lowercase();
    if parts[0].to_lowercase() == "playlists" && (lower.ends_with(".m3u8") || lower.ends_with(".m3u")) {
        return Some(ChangeKind::Playlist);
    }
    if parts[..parts.len() - 1].iter().any(|p| p.starts_with('.')) {
        return None;
    }
    if name.ends_with(".valence-tmp") {
        return None;
    }
    (is_audio_path(name) || !name.contains('.')).then_some(ChangeKind::Audio)
}

/// `/\.[a-z0-9]{2,5}$/i`: a path that looks like a file even though it's gone.
pub fn looks_like_file(rel: &str) -> bool {
    match rel.rfind('.') {
        Some(i) => {
            let ext = &rel[i + 1..];
            (2..=5).contains(&ext.len()) && ext.bytes().all(|b| b.is_ascii_alphanumeric())
        }
        None => false,
    }
}

/// One debounced batch, grouped by kind (library-relative paths, "/"-separated).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchBatch {
    Changes {
        valence: Vec<String>,
        playlist: Vec<String>,
        audio: Vec<String>,
    },
    /// The periodic safety-net rescan is due.
    Rescan,
}

pub struct LibraryWatcher {
    _watch: Option<DebouncedWatcher>,
    stop_rescan: Sender<()>,
    rescan_thread: Mutex<Option<JoinHandle<()>>>,
}

fn rel_of(root: &Path, abs: &Path) -> Option<String> {
    let rel = abs.strip_prefix(root).ok()?;
    let s = rel.to_string_lossy().replace('\\', "/");
    (!s.is_empty()).then_some(s)
}

impl LibraryWatcher {
    pub fn start<F>(root: &Path, debounce: Duration, rescan_every: Duration, on_change: F) -> Result<Self>
    where
        F: Fn(WatchBatch) + Send + Sync + 'static,
    {
        let handler = std::sync::Arc::new(on_change);
        let root_buf = root.to_path_buf();
        let h = handler.clone();
        // Recursive watching unsupported or failing: rely on periodic rescans, like the Electron build.
        let watch = DebouncedWatcher::start(root, WatchMode::Recursive, debounce, move |paths: Vec<PathBuf>| {
            let mut valence = BTreeSet::new();
            let mut playlist = BTreeSet::new();
            let mut audio = BTreeSet::new();
            for p in paths {
                let Some(rel) = rel_of(&root_buf, &p) else { continue };
                match classify_change(&rel) {
                    Some(ChangeKind::Valence) => valence.insert(rel),
                    Some(ChangeKind::Playlist) => playlist.insert(rel),
                    Some(ChangeKind::Audio) => audio.insert(rel),
                    None => false,
                };
            }
            if valence.is_empty() && playlist.is_empty() && audio.is_empty() {
                return;
            }
            h(WatchBatch::Changes {
                valence: valence.into_iter().collect(),
                playlist: playlist.into_iter().collect(),
                audio: audio.into_iter().collect(),
            });
        })
        .map_err(|e| tracing::warn!("library: recursive watch unavailable: {e}"))
        .ok();
        let (stop_tx, stop_rx) = crossbeam_channel::bounded::<()>(1);
        let rescan_thread = std::thread::Builder::new()
            .name("valence-rescan-timer".into())
            .spawn(move || {
                loop {
                    match stop_rx.recv_timeout(rescan_every) {
                        Err(RecvTimeoutError::Timeout) => handler(WatchBatch::Rescan),
                        _ => return,
                    }
                }
            })
            .map_err(crate::Error::Io)?;
        Ok(Self { _watch: watch, stop_rescan: stop_tx, rescan_thread: Mutex::new(Some(rescan_thread)) })
    }
}

impl Drop for LibraryWatcher {
    fn drop(&mut self) {
        let _ = self.stop_rescan.try_send(());
        if let Some(t) = self.rescan_thread.lock().take()
            && t.thread().id() != std::thread::current().id()
        {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_changes() {
        assert_eq!(classify_change("A/B/song.mp3"), Some(ChangeKind::Audio));
        assert_eq!(classify_change("A/B"), Some(ChangeKind::Audio));
        assert_eq!(classify_change(".valence/devices/x/plays-2026-01.jsonl"), Some(ChangeKind::Valence));
        assert_eq!(classify_change("Playlists/Mix.m3u8"), Some(ChangeKind::Playlist));
        assert_eq!(classify_change("A/.hidden/song.mp3"), None);
        assert_eq!(classify_change("A/x.valence-tmp"), None);
        assert_eq!(classify_change("A/cover.jpg"), None);
        assert_eq!(classify_change("A/song.sync-conflict-20250101-000000-ABC.mp3"), Some(ChangeKind::Audio));
        assert!(looks_like_file("A/b.flac"));
        assert!(!looks_like_file("A/b"));
    }
}
