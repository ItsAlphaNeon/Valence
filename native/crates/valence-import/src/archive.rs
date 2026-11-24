//! Unsynced lossless archive at a user-chosen folder (e.g. on a data HDD), port of
//! `import/archive.ts`. While it isn't chosen yet, files wait in `<dataDir>/archive-pending/`
//! (same relative layout) and are flushed once the archive is reachable. While a chosen drive is
//! offline, lossless imports wait for it (`archive.waitForDrive`, the default) or also go to pending.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use valence_core::library::organizer::{place_file, prune_empty_dirs, to_abs};
use valence_core::{Env, Settings};

use crate::source::{SourceError, SourceErrorKind};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveStatus {
    pub dir: Option<String>,
    pub online: bool,
    pub pending_files: u64,
    pub pending_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Where {
    Archive,
    Pending,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Placed {
    #[serde(rename = "where")]
    pub where_: Where,
    pub rel: String,
}

fn walk(dir: &Path, rel: &str, out: &mut Vec<(String, u64)>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let r = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_dir() {
            walk(&e.path(), &r, out);
        } else if ft.is_file() && !name.ends_with(".valence-tmp") {
            out.push((r, e.metadata().map(|m| m.len()).unwrap_or(0)));
        }
    }
}

fn files(dir: &Path) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    walk(dir, "", &mut out);
    out
}

/// `a/b.flac` → `a/b (n).flac`.
pub fn with_suffix(rel: &str, n: u32) -> String {
    let slash = rel.rfind('/').map(|i| i as isize).unwrap_or(-1);
    match rel.rfind('.') {
        Some(dot) if dot as isize > slash => format!("{} ({n}){}", &rel[..dot], &rel[dot..]),
        _ => format!("{rel} ({n})"),
    }
}

type StatusFn = Arc<dyn Fn(ArchiveStatus) + Send + Sync>;

pub struct Archive {
    env: Arc<Env>,
    settings: Arc<Settings>,
    on_status: StatusFn,
    flushing: Mutex<()>,
    stopped: Arc<AtomicBool>,
}

impl Archive {
    pub fn new(env: Arc<Env>, settings: Arc<Settings>, on_status: StatusFn) -> Arc<Archive> {
        let _ = std::fs::create_dir_all(&env.archive_pending_dir);
        Arc::new(Archive { env, settings, on_status, flushing: Mutex::new(()), stopped: Arc::new(AtomicBool::new(false)) })
    }

    fn wait_for_drive(&self) -> bool {
        self.settings.get_or("archive.waitForDrive", true)
    }

    pub fn dir(&self) -> Option<PathBuf> {
        self.env.archive_dir()
    }

    /// False while masters have nowhere to go: the archive folder is set, unreachable, and we wait for it.
    pub fn accepting(&self) -> bool {
        self.dir().is_none() || !self.wait_for_drive() || self.online()
    }

    pub fn online(&self) -> bool {
        let Some(dir) = self.dir() else { return false };
        if dir.exists() {
            return true;
        }
        // Create the folder only if its parent (the drive / chosen location) is there.
        match dir.parent() {
            Some(p) if p.exists() => std::fs::create_dir_all(&dir).is_ok(),
            _ => false,
        }
    }

    pub fn status(&self) -> ArchiveStatus {
        let pending = files(&self.env.archive_pending_dir);
        ArchiveStatus {
            dir: self.dir().map(|d| d.to_string_lossy().into_owned()),
            online: self.online(),
            pending_files: pending.len() as u64,
            pending_bytes: pending.iter().map(|f| f.1).sum(),
        }
    }

    fn root(&self) -> (bool, PathBuf) {
        let online = self.online();
        match self.dir() {
            Some(d) if online => (true, d),
            _ => (false, self.env.archive_pending_dir.clone()),
        }
    }

