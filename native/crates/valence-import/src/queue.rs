//! Persistent import/download queue (the `jobs` table), port of `import/queue.ts`. Each job =
//! acquire (source adapter → staging) + pipeline. Jobs survive restarts; per-source concurrency;
//! sources can be paused (login needed, abuse signal); rate limits requeue with a delay;
//! ambiguous loose imports wait in Needs Review.
//!
//! One scheduler thread starts jobs; each job runs on its own thread. Listeners get
//! [`QueueEvent`]s through [`ImportQueueImpl::subscribe`].

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, unbounded};
use parking_lot::{Condvar, Mutex};
use rusqlite::{OptionalExtension, Row, ToSql, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use valence_core::db::{Db, kv_get, kv_set};
use valence_core::model::SourceKind;

use crate::pipeline::{PipelineOptions, PipelineOutcome, ReviewChoice, ReviewData};
use crate::report::{ReportSummary, now_ms};
use crate::source::{
    AcquireContext, AcquireProgress, Acquirer, ActiveState, CancelToken, EnqueueRequest, ImportQueue, LOGIN_REQUIRED, SourceErrorKind,
    SourceRelease, source_error,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JobStatus {
    Queued,
    Running,
    Review,
    Done,
    Failed,
    Cancelled,
}

impl JobStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            JobStatus::Queued => "queued",
            JobStatus::Running => "running",
            JobStatus::Review => "review",
            JobStatus::Done => "done",
            JobStatus::Failed => "failed",
            JobStatus::Cancelled => "cancelled",
        }
    }
    fn parse(s: &str) -> JobStatus {
        match s {
            "running" => JobStatus::Running,
            "review" => JobStatus::Review,
            "done" => JobStatus::Done,
            "failed" => JobStatus::Failed,
            "cancelled" => JobStatus::Cancelled,
            _ => JobStatus::Queued,
        }
    }
    fn active(self) -> bool {
        matches!(self, JobStatus::Queued | JobStatus::Running | JobStatus::Review)
    }
    fn retryable(self) -> bool {
        matches!(self, JobStatus::Failed | JobStatus::Cancelled | JobStatus::Done)
    }
}

/// A job's Needs Review data plus the user's choice once made.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobReview {
    #[serde(flatten)]
    pub data: ReviewData,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choice: Option<ReviewChoice>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobInfo {
    pub id: String,
    /// `SourceKind` as text ("tidal", "import", ...).
    pub source: String,
    pub title: String,
    pub release_keys: Vec<String>,
    pub status: JobStatus,
    pub stage: Option<String>,
    pub progress: f64,
    pub message: Option<String>,
    pub error: Option<String>,
    pub attempts: u32,
    pub report_id: Option<String>,
    pub review: Option<JobReview>,
    pub created_at: i64,
    pub updated_at: i64,
}

fn row_job(r: &Row<'_>) -> rusqlite::Result<JobInfo> {
    let keys: String = r.get("release_keys")?;
    let review: Option<String> = r.get("review_json")?;
    let status: String = r.get("status")?;
    Ok(JobInfo {
        id: r.get("id")?,
        source: r.get("source")?,
        title: r.get("title")?,
        release_keys: serde_json::from_str(&keys).unwrap_or_default(),
        status: JobStatus::parse(&status),
        stage: r.get("stage")?,
        progress: r.get::<_, Option<f64>>("progress")?.unwrap_or(0.),
        message: r.get("message")?,
        error: r.get("error")?,
        attempts: r.get::<_, i64>("attempts")?.max(0) as u32,
        report_id: r.get("report_id")?,
        review: review.and_then(|s| serde_json::from_str(&s).ok()),
        created_at: r.get("created_at")?,
        updated_at: r.get("updated_at")?,
    })
}

/// What changed, for the UI.
#[derive(Debug, Clone)]
pub enum QueueEvent {
    /// One job changed.
    Job(Box<JobInfo>),
    /// Jobs were added, removed or finished (re-read [`ImportQueueImpl::list`]).
    JobsChanged,
    /// Paused sources changed (source → reason).
    SourcesChanged(BTreeMap<String, String>),
    /// A report was saved.
    ReportAdded { id: String, title: String, summary: ReportSummary },
}

/// Optional fields to write to a job row; `Some(None)` clears a column.
#[derive(Debug, Clone, Default)]
pub struct JobFields {
    pub status: Option<JobStatus>,
    pub stage: Option<Option<String>>,
    pub progress: Option<f64>,
    pub message: Option<Option<String>>,
    pub error: Option<Option<String>>,
    pub attempts: Option<u32>,
    pub report_id: Option<Option<String>>,
    pub review: Option<Option<JobReview>>,
}

