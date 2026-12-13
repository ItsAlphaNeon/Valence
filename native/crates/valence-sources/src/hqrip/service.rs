//! Rip album catalog (highquality.rip + SGFR): cached on disk, refreshed daily, with in-library
//! badges from the HQR_RELEASE tag. Folder details (track count, cover) are filled in slowly on a
//! background thread so the catalog page never fires 150 Drive requests at once.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use valence_core::model::{InLibraryBadge, InLibraryStatus, SourceKind};
use valence_import::source::{CancelToken, EnqueueRequest, ImportQueue, SourceError, SourceErrorKind};

use super::acquirer::HqripPayload;
use super::catalog::{CatalogRelease, fetch_album_index, fetch_sgfr, release_folder};
use super::drive::DriveClient;
use super::ipc::*;
use super::parse::{COVER_RE, DriveFileKind, drive_file_kind, pick_format};
use crate::clock::SharedClock;
use crate::context::{EventSink, LibraryHandle, SourceEvent};
use crate::http::Http;

const TTL: u64 = 24 * 3_600_000;
const DETAILS_TTL: u64 = 7 * 24 * 3_600_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Details {
    track_count: u32,
    cover_id: Option<String>,
    listed_at: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct CacheFile {
    releases: Vec<CatalogRelease>,
    fetched_at: u64,
    details: BTreeMap<String, Details>,
}

fn drive_thumb(id: &str) -> String {
    format!(
        "https://drive.google.com/thumbnail?id={}&sz=w400",
        percent_encoding::utf8_percent_encode(id, percent_encoding::NON_ALPHANUMERIC)
    )
}

pub fn badge_for(have: u32, total: Option<u32>) -> InLibraryBadge {
    if have == 0 {
        return InLibraryBadge { status: InLibraryStatus::Missing, have: 0, total: total.unwrap_or(0) };
    }
    if let Some(t) = total.filter(|t| *t != 0 && have < *t) {
        return InLibraryBadge { status: InLibraryStatus::Partial, have, total: t };
    }
    InLibraryBadge { status: InLibraryStatus::InLibrary, have, total: total.filter(|t| *t != 0).unwrap_or(have) }
}

pub struct HqripServiceDeps {
    pub library: LibraryHandle,
    pub queue: Arc<dyn ImportQueue>,
    pub events: EventSink,
    pub http: Http,
    pub drive: Arc<DriveClient>,
    pub clock: SharedClock,
    /// `<dataDir>/cache/hqrip-catalog.json` (the Electron build's cache file).
    pub cache_file: PathBuf,
    /// List folders without details in the background (off in tests).
    pub fill_details: bool,
}

/// The rip album catalog as the UI sees it.
pub struct HqripService {
    d: HqripServiceDeps,
    cache: Mutex<CacheFile>,
    fetch_lock: Mutex<()>,
    detailing: AtomicBool,
    stopped: AtomicBool,
    last_error: Mutex<Option<String>>,
}

impl HqripService {
    pub fn new(d: HqripServiceDeps) -> Arc<Self> {
        let cache = std::fs::read_to_string(&d.cache_file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        Arc::new(HqripService {
            d,
            cache: Mutex::new(cache),
            fetch_lock: Mutex::new(()),
            detailing: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            last_error: Mutex::new(None),
        })
    }

    fn write(&self) {
        let text = match serde_json::to_string(&*self.cache.lock()) {
            Ok(t) => t,
            Err(_) => return,
        };
        let r = (|| {
            if let Some(dir) = self.d.cache_file.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(&self.d.cache_file, text)
        })();
        if let Err(e) = r {
            tracing::warn!("hqrip: could not save the catalog cache: {e}");
        }
    }

    /// Stops the background folder listing.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
    }

    /// `hqrip:catalog`: releases with badges and queue state. Refreshes from the sites when stale
    /// or asked to; a failed refresh with a cached catalog returns the cache with `error` set.
    pub fn catalog(self: &Arc<Self>, refresh: bool) -> Result<HqrCatalog, SourceError> {
        let stale = {
            let c = self.cache.lock();
            refresh || c.releases.is_empty() || self.d.clock.now_ms().saturating_sub(c.fetched_at) > TTL
        };
        if stale {
            match self.fetch() {
                Ok(()) => *self.last_error.lock() = None,
                Err(e) => {
                    *self.last_error.lock() = Some(e.message.clone());
                    if self.cache.lock().releases.is_empty() {
                        return Err(e);
                    }
                }
            }
        }
        if self.d.fill_details {
            self.spawn_fill_details();
        }
        Ok(HqrCatalog { releases: self.summaries(), fetched_at: self.cache.lock().fetched_at, error: self.last_error.lock().clone() })
    }

    fn fetch(&self) -> Result<(), SourceError> {
        let _g = self.fetch_lock.lock();
        let cancel = CancelToken::new();
        let http = &self.d.http;
        let (albums, sgfr) = std::thread::scope(|s| {
            let a = s.spawn(|| fetch_album_index(http, &cancel));
            let g = s.spawn(|| fetch_sgfr(http, &cancel));
            let fail = || Err(SourceError::new(SourceErrorKind::Network, "rip catalog fetch failed"));
            (a.join().unwrap_or_else(|_| fail()), g.join().unwrap_or_else(|_| fail()))
        });
        let albums = albums?;
        let sgfr = sgfr.unwrap_or_else(|e| {
            tracing::warn!("hqrip: SGFR list unavailable: {}", e.message);
            self.cache.lock().releases.iter().filter(|r| r.collection == HqrCollection::Sgfr).cloned().collect()
        });
        {
            let mut c = self.cache.lock();
            c.releases = albums.into_iter().chain(sgfr).collect();
            c.fetched_at = self.d.clock.now_ms();
        }
        self.write();
        Ok(())
    }

    /// The catalog with current badges and queue state (no network).
    pub fn summaries(&self) -> Vec<HqrRelease> {
        let counts = self.d.library.rip_release_counts();
        let active = self.d.queue.active_keys();
        let c = self.cache.lock();
        c.releases
            .iter()
            .map(|r| {
                let d = c.details.get(&r.id);
                let total = d.map(|d| d.track_count);
                HqrRelease {
                    id: r.id.clone(),
                    collection: r.collection,
                    title: r.title.clone(),
                    catalog_number: r.catalog_number.clone(),
                    sgfr_type: r.sgfr_type,
                    folders: r.folders.clone(),
                    cover: r.cover.clone().or_else(|| d.and_then(|d| d.cover_id.as_deref()).map(drive_thumb)),
                    bandcamp_url: r.bandcamp_url.clone(),
                    track_count: total,
                    format: pick_format(&r.folders),
                    badge: badge_for(counts.get(&r.id).copied().unwrap_or(0), total),
                    queue: active.get(&r.id).map(|s| (*s).into()),
                }
            })
            .collect()
    }

    /// Remembers what a folder listing found (from a download or the background pass).
    pub fn note_listed(&self, release_id: &str, track_count: u32, cover_id: Option<String>) {
        self.cache.lock().details.insert(release_id.to_string(), Details { track_count, cover_id, listed_at: self.d.clock.now_ms() });
        self.write();
        (self.d.events)(SourceEvent::HqripCatalogUpdated);
    }

    fn spawn_fill_details(self: &Arc<Self>) {
        if self.detailing.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = self.clone();
        let spawned = std::thread::Builder::new().name("hqrip-details".into()).spawn(move || {
            me.fill_details();
            me.detailing.store(false, Ordering::SeqCst);
        });
        if spawned.is_err() {
            self.detailing.store(false, Ordering::SeqCst);
        }
    }

    /// Lists folders without details, one at a time with a pause, until all are known.
    fn fill_details(&self) {
        let releases = self.cache.lock().releases.clone();
        let cancel = CancelToken::new();
        let mut n = 0;
        for r in releases {
            if self.stopped.load(Ordering::SeqCst) {
                return;
            }
            let fresh =
                self.cache.lock().details.get(&r.id).is_some_and(|d| self.d.clock.now_ms().saturating_sub(d.listed_at) < DETAILS_TTL);
            if fresh {
                continue;
            }
            let Some(folder) = release_folder(&r) else { continue };
            match self.d.drive.list_tree(&folder, &cancel, 3) {
                Ok((_, files)) => {
                    let audio = files.iter().filter(|f| drive_file_kind(&f.entry.name) == DriveFileKind::Audio).count() as u32;
                    let cover = files.iter().find(|f| COVER_RE.is_match(&f.path)).map(|f| f.entry.id.clone());
                    self.cache
                        .lock()
                        .details
                        .insert(r.id.clone(), Details { track_count: audio, cover_id: cover, listed_at: self.d.clock.now_ms() });
                }
                Err(e) => {
                    tracing::warn!("hqrip: could not list {}: {}", r.title, e.message);
                    // Drive pushing back: stop for now; the next catalog open continues.
                    if matches!(e.kind, SourceErrorKind::RateLimit | SourceErrorKind::Abuse) {
                        break;
                    }
                }
            }
            n += 1;
            if n % 8 == 0 {
                self.write();
                (self.d.events)(SourceEvent::HqripCatalogUpdated);
            }
            std::thread::sleep(std::time::Duration::from_millis(1200));
        }
        if n > 0 {
            self.write();
            (self.d.events)(SourceEvent::HqripCatalogUpdated);
        }
    }

    fn payload_for(r: &CatalogRelease) -> Option<HqripPayload> {
        Some(HqripPayload {
            release_id: r.id.clone(),
            collection: r.collection,
            title: r.title.clone(),
            folder_id: release_folder(r)?,
            catalog_number: r.catalog_number.clone(),
        })
    }

    /// `hqrip:download`: queues one rip album.
    pub fn download(&self, release_id: &str) -> Result<HqrDownloadResult, SourceError> {
        let r = self.cache.lock().releases.iter().find(|x| x.id == release_id).cloned().ok_or_else(|| {
            SourceError::new(SourceErrorKind::Unavailable, "That rip album is no longer in the catalog; refresh and try again")
        })?;
        let payload = Self::payload_for(&r)
            .ok_or_else(|| SourceError::new(SourceErrorKind::Unavailable, "That rip album has no downloadable folder"))?;
        let short = if r.collection == HqrCollection::Sgfr { "SGFR" } else { "SiIvaGunner" };
        let title = format!("{short} · {}", r.title);
        let job_id = self.d.queue.enqueue(EnqueueRequest {
            source: SourceKind::Hqrip,
            title: title.clone(),
            release_keys: vec![r.id.clone()],
            payload: serde_json::to_value(payload).unwrap_or_default(),
        });
        Ok(HqrDownloadResult { job_id, release_keys: vec![r.id], title })
    }

    /// `hqrip:downloadAllMissing`: queues every album of a collection not fully in the library.
    pub fn download_all_missing(&self, collection: HqrCollection) -> HqrDownloadAllResult {
        let mut res = HqrDownloadAllResult::default();
        for s in self.summaries() {
            if s.collection != collection || s.format.is_none() {
                continue;
            }
            if s.queue.is_some() {
                res.already_queued += 1;
            } else if s.badge.status == InLibraryStatus::InLibrary {
                res.already_in_library += 1;
            } else if let Ok(r) = self.download(&s.id) {
                res.job_ids.push(r.job_id);
                res.queued += 1;
            }
        }
        res
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::manual::ManualClock;
    use crate::context::fake::{FakeLibrary, FakeQueue};
    use crate::hqrip::testdata::fx;
    use crate::http::fake::{FakeHttp, html, with_headers};

    #[test]
    fn builds_the_catalog_with_badges_and_queues_downloads() {
        let http = FakeHttp::one(|c| {
            Some(if c.url.host_str() == Some("highquality.rip") {
                html(200, &fx("albums.html"))
            } else if c.path() == "/albumpage.js" {
                with_headers(200, &[], fx("sgfr-albumpage.js"))
            } else if c.path() == "/sgfr-0016/index.html" {
                html(200, &fx("sgfr-0016.html"))
            } else if c.path() == "/sgfr-s0003/index.html" {
                html(200, &fx("sgfr-s0003.html"))
            } else {
                html(404, "missing")
            })
        });
        let dir = tempfile::tempdir().unwrap();
        let mut lib = FakeLibrary::new(|_| false);
        lib.rip_counts.insert("sgfr:0016".into(), 12);
        let queue = FakeQueue::new();
        let clock = ManualClock::new(1_700_000_000_000);
        let svc = HqripService::new(HqripServiceDeps {
            library: Arc::new(lib),
            queue: queue.clone(),
            events: crate::context::no_events(),
            http: http.clone(),
            drive: Arc::new(DriveClient::new(http, clock.clone(), 0)),
            clock,
            cache_file: dir.path().join("cache").join("hqrip-catalog.json"),
            fill_details: false,
        });
        let cat = svc.catalog(false).unwrap();
        assert_eq!(cat.releases.iter().filter(|r| r.collection == HqrCollection::SiIvaGunner).count(), 6);
        let mut sgfr: Vec<&HqrRelease> = cat.releases.iter().filter(|r| r.collection == HqrCollection::Sgfr).collect();
        sgfr.sort_by(|a, b| a.id.cmp(&b.id));
        assert_eq!(sgfr.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), vec!["sgfr:0016", "sgfr:s0003"]);
        let r = sgfr[0];
        assert_eq!(r.catalog_number.as_deref(), Some("SGFR-0016"));
        assert_eq!(r.cover.as_deref(), Some("https://sgfr.highquality.rip/sgfr-0016/bc.jpg"));
        assert_eq!(r.format, Some(super::super::parse::DriveFormat::Flac));
        assert_eq!((r.badge.status, r.badge.have), (InLibraryStatus::InLibrary, 12));
        assert!(dir.path().join("cache").join("hqrip-catalog.json").exists());

        svc.note_listed("sgfr:0016", 40, None);
        assert_eq!(
            svc.summaries().iter().find(|r| r.id == "sgfr:0016").unwrap().badge,
            InLibraryBadge { status: InLibraryStatus::Partial, have: 12, total: 40 }
        );

        let d = svc.download("sgfr:s0003").unwrap();
        assert_eq!(d.release_keys, vec!["sgfr:s0003"]);
        let e = &queue.enqueued()[0];
        assert_eq!(e.source, SourceKind::Hqrip);
        assert_eq!(e.payload["releaseId"], "sgfr:s0003");
        assert_eq!(e.payload["collection"], "SGFR");
        assert_eq!(e.payload["folderId"], "1nGL7DnBHdopry69OzoA5Ejyn0btiYYYD");
        assert_eq!(e.payload["catalogNumber"], "SGFR-S0003");
        let all = svc.download_all_missing(HqrCollection::SiIvaGunner);
        assert_eq!(all.queued, 6);
        assert!(queue.enqueued()[1..].iter().all(|e| e.payload["collection"] == "SiIvaGunner"));
        svc.stop();
    }

    #[test]
    fn badges_count_downloaded_tracks_against_the_total() {
        assert_eq!(badge_for(0, Some(10)), InLibraryBadge { status: InLibraryStatus::Missing, have: 0, total: 10 });
        assert_eq!(badge_for(3, Some(10)), InLibraryBadge { status: InLibraryStatus::Partial, have: 3, total: 10 });
        assert_eq!(badge_for(10, Some(10)).status, InLibraryStatus::InLibrary);
        assert_eq!(badge_for(4, None), InLibraryBadge { status: InLibraryStatus::InLibrary, have: 4, total: 4 });
    }
}
