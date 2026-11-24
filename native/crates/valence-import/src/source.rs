//! Contract between source adapters (TIDAL, Bandcamp, rips, YouTube, loose files) and the import
//! pipeline (port of `src/main/import/source-types.ts` and the acquirer half of `context.ts`).
//!
//! A source "acquires" a release into a staging directory on a worker thread and hands the
//! pipeline a [`SourceRelease`] whose tracks point at local files. Source metadata is
//! authoritative for identity fields. Everything here is blocking; acquirers call
//! [`AcquireContext::check`] between steps so a cancel lands quickly.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use valence_core::model::{SourceKind, TrackTags};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceArtwork {
    /// Local file already downloaded into staging (preferred).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<PathBuf>,
    /// Remote URL the pipeline may fetch if `file` is absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Fallback URLs tried in order if `url` fails.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fallback_urls: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceTrack {
    /// Absolute path of the acquired audio file in staging.
    pub file: PathBuf,
    /// Source-provided tags (title, artist(s), track/disc numbers, ISRC, ids, lyrics…).
    pub tags: TrackTags,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// Raw source JSON for this track (stored in the archive's source.json).
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub raw: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceRelease {
    pub source: SourceKind,
    /// Keys identifying this release for claims/dedupe, e.g. "tidal:album:123", "upc:0123…", "bc:album:999".
    pub release_keys: Vec<String>,
    /// Tags common to every track (album, albumartist, date, label, barcode, copyright, genre…).
    pub album_tags: TrackTags,
    pub tracks: Vec<SourceTrack>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artwork: Option<SourceArtwork>,
    /// Non-audio files (PDF booklets, images) to keep in the archive's extras/ folder.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extras: Vec<PathBuf>,
    /// Raw source JSON for the release.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub raw: Value,
    /// Human-readable label for the import report, e.g. "TIDAL · Artist — Album".
    pub title: String,
    /// Skip MusicBrainz/AcoustID identification and lyrics lookups. Rips need this: their titles
    /// and fingerprints match the real game soundtracks they parody.
    #[serde(default)]
    pub skip_lookups: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AcquirePhase {
    Resolving,
    Downloading,
    Waiting,
    Processing,
    Done,
    Error,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcquireProgress {
    pub phase: AcquirePhase,
    /// 0..1
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fraction: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track_index: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track_count: Option<usize>,
}

impl AcquireProgress {
    pub fn new(phase: AcquirePhase) -> Self {
        AcquireProgress { phase, fraction: None, message: None, track_index: None, track_count: None }
    }
    pub fn message(mut self, m: impl Into<String>) -> Self {
        self.message = Some(m.into());
        self
    }
    pub fn fraction(mut self, f: f64) -> Self {
        self.fraction = Some(f.clamp(0., 1.));
        self
    }
    pub fn track(mut self, index: usize, count: usize) -> Self {
        self.track_index = Some(index);
        self.track_count = Some(count);
        self
    }
}

/// What went wrong, so the queue can decide what to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SourceErrorKind {
    /// Needs (re)login: the queue pauses the source with [`LOGIN_REQUIRED`].
    Auth,
    /// Item not streamable/downloadable; skip it.
    Unavailable,
    /// Protected stream; refused, never circumvented.
    Drm,
    /// Back off and retry later (`retry_after_ms`).
    RateLimit,
    /// Provider signalled abuse/suspension: stop the whole source.
    Abuse,
    Network,
    Parse,
    Cancelled,
    /// Lossless masters have nowhere to go yet; wait for the archive drive.
    ArchiveOffline,
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{message}")]
pub struct SourceError {
    pub message: String,
    pub kind: SourceErrorKind,
    pub retry_after_ms: Option<u64>,
}

impl SourceError {
    pub fn new(kind: SourceErrorKind, message: impl Into<String>) -> Self {
        SourceError { message: message.into(), kind, retry_after_ms: None }
    }
    pub fn rate_limit(message: impl Into<String>, retry_after_ms: Option<u64>) -> Self {
        SourceError { message: message.into(), kind: SourceErrorKind::RateLimit, retry_after_ms }
    }
    pub fn cancelled() -> Self {
        Self::new(SourceErrorKind::Cancelled, "Cancelled")
    }
}

/// Any error an acquirer returns; a [`SourceError`] inside it keeps its kind, anything else is
/// treated as a plain failure (shown, retryable by hand).
pub type AcquireResult<T> = anyhow::Result<T>;

/// Finds a [`SourceError`] anywhere in an error chain.
pub fn source_error(e: &anyhow::Error) -> Option<&SourceError> {
    e.chain().find_map(|c| c.downcast_ref::<SourceError>())
}

/// Pause reason the queue uses for auth failures; a fresh login clears it.
pub const LOGIN_REQUIRED: &str = "Login required";

/// Shared cancel flag (an `AbortSignal`).
#[derive(Debug, Clone, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
    /// The shared flag, for helpers that take one (ffmpeg runs, metadata lookups).
    pub fn flag(&self) -> Arc<AtomicBool> {
        self.0.clone()
    }
    /// `Err(Cancelled)` once cancelled.
    pub fn check(&self) -> Result<(), SourceError> {
        if self.is_cancelled() { Err(SourceError::cancelled()) } else { Ok(()) }
    }
    /// Sleeps up to `ms`, waking early (with `Err(Cancelled)`) on cancel.
    pub fn sleep(&self, ms: u64) -> Result<(), SourceError> {
        let end = std::time::Instant::now() + std::time::Duration::from_millis(ms);
        loop {
            self.check()?;
            let now = std::time::Instant::now();
            if now >= end {
                return Ok(());
            }
            std::thread::sleep((end - now).min(std::time::Duration::from_millis(100)));
        }
    }
}

pub type ProgressFn = Arc<dyn Fn(AcquireProgress) + Send + Sync>;

/// Handed to an acquirer for one job.
#[derive(Clone)]
pub struct AcquireContext {
    /// Empty folder for this job; deleted after the pipeline is done with it.
    pub staging_dir: PathBuf,
    pub progress: ProgressFn,
    pub cancel: CancelToken,
}

impl AcquireContext {
    pub fn progress(&self, p: AcquireProgress) {
        (self.progress)(p)
    }
    pub fn cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }
    pub fn check(&self) -> Result<(), SourceError> {
        self.cancel.check()
    }
}