impl JobFields {
    fn merge(&mut self, o: JobFields) {
        macro_rules! take {
            ($($f:ident),*) => { $( if o.$f.is_some() { self.$f = o.$f; } )* };
        }
        take!(status, stage, progress, message, error, attempts, report_id, review);
    }
}

fn msg(s: impl Into<String>) -> Option<Option<String>> {
    Some(Some(s.into()))
}

/// Cross-device "I'm importing this release" locks.
pub trait Claimer: Send + Sync {
    fn claim(&self, keys: &[String]) -> bool;
    fn release(&self, keys: &[String]);
}

pub type ProcessFn = Arc<dyn Fn(&SourceRelease, &PipelineOptions) -> anyhow::Result<PipelineOutcome> + Send + Sync>;
pub type JobHook = Arc<dyn Fn(&JobInfo, &Value) + Send + Sync>;
pub type DoneHook = Arc<dyn Fn(&JobInfo, &Value, &SourceRelease) + Send + Sync>;

pub struct QueueDeps {
    pub db: Db,
    pub staging_dir: PathBuf,
    pub claims: Option<Arc<dyn Claimer>>,
    pub process: ProcessFn,
    /// After a job finished successfully (e.g. the Inbox moves originals away).
    pub after_done: Option<DoneHook>,
    /// Once a job is cancelled or removed, after it has stopped running (e.g. zip temp folders go).
    pub released: Option<JobHook>,
    /// Concurrent pipeline runs across all sources (transcoding is CPU-bound).
    pub max_pipelines: usize,
    /// While this says false (archive drive offline), jobs from `lossless_sources` don't start,
    /// so nothing lossless is downloaded, and jobs that hit an archive-offline error wait too.
    pub archive_accepting: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    pub lossless_sources: Vec<SourceKind>,
}

struct Registered {
    acquirer: Arc<dyn Acquirer>,
    concurrency: usize,
}

struct Running {
    cancel: CancelToken,
    last_sent: Option<Instant>,
    /// Progress held back by the throttle; a trailing flush sends the latest.
    pending: Option<JobFields>,
    flush_scheduled: bool,
}

#[derive(Default)]
struct State {
    acquirers: HashMap<String, Arc<Registered>>,
    running: HashMap<String, Running>,
    not_before: HashMap<String, Instant>,
    /// Jobs re-queued because their release needs the archive drive.
    archive_held: HashSet<String>,
    paused: BTreeMap<String, String>,
    pipelines: usize,
}

/// Progress updates (DB write + event) per job are at most one per this interval.
pub const PROGRESS_INTERVAL: Duration = Duration::from_millis(250);
const ARCHIVE_WAIT: &str = "Waiting for the archive drive";
const ARCHIVE_POLL: Duration = Duration::from_secs(30);
const NETWORK_RETRIES: u32 = 3;
const PAUSED_KEY: &str = "import.pausedSources";

pub fn source_str(s: SourceKind) -> String {
    serde_json::to_value(s).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()
}

pub struct ImportQueueImpl {
    deps: QueueDeps,
    state: Mutex<State>,
    slot_free: Condvar,
    slot_lock: Mutex<()>,
    wake: Sender<()>,
    stopped: AtomicBool,
    subscribers: Mutex<Vec<Sender<QueueEvent>>>,
    me: Weak<ImportQueueImpl>,
}

impl ImportQueueImpl {
    /// Opens the queue and starts its scheduler thread. Jobs interrupted by a quit/crash start
    /// over (acquirers resume partial downloads themselves).
    pub fn new(deps: QueueDeps) -> Arc<ImportQueueImpl> {
        let paused: BTreeMap<String, String> = kv_get(&deps.db.read(), PAUSED_KEY).unwrap_or_default();
        let _ = deps
            .db
            .write()
            .execute("UPDATE jobs SET status = 'queued', stage = NULL, progress = 0, updated_at = ? WHERE status = 'running'", [now_ms()]);
        let (wake, rx) = unbounded();
        let q = Arc::new_cyclic(|me| ImportQueueImpl {
            deps,
            state: Mutex::new(State { paused, ..Default::default() }),
            slot_free: Condvar::new(),
            slot_lock: Mutex::new(()),
            wake,
            stopped: AtomicBool::new(false),
            subscribers: Mutex::new(Vec::new()),
            me: me.clone(),
        });
        let weak = Arc::downgrade(&q);
        let _ = std::thread::Builder::new().name("import-queue".into()).spawn(move || scheduler(weak, rx));
        q
    }

