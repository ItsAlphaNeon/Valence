//! A debounced file watcher (`notify` plus a timer thread), the native stand-in for the Electron
//! build's `fs.watch` + `setTimeout` pattern. Events are collected until the folder has been quiet
//! for the debounce interval, then handed over as one batch of paths.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;
use std::time::Duration;

use crossbeam_channel::{RecvTimeoutError, Sender};
use notify::{RecommendedWatcher, RecursiveMode, Watcher};

use crate::error::Result;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchMode {
    /// Only the folder itself.
    Flat,
    /// The folder and everything below it.
    Recursive,
}

enum Msg {
    Paths(Vec<PathBuf>),
    Stop,
}

/// Stops watching when dropped.
pub struct DebouncedWatcher {
    _watcher: RecommendedWatcher,
    tx: Sender<Msg>,
    thread: Option<JoinHandle<()>>,
}

impl DebouncedWatcher {
    pub fn start<F>(dir: &Path, mode: WatchMode, debounce: Duration, mut on_batch: F) -> Result<Self>
    where
        F: FnMut(Vec<PathBuf>) + Send + 'static,
    {
        let (tx, rx) = crossbeam_channel::unbounded::<Msg>();
        let events = tx.clone();
        let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            // Watch errors (overflow, a vanished folder) are dropped: the periodic rescan is the
            // safety net, as in the Electron build.
            if let Ok(ev) = res
                && !ev.paths.is_empty()
            {
                let _ = events.send(Msg::Paths(ev.paths));
            }
        })?;
        watcher.watch(dir, if mode == WatchMode::Recursive { RecursiveMode::Recursive } else { RecursiveMode::NonRecursive })?;
        let thread = std::thread::Builder::new()
            .name("valence-watch".into())
            .spawn(move || {
                let mut pending: BTreeSet<PathBuf> = BTreeSet::new();
                loop {
                    let msg = if pending.is_empty() {
                        match rx.recv() {
                            Ok(m) => m,
                            Err(_) => return,
                        }
                    } else {
                        match rx.recv_timeout(debounce) {
                            Ok(m) => m,
                            Err(RecvTimeoutError::Timeout) => {
                                on_batch(std::mem::take(&mut pending).into_iter().collect());
                                continue;
                            }
                            Err(RecvTimeoutError::Disconnected) => return,
                        }
                    };
                    match msg {
                        Msg::Paths(p) => pending.extend(p),
                        Msg::Stop => return,
                    }
                }
            })
            .map_err(crate::Error::Io)?;
        Ok(Self { _watcher: watcher, tx, thread: Some(thread) })
    }
}

impl Drop for DebouncedWatcher {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Stop);
        if let Some(t) = self.thread.take() {
            // Don't join from the watcher thread itself (a callback dropping its own watcher).
            if t.thread().id() != std::thread::current().id() {
                let _ = t.join();
            }
        }
    }
}