/// A source's downloader. `payload` is the JSON the source enqueued (jobs survive restarts).
/// Runs on a queue worker thread.
pub trait Acquirer: Send + Sync {
    fn acquire(&self, payload: &Value, ctx: &AcquireContext) -> AcquireResult<SourceRelease>;

    /// Asked just before a job starts, however long it waited: a reason ends the job as done,
    /// with that message and without downloading anything.
    fn skip_reason(&self, _payload: &Value) -> Option<String> {
        None
    }

    /// Runs once a job of this source imported successfully (e.g. to renumber a season album).
    fn after_done(&self, _payload: &Value, _release: &SourceRelease) {}
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnqueueRequest {
    pub source: SourceKind,
    pub title: String,
    /// Keys used for "already queued/in library" checks, e.g. ["tidal:album:123"].
    pub release_keys: Vec<String>,
    /// Handed back to the registered acquirer.
    pub payload: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ActiveState {
    Queued,
    Running,
}

/// What sources may do with the import queue (implemented by the queue in this crate).
pub trait ImportQueue: Send + Sync {
    /// `concurrency`: how many jobs of this source run at once.
    fn register_acquirer(&self, source: SourceKind, acquirer: Arc<dyn Acquirer>, concurrency: usize);
    /// Returns the job id.
    fn enqueue(&self, req: EnqueueRequest) -> String;
    /// Release keys currently queued or running (for "Queued/Downloading" badges).
    fn active_keys(&self) -> std::collections::HashMap<String, ActiveState>;
    fn pause_source(&self, source: SourceKind, reason: &str);
    fn resume_source(&self, source: SourceKind);
    /// Resumes a source paused only because its login lapsed (not, e.g., an abuse stop).
    fn resume_after_login(&self, source: SourceKind);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_error_survives_context() {
        let e: anyhow::Error = anyhow::Error::new(SourceError::new(SourceErrorKind::Auth, "expired")).context("TIDAL");
        assert_eq!(source_error(&e).map(|s| s.kind), Some(SourceErrorKind::Auth));
    }

    #[test]
    fn release_roundtrips_as_camel_case() {
        let r = SourceRelease {
            source: SourceKind::Tidal,
            release_keys: vec!["tidal:album:1".into()],
            album_tags: TrackTags::default(),
            tracks: vec![],
            artwork: None,
            extras: vec![],
            raw: Value::Null,
            title: "T".into(),
            skip_lookups: true,
        };
        let v = serde_json::to_value(&r).unwrap();
        assert!(v.get("releaseKeys").is_some() && v.get("skipLookups").is_some());
        assert_eq!(serde_json::from_value::<SourceRelease>(v).unwrap(), r);
    }
}
