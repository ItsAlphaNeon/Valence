//! The import service (port of `import/service.ts`): wires the archive, reports, metadata
//! service, pipeline, queue, zips and Inbox together. Its methods mirror the `import:*` IPC
//! handlers; events arrive through [`ImportService::subscribe`] and [`ImportService::subscribe_archive`].

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, unbounded};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use valence_core::model::SourceKind;
use valence_core::{Env, Library, Settings};
use valence_metadata::MetadataService;

use crate::archive::{Archive, ArchiveStatus};
use crate::inbox::Inbox;
use crate::loose::{LooseAcquirer, LoosePayload, PlanOptions, enqueue_loose, plan_loose_import};
use crate::pipeline::{PipelineDeps, ReviewChoice, TrashFn, run_pipeline};
use crate::queue::{Claimer, ImportQueueImpl, JobInfo, QueueDeps, QueueEvent};
use crate::report::{ImportReport, Reports, UndoOutcome, UndoRoots};
use crate::source::ImportQueue;
use crate::zips::ZipStaging;

/// Audio extensions the file picker offers.
pub const AUDIO_PICKER_EXT: &[&str] = &["mp3", "flac", "m4a", "aac", "ogg", "opus", "wav", "aiff", "aif", "wma", "ape", "wv", "alac"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxInfo {
    pub dir: String,
    pub enabled: bool,
}

/// Things the UI hears about besides queue events.
#[derive(Debug, Clone)]
pub enum ImportNotice {
    Archive(ArchiveStatus),
    /// Something dropped or put in the Inbox couldn't be imported (e.g. a broken zip).
    Problem(String),
}

struct LibraryClaims(Arc<Library>);

impl Claimer for LibraryClaims {
    fn claim(&self, keys: &[String]) -> bool {
        self.0.claims().claim(keys, valence_core::sync::claims::DEFAULT_TTL_MS).unwrap_or(true)
    }
    fn release(&self, keys: &[String]) {
        self.0.claims().release(keys)
    }
}

pub struct ImportService {
    pub env: Arc<Env>,
    pub settings: Arc<Settings>,
    pub library: Arc<Library>,
    pub archive: Arc<Archive>,
    pub reports: Arc<Reports>,
    pub queue: Arc<ImportQueueImpl>,
    pub metadata: Arc<MetadataService>,
    pub inbox: Arc<Inbox>,
    /// Temp folders zips unpack into while their jobs run.
    pub zips: Arc<ZipStaging>,
    notices: Arc<Mutex<Vec<Sender<ImportNotice>>>>,
    trash: TrashFn,
}

fn send(subs: &Mutex<Vec<Sender<ImportNotice>>>, n: ImportNotice) {
    subs.lock().retain(|s| s.send(n.clone()).is_ok());
}

impl ImportService {
    /// Builds everything; call [`ImportService::start`] to begin work. `trash` sends a file to the
    /// OS trash (`organizer::trash`).
    pub fn new(env: Arc<Env>, settings: Arc<Settings>, library: Arc<Library>, metadata: Arc<MetadataService>, trash: TrashFn) -> Arc<Self> {
        let notices: Arc<Mutex<Vec<Sender<ImportNotice>>>> = Arc::new(Mutex::new(Vec::new()));
        let archive = {
            let n = notices.clone();
            Archive::new(env.clone(), settings.clone(), Arc::new(move |s| send(&n, ImportNotice::Archive(s))))
        };
        let reports = Arc::new(Reports::new(library.db().clone(), env.data_dir.join("undo-vault")));
        let zips = ZipStaging::new(env.staging_dir.join("zips"), library.db().clone());
        let http = reqwest::blocking::Client::builder().user_agent(format!("Valence/{}", env.app_version)).build().unwrap_or_default();
        let pipeline = Arc::new(PipelineDeps {
            env: env.clone(),
            settings: settings.clone(),
            library: library.clone(),
            archive: archive.clone(),
            reports: reports.clone(),
            metadata: Some(metadata.clone()),
            http,
            trash: trash.clone(),
        });
        // The Inbox needs the queue and the queue's hooks need the Inbox: tie them up afterwards.
        let inbox_slot: Arc<Mutex<Option<Arc<Inbox>>>> = Arc::new(Mutex::new(None));
        let after_done = {
            let (slot, zips) = (inbox_slot.clone(), zips.clone());
            Arc::new(move |_job: &JobInfo, payload: &Value, _r: &crate::source::SourceRelease| {
                let Ok(p) = serde_json::from_value::<LoosePayload>(payload.clone()) else { return };
                let inbox = slot.lock().clone();
                if p.inbox
                    && let Some(i) = &inbox
                {
                    i.archive_originals(&p);
                }
                // The last job from a zip deletes its temp folder; an Inbox zip then moves to Inbox/Imported.
                if let Some(z) = &p.zip
                    && zips.release(&z.dir)
                    && z.inbox
                    && let Some(i) = &inbox
                {
                    i.archive_zip(&z.path);
                }
            })
        };
        let released = {
            let zips = zips.clone();
            Arc::new(move |_job: &JobInfo, payload: &Value| {
                if let Ok(LoosePayload { zip: Some(z), .. }) = serde_json::from_value::<LoosePayload>(payload.clone()) {
                    zips.release(&z.dir);
                }
            })
        };
        let accepting = {
            let a = archive.clone();
            Arc::new(move || a.accepting())
        };
        let queue = ImportQueueImpl::new(QueueDeps {
            db: library.db().clone(),
            staging_dir: env.staging_dir.clone(),
            claims: Some(Arc::new(LibraryClaims(library.clone()))),
            process: Arc::new(move |release, opts| run_pipeline(release, &pipeline, opts)),
            after_done: Some(after_done),
            released: Some(released),
            max_pipelines: 2,
            // TIDAL, Bandcamp and rip albums (FLAC from Drive) always download lossless; loose
            // imports are checked once probed.
            archive_accepting: Some(accepting),
            lossless_sources: vec![SourceKind::Tidal, SourceKind::Bandcamp, SourceKind::Hqrip],
        });
        queue.register_acquirer(SourceKind::Import, Arc::new(LooseAcquirer { zips: Some(zips.clone()) }), 2);
        let seen = {
            let q = Arc::downgrade(&queue);
            Arc::new(move |k: &str| q.upgrade().is_some_and(|q| q.has_job_for(&[k.to_string()])))
        };
        let problem = {
            let n = notices.clone();
            Arc::new(move |m: String| send(&n, ImportNotice::Problem(m)))
        };
        let inbox = Inbox::new(env.inbox_dir.clone(), queue.clone(), Duration::from_secs(4), seen, Some(zips.clone()), Some(problem));
        *inbox_slot.lock() = Some(inbox.clone());
        Arc::new(ImportService { env, settings, library, archive, reports, queue, metadata, inbox, zips, notices, trash })
    }

    /// Starts the archive flusher, the zip sweep, the Inbox (if enabled) and the vault sweep.
    pub fn start(self: &Arc<Self>) {
        self.archive.start(Duration::from_secs(60));
        let (zips, reports) = (self.zips.clone(), self.reports.clone());
        let _ = std::thread::Builder::new().name("import-sweep".into()).spawn(move || {
            zips.sweep();
            reports.sweep_vault(30);
        });
        self.refresh_metadata();
        if self.settings.get_or("import.inbox", true) {
            self.inbox.start();
        }
        let changes = self.settings.subscribe();
        let me = Arc::downgrade(self);
        let _ = std::thread::Builder::new().name("import-settings".into()).spawn(move || {
            for c in changes {
                let Some(me) = me.upgrade() else { return };
                match c.key.as_str() {
                    "import.inbox" => {
                        if c.value == Value::Bool(false) {
                            me.inbox.stop()
                        } else {
                            me.inbox.start()
                        }
                    }
                    "metadata.mbContact" | "metadata.acoustidKey" => me.refresh_metadata(),
                    _ => {}
                }
            }
        });
    }

    /// Picks up the MusicBrainz contact and AcoustID key settings.
    fn refresh_metadata(&self) {
        let get = |k: &str| self.settings.get(k).and_then(|v| v.as_str().map(str::trim).filter(|v| !v.is_empty()).map(String::from));
        self.metadata.set_contact(get("metadata.mbContact").unwrap_or_default());
        self.metadata.set_acoustid_key(get("metadata.acoustidKey"));
    }

    pub fn stop(&self) {
        self.inbox.stop();
        self.archive.stop();
        self.queue.stop();
    }

    pub fn subscribe(&self) -> Receiver<QueueEvent> {
        self.queue.subscribe()
    }

    pub fn subscribe_notices(&self) -> Receiver<ImportNotice> {
        let (tx, rx) = unbounded();
        self.notices.lock().push(tx);
        rx
    }

    /// Files, folders and zips → job ids. Errors when nothing could be imported because of zip problems.
    pub fn import_paths(&self, paths: &[PathBuf]) -> anyhow::Result<Vec<String>> {
        let problems: Mutex<Vec<String>> = Mutex::new(Vec::new());
        let on_err = |_z: &Path, m: &str, _l: Option<&crate::zips::ZipLocation>| problems.lock().push(m.to_string());
        let payloads = plan_loose_import(paths, &PlanOptions { zips: Some(&self.zips), on_zip_error: Some(&on_err), ..Default::default() });
        let problems = problems.into_inner();
        if payloads.is_empty() && !problems.is_empty() {
            anyhow::bail!(problems.join("\n"));
        }
        for m in problems {
            tracing::warn!("import: {m}");
            send(&self.notices, ImportNotice::Problem(m));
        }
        Ok(enqueue_loose(self.queue.as_ref(), payloads))
    }

    pub fn jobs(&self) -> Vec<JobInfo> {
        self.queue.list()
    }
    pub fn cancel(&self, id: &str) {
        self.queue.cancel(id)
    }
    pub fn retry(&self, id: &str) -> bool {
        self.queue.retry(id)
    }
    pub fn retry_errors(&self) -> usize {
        self.queue.retry_errors()
    }
    pub fn remove(&self, id: &str) {
        self.queue.remove(id)
    }
    pub fn clear_finished(&self) {
        self.queue.clear_finished()
    }
    pub fn paused_sources(&self) -> std::collections::BTreeMap<String, String> {
        self.queue.paused_sources()
    }
    pub fn pause_source(&self, s: SourceKind) {
        self.queue.pause_source(s, "Paused by you")
    }
    pub fn resume_source(&self, s: SourceKind) {
        self.queue.resume_source(s)
    }
    pub fn resolve_review(&self, id: &str, choice: ReviewChoice) {
        self.queue.resolve_review(id, choice)
    }

    /// Review view's manual search. Blocking network I/O.
    pub fn search_releases(&self, q: &valence_metadata::ReleaseSearch) -> anyhow::Result<Vec<valence_metadata::ReleaseCandidate>> {
        Ok(self.metadata.search_releases(q)?)
    }

    pub fn reports(&self, limit: u32) -> Vec<ImportReport> {
        self.reports.list(limit).unwrap_or_default()
    }
    pub fn report(&self, id: &str) -> Option<ImportReport> {
        self.reports.get(id).ok().flatten()
    }

    /// Reverts an import and re-indexes what changed.
    pub fn undo(&self, id: &str) -> anyhow::Result<UndoOutcome> {
        let archive = self.env.archive_dir();
        let trash = self.trash.clone();
        let del = move |p: &Path| trash(p);
        let r = self.reports.undo(
            id,
            &UndoRoots {
                library_root: &self.env.library_root,
                archive_root: archive.as_deref(),
                pending_root: &self.env.archive_pending_dir,
                trash: &del,
            },
        )?;
        if !r.changed.is_empty() {
            self.library.index_paths(&r.changed)?;
        }
        for m in &r.moved {
            let _ = self.library.path_moved(&m.from, &m.to);
        }
        for k in &r.rekeys {
            let _ = self.library.rekey_track(&k.from, &k.to);
        }
        Ok(UndoOutcome { moved: vec![], rekeys: vec![], ..r })
    }

    pub fn archive_status(&self) -> ArchiveStatus {
        self.archive.status()
    }

    /// The user picked the folder for lossless masters (the UI shows the picker).
    pub fn set_archive_dir(&self, dir: PathBuf) -> ArchiveStatus {
        let _ = self.settings.set("archive.dir", Value::String(dir.to_string_lossy().into_owned()));
        self.env.set_archive_dir(Some(dir));
        self.archive.flush();
        let s = self.archive.status();
        send(&self.notices, ImportNotice::Archive(s.clone()));
        s
    }

    pub fn flush_archive(&self) -> ArchiveStatus {
        self.archive.flush();
        self.archive.status()
    }

    pub fn inbox_info(&self) -> InboxInfo {
        InboxInfo { dir: self.env.inbox_dir.to_string_lossy().into_owned(), enabled: self.settings.get_or("import.inbox", true) }
    }

    /// The queue as sources see it.
    pub fn import_queue(&self) -> Arc<dyn ImportQueue> {
        self.queue.clone()
    }
}