    pub fn subscribe(&self) -> Receiver<QueueEvent> {
        let (tx, rx) = unbounded();
        self.subscribers.lock().push(tx);
        rx
    }

    fn emit(&self, e: QueueEvent) {
        self.subscribers.lock().retain(|s| s.send(e.clone()).is_ok());
    }

    fn schedule(&self) {
        let _ = self.wake.send(());
    }

    // ---- UI operations ----

    /// True if a not-yet-finished (or failed/cancelled) job exists for any of these keys.
    pub fn has_job_for(&self, keys: &[String]) -> bool {
        self.keys_where("status != 'done'").iter().any(|ks| ks.iter().any(|k| keys.contains(k)))
    }

    fn keys_where(&self, cond: &str) -> Vec<Vec<String>> {
        let conn = self.deps.db.read();
        let Ok(mut st) = conn.prepare(&format!("SELECT release_keys FROM jobs WHERE {cond}")) else { return vec![] };
        st.query_map([], |r| r.get::<_, String>(0))
            .map(|rows| rows.flatten().map(|s| serde_json::from_str(&s).unwrap_or_default()).collect())
            .unwrap_or_default()
    }

    pub fn paused_sources(&self) -> BTreeMap<String, String> {
        self.state.lock().paused.clone()
    }

    pub fn list(&self) -> Vec<JobInfo> {
        self.query("SELECT * FROM jobs ORDER BY created_at DESC LIMIT 500", &[])
    }

    pub fn get(&self, id: &str) -> Option<JobInfo> {
        self.deps.db.read().query_row("SELECT * FROM jobs WHERE id = ?", [id], row_job).optional().ok().flatten()
    }

    fn query(&self, sql: &str, p: &[&dyn ToSql]) -> Vec<JobInfo> {
        let conn = self.deps.db.read();
        let Ok(mut st) = conn.prepare_cached(sql) else { return vec![] };
        st.query_map(p, row_job).map(|rows| rows.flatten().collect()).unwrap_or_default()
    }

    pub fn cancel(&self, id: &str) {
        let running = {
            let st = self.state.lock();
            st.running.get(id).map(|r| r.cancel.clone())
        };
        if let Some(c) = &running {
            c.cancel();
        }
        let job = self.get(id);
        if let Some(j) = &job
            && j.status.active()
        {
            self.update(id, JobFields { status: Some(JobStatus::Cancelled), message: msg("Cancelled"), ..Default::default() }, false);
        }
        self.cleanup(id);
        // A running job is released when its run ends.
        if let Some(j) = &job
            && running.is_none()
        {
            self.released(j, &self.payload_of(id));
        }
        self.changed();
    }

    /// Runs a failed, cancelled or finished job again; false if it can't (or another job has the release).
    pub fn retry(&self, id: &str) -> bool {
        if !self.requeue(id) {
            return false;
        }
        self.changed();
        self.schedule();
        true
    }

    /// Re-queues failed jobs and finished ones whose latest report has errors; returns how many.
    pub fn retry_errors(&self) -> usize {
        let ids: Vec<String> = {
            let conn = self.deps.db.read();
            let sql = "SELECT j.id FROM jobs j LEFT JOIN import_reports r ON r.id = j.report_id \
                       WHERE j.status = 'failed' OR (j.status = 'done' AND r.undone_at IS NULL AND json_extract(r.summary_json, '$.errors') > 0) \
                       ORDER BY j.created_at";
            conn.prepare(sql)
                .and_then(|mut st| st.query_map([], |r| r.get::<_, String>(0)).map(|rows| rows.flatten().collect()))
                .unwrap_or_default()
        };
        let n = ids.iter().filter(|id| self.requeue(id)).count();
        if n > 0 {
            self.changed();
            self.schedule();
        }
        n
    }

    pub fn remove(&self, id: &str) {
        let Some(job) = self.get(id) else { return };
        let payload = self.payload_of(id);
        let running = self.state.lock().running.contains_key(id);
        if running {
            self.cancel(id);
        }
        let _ = self.deps.db.write().execute("DELETE FROM jobs WHERE id = ?", [id]);
        self.cleanup(id);
        if !running {
            self.released(&job, &payload);
        }
        self.changed();
    }

    pub fn clear_finished(&self) {
        let _ = self.deps.db.write().execute("DELETE FROM jobs WHERE status IN ('done', 'cancelled')", []);
        self.changed();
    }

