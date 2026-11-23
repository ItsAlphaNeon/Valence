//! Valence metadata: MusicBrainz, AcoustID, Cover Art Archive, LRCLIB lyrics, filename
//! heuristics, genre, mapping, merge and scoring (port of `src/main/metadata`).
//!
//! # Using it
//!
//! ```no_run
//! use valence_metadata::{LyricsQuery, MetadataConfig, MetadataService};
//! let meta = MetadataService::new(MetadataConfig {
//!     cache_dir: Some("C:/Users/me/AppData/Local/Valence/mb-cache".into()),
//!     ..MetadataConfig::default()
//! });
//! // Lyrics for the now-playing view (blocking: call from a background task).
//! let lyrics = meta.lyrics(&LyricsQuery {
//!     artist: "Porter Robinson".into(),
//!     title: "Get Your Wish".into(),
//!     album: Some("Nurture".into()),
//!     duration_ms: 219_000,
//! });
//! if let Some(l) = lyrics {
//!     println!("{}", l.synced.or(l.plain).unwrap_or_default());
//! }
//! ```
//!
//! - [`MetadataService`] is `Send + Sync`; every call is synchronous network I/O, so call it from
//!   background threads. Requests share process-wide rate limiters (MusicBrainz 1 req / 1.1 s,
//!   AcoustID 3/s, LRCLIB 2/s) and an optional on-disk response cache.
//! - Identification: [`MetadataService::identify`] (album or single track) returns an
//!   [`IdentifyResult`] with an auto / review / unmatched verdict, the chosen release, up to five
//!   candidates, mapped album and per-track [`TrackTags`](valence_core::model::TrackTags), and
//!   Cover Art Archive URLs. [`MetadataService::apply_release`] maps a release the user picked.
//! - Pure helpers for the import pipeline: [`heuristics`] (title clean-up, mojibake repair,
//!   folder/filename parsing, loose-file clustering), [`merge::merge_tags`] (field-by-field merge
//!   with provenance) and [`genre::pick_genre`].

pub mod acoustid;
pub mod genre;
pub mod heuristics;
pub mod http;
pub mod identify;
pub mod limiter;
pub mod lookup;
pub mod lyrics;
pub mod mapping;
pub mod merge;
pub mod musicbrainz;
pub mod scoring;
pub mod util;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::RwLock;

pub use acoustid::Fingerprint;
pub use heuristics::{clean_title, cluster_files, fix_mojibake, infer_loose_cluster, sanitize_tags};
pub use http::{Cancel, FileCache, HttpCache, MemoryCache, MetaError, Transport};
pub use identify::{IdentifyInput, IdentifyResult, IdentifyTrackInput};
pub use limiter::{GLOBAL_LIMITERS, LimiterSet, RateLimiter};
pub use lookup::{LookupTrack, TrackChange, TrackLookupResult, lookup_tracks};
pub use lyrics::{LyricsQuery, LyricsResult};
pub use mapping::ReleaseCandidate;
pub use merge::{FieldSource, Layers, MergePolicy, merge_tags};
pub use scoring::MatchStatus;

use http::{HttpDeps, ReqwestTransport, Result};
use musicbrainz::{MbApi, MbClient};

pub const PROJECT_URL: &str = "https://github.com/valence-music-app";

/// How to set the service up.
#[derive(Debug, Clone)]
pub struct MetadataConfig {
    /// MusicBrainz User-Agent contact (e-mail or URL); empty uses the project URL.
    pub contact: String,
    pub app_version: String,
    /// AcoustID API key; None or blank disables fingerprint lookups.
    pub acoustid_key: Option<String>,
    /// fpcalc binary (Chromaprint); None disables fingerprinting.
    pub fpcalc: Option<PathBuf>,
    /// On-disk response cache (the TS `fileCache`); None keeps responses in memory.
    pub cache_dir: Option<PathBuf>,
}

impl Default for MetadataConfig {
    fn default() -> Self {
        Self { contact: String::new(), app_version: env!("CARGO_PKG_VERSION").into(), acoustid_key: None, fpcalc: None, cache_dir: None }
    }
}

/// Search for releases (Import → Needs Review → "Search").
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReleaseSearch {
    pub artist: Option<String>,
    pub album: Option<String>,
    pub barcode: Option<String>,
}

pub struct MetadataService {
    http: HttpDeps,
    limiters: LimiterSet,
    cfg: RwLock<MetadataConfig>,
    /// (contact, app version) the MusicBrainz User-Agent is built from on every request.
    ua: Arc<RwLock<(String, String)>>,
    mb: MbClient,
}

impl MetadataService {
    /// The real network, process-wide rate limits.
    pub fn new(cfg: MetadataConfig) -> Self {
        let cache: Arc<dyn HttpCache> = match &cfg.cache_dir {
            Some(d) => Arc::new(FileCache::new(d)),
            None => Arc::new(MemoryCache::new()),
        };
        Self::with_parts(cfg, Arc::new(ReqwestTransport::default()), Some(cache), GLOBAL_LIMITERS.clone())
    }