    /// Stores `src` (moved) at `rel` in the archive, or in pending when offline. Never overwrites.
    pub fn put(&self, src: &Path, rel: &str) -> anyhow::Result<Placed> {
        let (online, root) = self.root();
        if !online && self.dir().is_some() && self.wait_for_drive() {
            return Err(SourceError::new(SourceErrorKind::ArchiveOffline, "The archive drive is offline").into());
        }
        let mut n = 1;
        let mut next = || {
            n += 1;
            Ok(with_suffix(rel, n))
        };
        let r = place_file(src, &root, rel, Some(&mut next), true)?;
        Ok(Placed { where_: if online { Where::Archive } else { Where::Pending }, rel: r.rel_path })
    }

    /// Writes `data` to `rel`; identical-named extras of the same size (cover-original.jpg for the
    /// same album) aren't duplicated, and give `None`.
    pub fn put_buffer(&self, data: &[u8], rel: &str, staging_dir: &Path) -> anyhow::Result<Option<Placed>> {
        let (_, root) = self.root();
        if std::fs::metadata(to_abs(&root, rel)).is_ok_and(|m| m.len() == data.len() as u64) {
            return Ok(None);
        }
        std::fs::create_dir_all(staging_dir)?;
        let tmp = staging_dir.join(format!("buf-{}", uuid::Uuid::new_v4().simple()));
        std::fs::write(&tmp, data)?;
        let r = self.put(&tmp, rel);
        let _ = std::fs::remove_file(&tmp);
        r.map(Some)
    }

    /// Moves pending files into the archive when it is reachable. Returns files moved. A flush
    /// already running elsewhere makes this one return 0.
    pub fn flush(&self) -> usize {
        let Some(_guard) = self.flushing.try_lock() else { return 0 };
        if !self.online() {
            return 0;
        }
        let Some(dir) = self.dir() else { return 0 };
        let pending_root = &self.env.archive_pending_dir;
        let mut moved = 0;
        for (rel, size) in files(pending_root) {
            let src = to_abs(pending_root, &rel);
            let dst = to_abs(&dir, &rel);
            let r: anyhow::Result<()> = (|| {
                let is_cover = rel.to_lowercase().contains("cover-original.");
                if is_cover && std::fs::metadata(&dst).is_ok_and(|m| m.len() == size) {
                    std::fs::remove_file(&src)?;
                } else {
                    let mut n = 1;
                    let mut next = || {
                        n += 1;
                        Ok(with_suffix(&rel, n))
                    };
                    place_file(&src, &dir, &rel, Some(&mut next), true)?;
                }
                Ok(())
            })();
            match r {
                Ok(()) => {
                    moved += 1;
                    if let Some(slash) = rel.rfind('/') {
                        prune_empty_dirs(pending_root, &rel[..slash]);
                    }
                }
                Err(e) => {
                    tracing::warn!("archive: could not move {rel}: {e}");
                    if !self.online() {
                        break;
                    }
                }
            }
        }
        if moved > 0 {
            tracing::info!("archive: flushed {moved} pending files");
            (self.on_status)(self.status());
        }
        moved
    }

    /// Flushes now and then every `interval` on a background thread until [`Archive::stop`].
    pub fn start(self: &Arc<Self>, interval: std::time::Duration) {
        let me = Arc::downgrade(self);
        let stopped = self.stopped.clone();
        let _ = std::thread::Builder::new().name("archive-flush".into()).spawn(move || {
            let mut waited = interval;
            loop {
                if stopped.load(Ordering::SeqCst) {
                    return;
                }
                if waited >= interval {
                    waited = std::time::Duration::ZERO;
                    match me.upgrade() {
                        Some(a) => {
                            a.flush();
                        }
                        None => return,
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(500));
                waited += std::time::Duration::from_millis(500);
            }
        });
    }

    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
    }

    /// Path of a file in the archive (or pending), if present.
    pub fn locate(&self, rel: &str) -> Option<PathBuf> {
        [self.dir(), Some(self.env.archive_pending_dir.clone())].into_iter().flatten().map(|root| to_abs(&root, rel)).find(|p| p.exists())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suffix_goes_before_the_extension() {
        assert_eq!(with_suffix("A/B/01 Song.flac", 2), "A/B/01 Song (2).flac");
        assert_eq!(with_suffix("A.b/cover", 3), "A.b/cover (3)");
    }
}