    pub fn resolve_review(&self, id: &str, choice: ReviewChoice) {
        let Some(job) = self.get(id) else { return };
        let (JobStatus::Review, Some(review)) = (job.status, job.review) else { return };
        // Answering the duplicates question keeps the release chosen before it.
        let choice = match (&review.data.duplicates, review.choice.clone()) {
            (Some(_), Some(prior)) => ReviewChoice { duplicates: choice.duplicates, ..prior },
            _ => choice,
        };
        self.update(
            id,
            JobFields {
                status: Some(JobStatus::Queued),
                review: Some(Some(JobReview { choice: Some(choice), ..review })),
                message: Some(None),
                progress: Some(0.),
                ..Default::default()
            },
            false,
        );
        self.changed();
        self.schedule();
    }

    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        for r in self.state.lock().running.values() {
            r.cancel.cancel();
        }
        self.schedule();
        self.slot_free.notify_all();
    }

    /// Queued and running jobs with their progress (for the taskbar progress bar).
    pub fn active_progress(&self) -> Vec<(String, JobStatus, f64)> {
        self.query("SELECT * FROM jobs WHERE status IN ('queued', 'running')", &[])
            .into_iter()
            .map(|j| (j.id, j.status, j.progress))
            .collect()
    }

    /// Blocks until nothing is queued or running (tests, CLI import).
    pub fn idle(&self, poll: Duration) {
        loop {
            let busy: i64 = self
                .deps
                .db
                .read()
                .query_row("SELECT COUNT(*) FROM jobs WHERE status IN ('queued', 'running')", [], |r| r.get(0))
                .unwrap_or(0);
            if busy == 0 && self.state.lock().running.is_empty() {
                return;
            }
            std::thread::sleep(poll);
        }
    }

    // ---- internals ----

    fn payload_of(&self, id: &str) -> Value {
        self.deps
            .db
            .read()
            .query_row("SELECT payload_json FROM jobs WHERE id = ?", [id], |r| r.get::<_, Option<String>>(0))
            .optional()
            .ok()
            .flatten()
            .flatten()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or(Value::Null)
    }

    fn released(&self, job: &JobInfo, payload: &Value) {
        if let Some(f) = &self.deps.released {
            f(job, payload);
        }
    }

    fn find_active(&self, keys: &[String]) -> Option<JobInfo> {
        if keys.is_empty() {
            return None;
        }
        self.query("SELECT * FROM jobs WHERE status IN ('queued', 'running', 'review')", &[])
            .into_iter()
            .find(|j| j.release_keys.iter().any(|k| keys.contains(k)))
    }

    fn requeue(&self, id: &str) -> bool {
        let Some(job) = self.get(id) else { return false };
        if !job.status.retryable() || self.find_active(&job.release_keys).is_some() {
            return false;
        }
        self.update(
            id,
            JobFields {
                status: Some(JobStatus::Queued),
                error: Some(None),
                message: Some(None),
                progress: Some(0.),
                attempts: Some(0),
                stage: Some(None),
                ..Default::default()
            },
            false,
        );
        self.state.lock().not_before.remove(id);
        true
    }

    fn update(&self, id: &str, f: JobFields, from_progress: bool) {
        // Any other change supersedes throttled progress (and must not be overwritten by it later).
        if !from_progress {
            self.drop_pending_progress(id);
        }
        let mut cols: Vec<&str> = Vec::new();
        let mut vals: Vec<Box<dyn ToSql>> = Vec::new();
        if let Some(v) = f.status {
            cols.push("status = ?");
            vals.push(Box::new(v.as_str()));
        }
        if let Some(v) = f.stage {
            cols.push("stage = ?");
            vals.push(Box::new(v));
        }
        if let Some(v) = f.progress {
            cols.push("progress = ?");
            vals.push(Box::new(v));
        }
        if let Some(v) = f.message {
            cols.push("message = ?");
            vals.push(Box::new(v));
        }
        if let Some(v) = f.error {
            cols.push("error = ?");
            vals.push(Box::new(v));
        }
        if let Some(v) = f.attempts {
            cols.push("attempts = ?");
            vals.push(Box::new(v));
        }
        if let Some(v) = f.report_id {
            cols.push("report_id = ?");
            vals.push(Box::new(v));
        }
        if let Some(v) = f.review {
            cols.push("review_json = ?");
            vals.push(Box::new(v.and_then(|r| serde_json::to_string(&r).ok())));
        }
        cols.push("updated_at = ?");
        vals.push(Box::new(now_ms()));
        vals.push(Box::new(id.to_string()));
        let sql = format!("UPDATE jobs SET {} WHERE id = ?", cols.join(", "));
        let p: Vec<&dyn ToSql> = vals.iter().map(|b| b.as_ref()).collect();
        if let Err(e) = self.deps.db.write().execute(&sql, p.as_slice()) {
            tracing::warn!("import: job update failed: {e}");
        }
        if let Some(job) = self.get(id) {
            self.emit(QueueEvent::Job(Box::new(job)));
        }
    }

    fn drop_pending_progress(&self, id: &str) {
        if let Some(r) = self.state.lock().running.get_mut(id) {
            r.pending = None;
        }
    }

    /// Throttled progress: the first update in an interval goes out at once, later ones in the
    /// same interval are merged and sent when it ends, so the last state always arrives.
    /// Completion (fraction 1) is never delayed.
    fn report_progress(&self, id: &str, f: JobFields) {
        let now = Instant::now();
        let wait = {
            let mut st = self.state.lock();
            let Some(r) = st.running.get_mut(id) else { return };
            let due = r.last_sent.map(|t| t + PROGRESS_INTERVAL).unwrap_or(now);
            if due <= now || f.progress.unwrap_or(0.) >= 1. {
                r.pending = None;
                r.last_sent = Some(now);
                None
            } else {
                r.pending.get_or_insert_with(JobFields::default).merge(f.clone());
                if r.flush_scheduled {
                    return;
                }
                r.flush_scheduled = true;
                Some(due - now)
            }
        };
        let Some(wait) = wait else {
            self.update(id, f, true);
            return;
        };
        let me = self.me.clone();
        let id = id.to_string();
        let _ = std::thread::Builder::new().name("import-progress".into()).spawn(move || {
            std::thread::sleep(wait);
            let Some(q) = me.upgrade() else { return };
            let pending = {
                let mut st = q.state.lock();
                let Some(r) = st.running.get_mut(&id) else { return };
                r.flush_scheduled = false;
                r.last_sent = Some(Instant::now());
                r.pending.take()
            };
            if let Some(p) = pending {
                q.update(&id, p, true);
            }
        });
    }

    fn changed(&self) {
        self.emit(QueueEvent::JobsChanged);
    }

    /// Starts what can start; returns when to look again.
    fn pump(self: &Arc<Self>) -> Option<Instant> {
        if self.stopped.load(Ordering::SeqCst) {
            return None;
        }
        let queued = self.query("SELECT * FROM jobs WHERE status = 'queued' ORDER BY created_at", &[]);
        let now = Instant::now();
        let mut next_wake: Option<Instant> = None;
        let mut wake_at = |t: Instant| next_wake = Some(next_wake.map_or(t, |n| n.min(t)));
        let accepting = self.deps.archive_accepting.as_ref().is_none_or(|f| f());
        let lossless: Vec<String> = self.deps.lossless_sources.iter().map(|s| source_str(*s)).collect();
        let mut held_for_archive = false;
        let mut to_start = Vec::new();
        {
            let mut by_source: HashMap<String, usize> = HashMap::new();
            let st = self.state.lock();
            for id in st.running.keys() {
                if let Some(j) = queued.iter().find(|j| &j.id == id).cloned().or_else(|| self.get(id)) {
                    *by_source.entry(j.source).or_default() += 1;
                }
            }
            let mut archive_msgs = Vec::new();
            for j in &queued {
                if st.running.contains_key(&j.id) {
                    continue;
                }
                let Some(reg) = st.acquirers.get(&j.source) else { continue };
                if st.paused.contains_key(&j.source) {
                    continue;
                }
                if self.deps.archive_accepting.is_some() && (lossless.contains(&j.source) || st.archive_held.contains(&j.id)) {
                    if !accepting {
                        held_for_archive = true;
                        if j.message.as_deref() != Some(ARCHIVE_WAIT) {
                            archive_msgs.push((j.id.clone(), msg(ARCHIVE_WAIT)));
                        }
                        continue;
                    }
                    if j.message.as_deref() == Some(ARCHIVE_WAIT) {
                        archive_msgs.push((j.id.clone(), Some(None)));
                    }
                }
                if let Some(nb) = st.not_before.get(&j.id).copied()
                    && nb > now
                {
                    wake_at(nb);
                    continue;
                }
                let n = by_source.entry(j.source.clone()).or_default();
                if *n >= reg.concurrency {
                    continue;
                }
                *n += 1;
                to_start.push((j.clone(), reg.clone()));
            }
            drop(st);
            for (id, m) in archive_msgs {
                self.update(&id, JobFields { message: m, ..Default::default() }, false);
            }
        }
        for (job, reg) in to_start {
            // Mark it running before the thread starts so the next pump doesn't start it twice.
            self.state
                .lock()
                .running
                .insert(job.id.clone(), Running { cancel: CancelToken::new(), last_sent: None, pending: None, flush_scheduled: false });
            let me = self.clone();
            let name = format!("import-job-{}", &job.id[..8.min(job.id.len())]);
            let _ = std::thread::Builder::new().name(name).spawn(move || me.run(job, reg));
        }
        // Check again for the archive drive.
        if held_for_archive {
            wake_at(now + ARCHIVE_POLL);
        }
        next_wake
    }

    fn with_pipeline_slot<T>(&self, f: impl FnOnce() -> T) -> T {
        let max = self.deps.max_pipelines.max(1);
        {
            let mut g = self.slot_lock.lock();
            while self.state.lock().pipelines >= max {
                self.slot_free.wait(&mut g);
            }
            self.state.lock().pipelines += 1;
        }
        let out = f();
        let _g = self.slot_lock.lock();
        self.state.lock().pipelines -= 1;
        self.slot_free.notify_one();
        out
    }

    fn run(self: Arc<Self>, job: JobInfo, reg: Arc<Registered>) {
        let payload = self.payload_of(&job.id);
        if let Some(skip) = reg.acquirer.skip_reason(&payload) {
            self.state.lock().running.remove(&job.id);
            self.update(
                &job.id,
                JobFields {
                    status: Some(JobStatus::Done),
                    stage: Some(None),
                    progress: Some(1.),
                    message: msg(skip),
                    ..Default::default()
                },
                false,
            );
            self.changed();
            self.schedule();
            return;
        }
        let cancel = self.state.lock().running.get(&job.id).map(|r| r.cancel.clone()).unwrap_or_default();
        self.state.lock().archive_held.remove(&job.id);
        let claim_keys: Vec<String> = job.release_keys.iter().filter(|k| !k.starts_with("import:")).cloned().collect();
        let claims = self.deps.claims.clone();
        if let Some(c) = &claims
            && !claim_keys.is_empty()
            && !c.claim(&claim_keys)
        {
            {
                let mut st = self.state.lock();
                st.running.remove(&job.id);
                st.not_before.insert(job.id.clone(), Instant::now() + Duration::from_secs(600));
            }
            self.update(
                &job.id,
                JobFields { message: msg("Being imported on another device; will check again shortly"), ..Default::default() },
                false,
            );
            self.schedule();
            return;
        }
        let remote = job.source != "import";
        let split = if remote { 0.6 } else { 0.05 };
        self.update(
            &job.id,
            JobFields {
                status: Some(JobStatus::Running),
                stage: Some(Some("acquire".into())),
                progress: Some(0.),
                error: Some(None),
                message: msg(if remote { "Downloading" } else { "Preparing" }),
                ..Default::default()
            },
            false,
        );
        self.changed();

        let result = (|| -> anyhow::Result<(PipelineOutcome, SourceRelease)> {
            let me = Arc::downgrade(&self);
            let id = job.id.clone();
            let progress = Arc::new(move |p: AcquireProgress| {
                if let Some(q) = me.upgrade() {
                    let message = p.message.clone().unwrap_or_else(|| format!("{:?}", p.phase).to_lowercase());
                    q.report_progress(
                        &id,
                        JobFields {
                            progress: Some((p.fraction.unwrap_or(0.) * split).clamp(0., 1.)),
                            message: msg(message),
                            stage: Some(Some("acquire".into())),
                            ..Default::default()
                        },
                    );
                }
            });
            let ctx = AcquireContext {
                staging_dir: self.deps.staging_dir.join(format!("job-{}", job.id)).join("src"),
                progress,
                cancel: cancel.clone(),
            };
            let release = reg.acquirer.acquire(&payload, &ctx)?;
            cancel.check()?;
            self.update(
                &job.id,
                JobFields { stage: Some(Some("process".into())), message: msg("Waiting for a free slot"), ..Default::default() },
                false,
            );
            let me = Arc::downgrade(&self);
            let id = job.id.clone();
            let opts = PipelineOptions {
                job_id: job.id.clone(),
                cancel: cancel.clone(),
                progress: Arc::new(move |f: f64, m: &str| {
                    if let Some(q) = me.upgrade() {
                        q.report_progress(
                            &id,
                            JobFields {
                                progress: Some((split + f * (1. - split)).clamp(0., 1.)),
                                message: msg(m),
                                stage: Some(Some("process".into())),
                                ..Default::default()
                            },
                        );
                    }
                }),
                choice: job.review.as_ref().and_then(|r| r.choice.clone()),
                review_ambiguous: job.source == "import",
                review_duplicates: job.source != "youtube",
            };
            let outcome = self.with_pipeline_slot(|| {
                cancel.check()?;
                (self.deps.process)(&release, &opts)
            })?;
            Ok((outcome, release))
        })();

        match result {
            Ok((PipelineOutcome::Review(review), _)) => self.update(
                &job.id,
                JobFields {
                    status: Some(JobStatus::Review),
                    stage: Some(None),
                    progress: Some(0.),
                    message: msg(if review.duplicates.is_some() { "Already in your library" } else { "Needs review" }),
                    // A duplicates question can follow a release already picked; keep that pick.
                    review: Some(Some(JobReview {
                        choice: if review.duplicates.is_some() { job.review.as_ref().and_then(|r| r.choice.clone()) } else { None },
                        data: review,
                    })),
                    ..Default::default()
                },
                false,
            ),
            Ok((PipelineOutcome::Done { report_id, summary }, release)) => {
                self.update(
                    &job.id,
                    JobFields {
                        status: Some(JobStatus::Done),
                        stage: Some(None),
                        progress: Some(1.),
                        message: msg(summary_line(&summary)),
                        report_id: Some(Some(report_id.clone())),
                        ..Default::default()
                    },
                    false,
                );
                self.emit(QueueEvent::ReportAdded { id: report_id, title: job.title.clone(), summary });
                if let Some(f) = &self.deps.after_done {
                    f(&job, &payload, &release);
                }
                reg.acquirer.after_done(&payload, &release);
                self.cleanup(&job.id);
            }
            Err(e) => self.fail(&job, &e, cancel.is_cancelled()),
        }

        self.state.lock().running.remove(&job.id);
        if let Some(c) = &claims
            && !claim_keys.is_empty()
        {
            c.release(&claim_keys);
        }
        match self.get(&job.id) {
            None => self.released(&job, &payload),
            Some(j) if j.status == JobStatus::Cancelled => self.released(&job, &payload),
            _ => {}
        }
        self.changed();
        self.schedule();
    }

    fn fail(&self, job: &JobInfo, e: &anyhow::Error, aborted: bool) {
        let current = self.get(&job.id);
        let se = source_error(e);
        if aborted
            || current.as_ref().is_some_and(|c| c.status == JobStatus::Cancelled)
            || se.is_some_and(|s| s.kind == SourceErrorKind::Cancelled)
        {
            if let Some(c) = current
                && c.status != JobStatus::Cancelled
            {
                let status = if self.stopped.load(Ordering::SeqCst) { JobStatus::Queued } else { JobStatus::Cancelled };
                self.update(&job.id, JobFields { status: Some(status), stage: Some(None), ..Default::default() }, false);
            }
            return;
        }
        let attempts = current.as_ref().map_or(0, |c| c.attempts) + 1;
        let requeue = |message: String| JobFields {
            status: Some(JobStatus::Queued),
            stage: Some(None),
            progress: Some(0.),
            attempts: Some(attempts),
            message: msg(message),
            ..Default::default()
        };
        let source: Option<SourceKind> = serde_json::from_value(Value::String(job.source.clone())).ok();
        if let Some(se) = se {
            match se.kind {
                SourceErrorKind::Abuse => {
                    if let Some(s) = source {
                        self.pause_source(s, &se.message);
                    }
                    self.update(&job.id, requeue(format!("Paused: {}", se.message)), false);
                    return;
                }
                SourceErrorKind::ArchiveOffline => {
                    // Nothing was written; drop the staged download so it doesn't sit on the main drive.
                    self.state.lock().archive_held.insert(job.id.clone());
                    let mut f = requeue(ARCHIVE_WAIT.into());
                    f.attempts = None;
                    self.update(&job.id, f, false);
                    self.cleanup(&job.id);
                    return;
                }
                SourceErrorKind::Auth => {
                    if let Some(s) = source {
                        self.pause_source(s, LOGIN_REQUIRED);
                    }
                    self.update(&job.id, requeue("Waiting for login".into()), false);
                    return;
                }
                SourceErrorKind::RateLimit => {
                    let delay = se.retry_after_ms.unwrap_or(60_000);
                    self.state.lock().not_before.insert(job.id.clone(), Instant::now() + Duration::from_millis(delay));
                    self.update(&job.id, requeue(format!("Rate limited; retrying in {} s", (delay as f64 / 1000.).round())), false);
                    return;
                }
                SourceErrorKind::Network if attempts <= NETWORK_RETRIES => {
                    let delay = 30 * u64::from(attempts);
                    self.state.lock().not_before.insert(job.id.clone(), Instant::now() + Duration::from_secs(delay));
                    self.update(&job.id, requeue(format!("Network error; retrying in {delay} s")), false);
                    return;
                }
                _ => {}
            }
        }
        tracing::error!("import: job {} failed: {e:#}", job.title);
        self.update(
            &job.id,
            JobFields {
                status: Some(JobStatus::Failed),
                stage: Some(None),
                attempts: Some(attempts),
                error: Some(Some(e.to_string())),
                message: Some(None),
                ..Default::default()
            },
            false,
        );
        self.cleanup(&job.id);
    }

    fn cleanup(&self, id: &str) {
        let _ = std::fs::remove_dir_all(self.deps.staging_dir.join(format!("job-{id}")));
    }
}

