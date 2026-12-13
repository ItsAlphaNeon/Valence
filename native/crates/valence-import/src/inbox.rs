//! Per-machine Inbox (`~/Valence Inbox`, never synced), port of `import/inbox.ts`. Anything dropped
//! in is imported once it has stopped changing; afterwards the originals move to Inbox/Imported/
//! (same relative layout). Zips unpack to a temp folder; the zip moves to Imported once
//! everything in it has been imported.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crossbeam_channel::{Sender, unbounded};
use notify::{RecursiveMode, Watcher};
use parking_lot::Mutex;
use valence_core::library::organizer::place_file;

use crate::loose::{LoosePayload, PlanOptions, enqueue_loose, loose_key, plan_loose_import};
use crate::source::ImportQueue;
use crate::zips::ZipStaging;

pub const IMPORTED_DIR: &str = "Imported";
const README: &str = "Drop music (files, folders or zips) here to add it to Valence. Imported originals move to the Imported folder.\n";
const POLL: Duration = Duration::from_secs(5 * 60);

pub type SeenFn = Arc<dyn Fn(&str) -> bool + Send + Sync>;
pub type ProblemFn = Arc<dyn Fn(String) + Send + Sync>;

pub struct Inbox {
    dir: PathBuf,
    queue: Arc<dyn ImportQueue>,
    settle: Duration,
    /// Skips clusters that already have a job (e.g. failed ones waiting for Retry).
    seen: SeenFn,
    zips: Option<Arc<ZipStaging>>,
    problem: Option<ProblemFn>,
    /// Zips (by unpack folder, so a changed file is tried again) that failed or had no music.
    bad_zips: Mutex<HashSet<PathBuf>>,
    busy: AtomicBool,
    running: Mutex<Option<Running>>,
}

struct Running {
    poke: Sender<()>,
    _watcher: Option<notify::RecommendedWatcher>,
}