    /// Custom transport / cache / limiters (tests replay recorded responses).
    pub fn with_parts(cfg: MetadataConfig, transport: Arc<dyn Transport>, cache: Option<Arc<dyn HttpCache>>, limiters: LimiterSet) -> Self {
        let http = HttpDeps { transport, cache };
        let ua_cfg = Arc::new(RwLock::new((cfg.contact.clone(), cfg.app_version.clone())));
        let ua = ua_cfg.clone();
        let mb = MbClient {
            http: http.clone(),
            limiter: limiters.musicbrainz.clone(),
            user_agent: Arc::new(move || {
                let (contact, version) = ua.read().clone();
                let c = contact.trim();
                format!("Valence/{version} ( {} )", if c.is_empty() { PROJECT_URL } else { c })
            }),
        };
        Self { http, limiters, cfg: RwLock::new(cfg), ua: ua_cfg, mb }
    }

    /// Settings changed (AcoustID key, fpcalc path).
    pub fn set_acoustid_key(&self, key: Option<String>) {
        self.cfg.write().acoustid_key = key;
    }

    /// The MusicBrainz User-Agent contact (setting `metadata.mbContact`); applies to the next request.
    pub fn set_contact(&self, contact: String) {
        self.ua.write().0 = contact.clone();
        self.cfg.write().contact = contact;
    }

    pub fn set_fpcalc(&self, path: Option<PathBuf>) {
        self.cfg.write().fpcalc = path;
    }

    pub fn musicbrainz(&self) -> &dyn MbApi {
        &self.mb
    }

    fn app_user_agent(&self) -> String {
        format!("Valence/{} ( {PROJECT_URL} )", self.cfg.read().app_version)
    }

    /// Chromaprint fingerprint of a file (None without fpcalc or on failure).
    pub fn fingerprint(&self, file: &Path) -> Option<Fingerprint> {
        let bin = self.cfg.read().fpcalc.clone()?;
        acoustid::run_fpcalc(&bin, file, Duration::from_secs(60))
    }

    fn with_deps<T>(&self, f: impl FnOnce(&identify::IdentifyDeps<'_>) -> T) -> T {
        let key = self.cfg.read().acoustid_key.clone().map(|k| k.trim().to_string()).filter(|k| !k.is_empty());
        let lookup = |fp: &Fingerprint, cancel: Option<&Cancel>| {
            acoustid::lookup_acoustid(&self.http, &self.limiters.acoustid, key.as_deref().unwrap_or(""), fp, cancel)
        };
        let fingerprint = |p: &Path| self.fingerprint(p);
        let deps = identify::IdentifyDeps {
            mb: &self.mb,
            acoustid: key.is_some().then_some(&lookup as identify::AcoustidFn<'_>),
            fingerprint: &fingerprint,
        };
        f(&deps)
    }

    /// Identifies an album (several tracks) or a single track.
    pub fn identify(&self, input: &IdentifyInput, cancel: Option<&Cancel>) -> Result<IdentifyResult> {
        self.with_deps(|d| identify::identify_release(d, input, cancel))
    }

    /// The user picked a candidate in Review.
    pub fn apply_release(&self, release_id: &str, input: &IdentifyInput) -> Result<IdentifyResult> {
        self.with_deps(|d| identify::apply_release(d, release_id, input, None))
    }

    pub fn search_releases(&self, q: &ReleaseSearch) -> Result<Vec<ReleaseCandidate>> {
        let rs = match (q.barcode.as_deref().filter(|b| !b.is_empty()), q.album.as_deref().filter(|a| !a.is_empty())) {
            (Some(b), _) => self.mb.releases_by_barcode(b, None)?,
            (None, Some(album)) => self.mb.search_releases(album, q.artist.as_deref().filter(|a| !a.is_empty()), 25, None, None)?,
            _ => Vec::new(),
        };
        Ok(rs.iter().map(|r| mapping::to_candidate(r, r.score.unwrap_or(100.0) / 100.0)).collect())
    }

    /// LRCLIB lyrics (None when there are none or the lookup failed; failures are logged).
    pub fn lyrics(&self, q: &LyricsQuery) -> Option<LyricsResult> {
        match lyrics::fetch_lyrics(&self.http, &self.limiters.lrclib, &self.app_user_agent(), q) {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!("metadata: lyrics lookup failed: {e}");
                None
            }
        }
    }
}

#[cfg(test)]
mod api_tests {
    fn send_sync<T: Send + Sync>() {}

    #[test]
    fn service_is_send_and_sync() {
        send_sync::<crate::MetadataService>();
        send_sync::<crate::IdentifyResult>();
    }
}