fn scheduler(q: Weak<ImportQueueImpl>, rx: Receiver<()>) {
    let mut next: Option<Instant> = Some(Instant::now());
    loop {
        let r = match next {
            Some(t) => rx.recv_deadline(t).map_err(|e| e.is_disconnected()),
            None => rx.recv().map_err(|_| true),
        };
        if r == Err(true) {
            return;
        }
        // Coalesce a burst of wake-ups.
        while rx.try_recv().is_ok() {}
        let Some(q) = q.upgrade() else { return };
        if q.stopped.load(Ordering::SeqCst) {
            return;
        }
        next = q.pump().map(|t| t.max(Instant::now() + Duration::from_millis(50)));
    }
}

impl ImportQueue for ImportQueueImpl {
    fn register_acquirer(&self, source: SourceKind, acquirer: Arc<dyn Acquirer>, concurrency: usize) {
        self.state.lock().acquirers.insert(source_str(source), Arc::new(Registered { acquirer, concurrency: concurrency.max(1) }));
        self.schedule();
    }

    fn enqueue(&self, req: EnqueueRequest) -> String {
        if let Some(existing) = self.find_active(&req.release_keys) {
            return existing.id;
        }
        let id = uuid::Uuid::new_v4().to_string();
        let now = now_ms();
        let r = self.deps.db.write().execute(
            "INSERT INTO jobs(id, source, title, release_keys, payload_json, status, progress, attempts, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, 'queued', 0, 0, ?, ?)",
            params![
                id,
                source_str(req.source),
                req.title,
                serde_json::to_string(&req.release_keys).unwrap_or_else(|_| "[]".into()),
                serde_json::to_string(&req.payload).unwrap_or_else(|_| "null".into()),
                now,
                now
            ],
        );
        if let Err(e) = r {
            tracing::error!("import: enqueue failed: {e}");
        }
        self.changed();
        self.schedule();
        id
    }