impl Inbox {
    pub fn new(
        dir: PathBuf,
        queue: Arc<dyn ImportQueue>,
        settle: Duration,
        seen: SeenFn,
        zips: Option<Arc<ZipStaging>>,
        problem: Option<ProblemFn>,
    ) -> Arc<Inbox> {
        Arc::new(Inbox {
            dir,
            queue,
            settle,
            seen,
            zips,
            problem,
            bad_zips: Mutex::new(HashSet::new()),
            busy: AtomicBool::new(false),
            running: Mutex::new(None),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn is_running(&self) -> bool {
        self.running.lock().is_some()
    }

    /// Watches the folder; sweeps once things settle, plus a slow safety poll.
    pub fn start(self: &Arc<Self>) {
        let mut running = self.running.lock();
        if running.is_some() {
            return;
        }
        let _ = std::fs::create_dir_all(self.dir.join(IMPORTED_DIR));
        let readme = self.dir.join("README.txt");
        if !readme.exists() {
            let _ = std::fs::write(&readme, README);
        }
        let (tx, rx) = unbounded::<()>();
        let watcher = {
            let tx = tx.clone();
            let me = Arc::downgrade(self);
            let w = notify::recommended_watcher(move |ev: notify::Result<notify::Event>| {
                let Ok(ev) = ev else { return };
                let Some(me) = me.upgrade() else { return };
                if ev.paths.iter().any(|p| !me.is_imported(p)) {
                    let _ = tx.send(());
                }
            });
            match w {
                Ok(mut w) => match w.watch(&self.dir, RecursiveMode::Recursive) {
                    Ok(()) => Some(w),
                    Err(e) => {
                        tracing::warn!("inbox: watch failed; falling back to polling: {e}");
                        None
                    }
                },
                Err(e) => {
                    tracing::warn!("inbox: watch failed; falling back to polling: {e}");
                    None
                }
            }
        };
        let me = Arc::downgrade(self);
        let settle = self.settle;
        let _ = std::thread::Builder::new().name("inbox".into()).spawn(move || {
            // Initial sweep, then debounce events; a quiet folder is still swept every POLL.
            let mut due = Some(Instant::now() + settle);
            let mut next_poll = Instant::now() + POLL;
            loop {
                let deadline = due.map_or(next_poll, |d| d.min(next_poll));
                match rx.recv_deadline(deadline) {
                    Ok(()) => due = Some(Instant::now() + settle),
                    Err(crossbeam_channel::RecvTimeoutError::Disconnected) => return,
                    Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                        let Some(inbox) = me.upgrade() else { return };
                        if Instant::now() >= next_poll {
                            next_poll = Instant::now() + POLL;
                            due = Some(Instant::now());
                        }
                        if due.is_some_and(|d| Instant::now() >= d) {
                            due = None;
                            if !inbox.sweep_once() {
                                due = Some(Instant::now() + settle);
                            }
                        }
                    }
                }
            }
        });
        *running = Some(Running { poke: tx, _watcher: watcher });
    }

    pub fn stop(&self) {
        // Dropping the sender and watcher ends the thread.
        *self.running.lock() = None;
    }

    /// Sweeps again after the settle time.
    pub fn poke(&self) {
        if let Some(r) = &*self.running.lock() {
            let _ = r.poke.send(());
        }
    }

    fn is_imported(&self, abs: &Path) -> bool {
        match abs.strip_prefix(&self.dir) {
            Ok(rel) => {
                let mut c = rel.components();
                let first = c.next().map(|f| f.as_os_str().to_string_lossy().into_owned());
                first.as_deref() == Some(IMPORTED_DIR) || (first.as_deref() == Some("README.txt") && c.next().is_none())
            }
            Err(_) => false,
        }
    }

    /// One sweep; false when files were still changing (sweep again later). Returns job ids via the queue.
    fn sweep_once(&self) -> bool {
        if self.busy.swap(true, Ordering::SeqCst) {
            return true;
        }
        let r = self.sweep_inner();
        self.busy.store(false, Ordering::SeqCst);
        r.is_some()
    }

    /// Imports every top-level entry whose files have stopped changing. `None` when still changing.
    pub fn sweep(&self) -> Option<Vec<String>> {
        if self.busy.swap(true, Ordering::SeqCst) {
            return Some(Vec::new());
        }
        let r = self.sweep_inner();
        self.busy.store(false, Ordering::SeqCst);
        r
    }

    fn sweep_inner(&self) -> Option<Vec<String>> {
        let Ok(rd) = std::fs::read_dir(&self.dir) else { return Some(Vec::new()) };
        let entries: Vec<PathBuf> = rd
            .flatten()
            .filter(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                n != IMPORTED_DIR && n != "README.txt" && !n.starts_with('.')
            })
            .map(|e| e.path())
            .collect();
        if entries.is_empty() {
            return Some(Vec::new());
        }
        if !self.stable(&entries) {
            return None;
        }
        let skip = |p: &Path| self.is_imported(p);
        let skip_zip = |loc: &crate::zips::ZipLocation| {
            // A zip whose jobs are still going (or failed, waiting for Retry) isn't planned again.
            self.bad_zips.lock().contains(&loc.dir) || self.zips.as_ref().is_some_and(|z| z.in_use(&loc.dir))
        };
        let on_zip_error = |_zip: &Path, msg: &str, loc: Option<&crate::zips::ZipLocation>| {
            if let Some(l) = loc {
                self.bad_zips.lock().insert(l.dir.clone());
            }
            tracing::warn!("inbox: {msg}");
            if let Some(p) = &self.problem {
                p(format!("Inbox: {msg}"));
            }
        };
        let opts = PlanOptions {
            inbox: true,
            skip: Some(&skip),
            zips: self.zips.as_deref(),
            skip_zip: Some(&skip_zip),
            on_zip_error: Some(&on_zip_error),
        };
        let payloads: Vec<LoosePayload> =
            plan_loose_import(&entries, &opts).into_iter().filter(|p| !(self.seen)(&loose_key(&p.files))).collect();
        let ids = enqueue_loose(self.queue.as_ref(), payloads);
        if !ids.is_empty() {
            tracing::info!("inbox: queued {} import job(s)", ids.len());
        }
        Some(ids)
    }

    /// True when sizes/mtimes are unchanged over a short interval (copies finished).
    fn stable(&self, paths: &[PathBuf]) -> bool {
        fn visit(p: &Path, out: &mut Vec<String>) {
            match std::fs::metadata(p) {
                Ok(m) if m.is_dir() => {
                    if let Ok(rd) = std::fs::read_dir(p) {
                        for e in rd.flatten() {
                            visit(&e.path(), out);
                        }
                    }
                }
                Ok(m) => out.push(format!("{}:{}:{}", p.display(), m.len(), valence_core::sync::device_log::mtime_ms(&m))),
                Err(_) => out.push(format!("{}:gone", p.display())),
            }
        }
        let snap = || {
            let mut out = Vec::new();
            for p in paths {
                visit(p, &mut out);
            }
            out.sort();
            out.join("|")
        };
        let a = snap();
        std::thread::sleep(self.settle.min(Duration::from_secs(3)));
        a == snap()
    }

    /// Moves a zip from the Inbox to Inbox/Imported (once every job from it has finished).
    pub fn archive_zip(&self, zip: &Path) {
        self.archive_originals(&LoosePayload {
            files: vec![zip.to_path_buf()],
            base: self.dir.clone(),
            artwork: None,
            extras: vec![],
            inbox: true,
            title: String::new(),
            zip: None,
        });
    }

    /// Moves a finished job's originals (and sidecars in the same folders) to Inbox/Imported.
    pub fn archive_originals(&self, payload: &LoosePayload) {
        if !payload.inbox {
            return;
        }
        let imported = self.dir.join(IMPORTED_DIR);
        let mut dirs: HashSet<PathBuf> = HashSet::new();
        for f in payload.files.iter().chain(payload.artwork.iter()).chain(payload.extras.iter()) {
            if !f.exists() {
                continue;
            }
            let Ok(rel) = f.strip_prefix(&self.dir) else { continue };
            let target = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/");
            let mut n = 1;
            let mut next = || {
                n += 1;
                Ok(crate::archive::with_suffix(&target, n))
            };
            match place_file(f, &imported, &target, Some(&mut next), true) {
                Ok(_) => {
                    if let Some(p) = f.parent() {
                        dirs.insert(p.to_path_buf());
                    }
                }
                Err(e) => tracing::warn!("inbox: could not move {target}: {e}"),
            }
        }
        // Remove folders left empty (except the Inbox itself).
        let mut dirs: Vec<PathBuf> = dirs.into_iter().collect();
        dirs.sort_by_key(|d| std::cmp::Reverse(d.as_os_str().len()));
        for d in dirs {
            let mut cur = d;
            while cur.starts_with(&self.dir) && cur != self.dir && !self.is_imported(&cur) {
                let Ok(rd) = std::fs::read_dir(&cur) else { break };
                let rest = rd.flatten().filter(|e| {
                    let n = e.file_name().to_string_lossy().to_lowercase();
                    !matches!(n.as_str(), "desktop.ini" | "thumbs.db" | ".ds_store")
                });
                if rest.count() > 0 {
                    break;
                }
                if std::fs::remove_dir(&cur).is_err() && std::fs::remove_dir_all(&cur).is_err() {
                    break;
                }
                let Some(p) = cur.parent() else { break };
                cur = p.to_path_buf();
            }
        }
    }
}