    fn active_keys(&self) -> HashMap<String, ActiveState> {
        let mut out = HashMap::new();
        for j in self.query("SELECT * FROM jobs WHERE status IN ('queued', 'running')", &[]) {
            let s = if j.status == JobStatus::Running { ActiveState::Running } else { ActiveState::Queued };
            for k in j.release_keys {
                if out.get(&k) != Some(&ActiveState::Running) {
                    out.insert(k, s);
                }
            }
        }
        out
    }

    fn pause_source(&self, source: SourceKind, reason: &str) {
        let s = source_str(source);
        let paused = {
            let mut st = self.state.lock();
            st.paused.insert(s.clone(), reason.to_string());
            st.paused.clone()
        };
        let _ = kv_set(&self.deps.db.write(), PAUSED_KEY, &paused);
        self.emit(QueueEvent::SourcesChanged(paused));
        tracing::warn!("import: paused {s}: {reason}");
    }

    fn resume_source(&self, source: SourceKind) {
        let s = source_str(source);
        let paused = {
            let mut st = self.state.lock();
            if st.paused.remove(&s).is_none() {
                return;
            }
            st.paused.clone()
        };
        let _ = kv_set(&self.deps.db.write(), PAUSED_KEY, &paused);
        self.emit(QueueEvent::SourcesChanged(paused));
        self.schedule();
    }

    fn resume_after_login(&self, source: SourceKind) {
        if self.state.lock().paused.get(&source_str(source)).map(String::as_str) == Some(LOGIN_REQUIRED) {
            self.resume_source(source);
        }
    }
}

pub fn summary_line(s: &ReportSummary) -> String {
    let mut parts = Vec::new();
    if s.added > 0 {
        parts.push(format!("{} added", s.added));
    }
    if s.upgraded > 0 {
        parts.push(format!("{} upgraded", s.upgraded));
    }
    if s.skipped > 0 {
        parts.push(format!("{} skipped", s.skipped));
    }
    if s.errors > 0 {
        parts.push(format!("{} failed", s.errors));
    }
    if parts.is_empty() { "Nothing to import".into() } else { parts.join(", ") }
}
