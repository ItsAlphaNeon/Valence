//! UI-facing Bandcamp operations (status, collection cache, badges, enqueueing). One method per
//! `bandcamp:*` IPC handler of the Electron build.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use parking_lot::Mutex;
use valence_core::library::lookup::{BadgeQueryAlbum, BadgeQueryTrack};
use valence_core::model::{InLibraryBadge, InLibraryStatus, SourceKind};
use valence_import::source::{ActiveState, CancelToken, EnqueueRequest, ImportQueue, SourceError, SourceErrorKind};

use super::acquirer::{BandcampPayload, fetch_tralbum};
use super::client::BandcampClient;
use super::ipc::*;
use super::mapper::{art_url, release_key};
use super::parse::{BcCollectionItem, BcTrack, BcTralbum, FanIdentity};
use super::session::BandcampAuth;
use crate::clock::SharedClock;
use crate::context::{EventSink, LibraryHandle, SourceEvent};

pub struct BandcampServiceDeps {
    pub library: LibraryHandle,
    pub queue: Arc<dyn ImportQueue>,
    pub events: EventSink,
    pub client: Arc<BandcampClient>,
    pub auth: Arc<dyn BandcampAuth>,
    pub clock: SharedClock,
    /// Collection cache lifetime. Default 10 min.
    pub ttl_ms: u64,
}

#[derive(Clone)]
struct Cache {
    items: Vec<BcCollectionItem>,
    fetched_at: u64,
    signature: String,
}

fn signature_of(items: &[BcCollectionItem]) -> String {
    items
        .iter()
        .map(|i| format!("{}:{}:{}:{}", i.key, i.hidden as u8, i.downloadable as u8, i.redownload_url.is_some() as u8))
        .collect::<Vec<_>>()
        .join(",")
}

/// The Bandcamp source as the UI sees it. Methods block on the network; call them off the UI thread.
pub struct BandcampService {
    d: BandcampServiceDeps,
    identity: Mutex<Option<FanIdentity>>,
    cache: Mutex<Option<Cache>>,
    load_lock: Mutex<()>,
    tralbums: Mutex<HashMap<String, BcTralbum>>,
}

fn logged_out() -> BandcampStatus {
    BandcampStatus { logged_in: false, fan_id: None, username: None }
}

impl BandcampService {
    pub fn new(d: BandcampServiceDeps) -> Self {
        BandcampService {
            d,
            identity: Mutex::new(None),
            cache: Mutex::new(None),
            load_lock: Mutex::new(()),
            tralbums: Mutex::new(HashMap::new()),
        }
    }

    fn notify(&self) {
        (self.d.events)(SourceEvent::BandcampCollectionUpdated);
    }

    /// `bandcamp:status`: from the cookie, then the homepage identity.
    pub fn status(&self) -> BandcampStatus {
        if !self.d.auth.is_logged_in() {
            *self.identity.lock() = None;
            return logged_out();
        }
        let cached = self.identity.lock().clone();
        let id = match cached {
            Some(i) => i,
            None => match self.d.client.identity(&CancelToken::new()) {
                Ok(Some(i)) => {
                    *self.identity.lock() = Some(i.clone());
                    i
                }
                // Cookie present but the homepage shows no fan: the session is dead.
                Ok(None) => return logged_out(),
                Err(e) if e.kind == SourceErrorKind::Auth => return logged_out(),
                Err(e) => {
                    tracing::warn!("bandcamp: could not read identity: {}", e.message);
                    return BandcampStatus { logged_in: true, fan_id: None, username: None };
                }
            },
        };
        BandcampStatus { logged_in: true, fan_id: id.fan_id, username: id.username }
    }

    fn announce(&self, s: BandcampStatus) -> BandcampStatus {
        (self.d.events)(SourceEvent::BandcampStatus(s.clone()));
        if s.logged_in {
            self.d.queue.resume_after_login(SourceKind::Bandcamp);
        }
        s
    }

    /// `bandcamp:login`: opens the login window and blocks until it closes or the login lands.
    pub fn login(&self) -> Result<BandcampStatus, SourceError> {
        let ok = self.d.auth.login()?;
        self.reset();
        let status = self.status();
        if ok {
            self.notify();
        }
        Ok(self.announce(status))
    }

    /// `bandcamp:logout`
    pub fn logout(&self) -> BandcampStatus {
        self.d.auth.logout();
        self.reset();
        self.notify();
        self.announce(logged_out())
    }

    fn reset(&self) {
        *self.identity.lock() = None;
        *self.cache.lock() = None;
        self.tralbums.lock().clear();
    }

    fn load(&self, refresh: bool) -> Result<Cache, SourceError> {
        let fresh = |c: &Option<Cache>| c.as_ref().filter(|c| self.d.clock.now_ms().saturating_sub(c.fetched_at) < self.d.ttl_ms).cloned();
        if !refresh && let Some(c) = fresh(&self.cache.lock()) {
            return Ok(c);
        }
        // One fetch at a time.
        let _g = self.load_lock.lock();
        if !refresh && let Some(c) = fresh(&self.cache.lock()) {
            return Ok(c);
        }
        let status = self.status();
        let Some(fan_id) = status.fan_id.filter(|_| status.logged_in) else {
            return Err(SourceError::new(SourceErrorKind::Auth, "Not logged in to Bandcamp"));
        };
        let items = self.d.client.collection(fan_id, &CancelToken::new())?;
        let next = Cache { signature: signature_of(&items), items, fetched_at: self.d.clock.now_ms() };
        let prev = self.cache.lock().replace(next.clone());
        if prev.is_some_and(|p| p.signature != next.signature) {
            self.notify();
        }
        Ok(next)
    }

    fn track_query(i: &BcCollectionItem, t: &BcTrack) -> BadgeQueryTrack {
        BadgeQueryTrack {
            bandcamp_track_id: Some(t.track_id.to_string()),
            title: Some(t.title.clone()),
            artist: Some(t.artist.clone().filter(|a| !a.is_empty()).unwrap_or_else(|| i.artist.clone())),
            album_artist: Some(i.artist.clone()),
            album: Some(i.title.clone()),
            duration_ms: (t.duration_ms != 0).then_some(t.duration_ms as f64),
            ..Default::default()
        }
    }

    fn badge_query(i: &BcCollectionItem, tracks: Option<&[BcTrack]>) -> BadgeQueryAlbum {
        let mut q = BadgeQueryAlbum {
            bandcamp_album_id: Some(i.tralbum_id.to_string()),
            album_artist: Some(i.artist.clone()),
            title: Some(i.title.clone()),
            ..Default::default()
        };
        let single;
        let list: Option<&[BcTrack]> = match tracks.or(i.tracks.as_deref()).filter(|t| !t.is_empty()) {
            Some(t) => Some(t),
            None if i.tralbum_type == TralbumType::Track => {
                single = [BcTrack { track_id: i.tralbum_id, title: i.title.clone(), track_num: 1, artist: None, duration_ms: 0 }];
                Some(&single)
            }
            None => None,
        };
        match list {
            Some(l) => {
                q.track_count = Some(l.len() as u32);
                q.tracks = Some(l.iter().map(|t| Self::track_query(i, t)).collect());
            }
            None => q.track_count = i.track_count,
        }
        q
    }

    fn summary(i: &BcCollectionItem, badge: InLibraryBadge, active: &HashMap<String, ActiveState>) -> BandcampItemSummary {
        BandcampItemSummary {
            key: i.key.clone(),
            item_type: i.item_type,
            tralbum_type: i.tralbum_type,
            tralbum_id: i.tralbum_id,
            title: i.title.clone(),
            artist: i.artist.clone(),
            item_url: i.item_url.clone(),
            art_url: i.art_id.map(|a| art_url(a, 2)),
            purchased: i.purchased.clone(),
            hidden: i.hidden,
            preorder: i.preorder,
            physical_only: i.physical_only,
            downloadable: i.downloadable,
            track_count: i.track_count,
            badge,
            queue: active.get(&release_key(i.tralbum_type, i.tralbum_id)).map(|s| (*s).into()),
        }
    }

    fn summaries(&self, items: &[BcCollectionItem]) -> Vec<BandcampItemSummary> {
        let badges = if items.is_empty() {
            Vec::new()
        } else {
            self.d.library.album_badges(&items.iter().map(|i| Self::badge_query(i, None)).collect::<Vec<_>>())
        };
        let active = self.d.queue.active_keys();
        items
            .iter()
            .enumerate()
            .map(|(n, i)| {
                let b = badges.get(n).copied().unwrap_or(InLibraryBadge {
                    status: InLibraryStatus::Missing,
                    have: 0,
                    total: i.track_count.unwrap_or(0),
                });
                Self::summary(i, b, &active)
            })
            .collect()
    }

    /// `bandcamp:collection`: every purchase with badges; cached ~10 minutes unless `refresh`.
    pub fn collection(&self, refresh: bool) -> Result<BandcampCollection, SourceError> {
        let c = self.load(refresh)?;
        Ok(BandcampCollection { items: self.summaries(&c.items), fetched_at: c.fetched_at })
    }

    fn find(&self, key: &str) -> Result<BcCollectionItem, SourceError> {
        if let Some(i) = self.load(false)?.items.into_iter().find(|i| i.key == key) {
            return Ok(i);
        }
        self.load(true)?
            .items
            .into_iter()
            .find(|i| i.key == key)
            .ok_or_else(|| SourceError::new(SourceErrorKind::Unavailable, format!("Bandcamp purchase {key} not found in the collection")))
    }

    /// `bandcamp:item`: one purchase with its tracklist (from the release page) and track badges.
    pub fn item(&self, key: &str) -> Result<BandcampItemDetail, SourceError> {
        let item = self.find(key)?;
        let mut tralbum = self.tralbums.lock().get(key).cloned();
        if tralbum.is_none()
            && let Some(url) = &item.item_url
        {
            match fetch_tralbum(&self.d.client, url, &CancelToken::new()) {
                Ok(t) => {
                    self.tralbums.lock().insert(key.to_string(), t.clone());
                    tralbum = Some(t);
                }
                Err(e) => tracing::warn!(url, "bandcamp: release page unreadable: {}", e.message),
            }
        }
        let tracks: Vec<BcTrack> = match &tralbum {
            Some(t) if !t.tracks.is_empty() => t.tracks.clone(),
            _ => item.tracks.clone().unwrap_or_default(),
        };
        let badge = self.d.library.album_badge(&Self::badge_query(&item, Some(&tracks)));
        let in_lib = if tracks.is_empty() {
            Vec::new()
        } else {
            self.d.library.match_tracks(&tracks.iter().map(|t| Self::track_query(&item, t)).collect::<Vec<_>>())
        };
        let mut summary = Self::summary(&item, badge, &self.d.queue.active_keys());
        if !tracks.is_empty() {
            summary.track_count = Some(tracks.len() as u32);
        }
        Ok(BandcampItemDetail {
            summary,
            tracks: tracks
                .iter()
                .enumerate()
                .map(|(n, t)| BandcampTrackSummary {
                    track_id: t.track_id,
                    track_num: t.track_num,
                    title: t.title.clone(),
                    artist: t.artist.clone().filter(|a| !a.is_empty()).unwrap_or_else(|| item.artist.clone()),
                    duration_ms: t.duration_ms,
                    in_library: in_lib.get(n).copied().unwrap_or(false),
                })
                .collect(),
            release_date: tralbum.as_ref().and_then(|t| t.release_date.clone()),
            label: tralbum.as_ref().and_then(|t| t.label.clone()),
            tags: tralbum.as_ref().map(|t| t.tags.clone()).filter(|t| !t.is_empty()),
        })
    }

    fn enqueue(&self, i: &BcCollectionItem) -> Result<String, SourceError> {
        let Some(url) = i.redownload_url.clone().filter(|_| i.downloadable) else {
            let why = if i.preorder {
                "is a pre-order"
            } else if i.physical_only {
                "has no digital download"
            } else {
                "has no download link"
            };
            return Err(SourceError::new(SourceErrorKind::Unavailable, format!("{} — {} {why}", i.artist, i.title)));
        };
        let payload = BandcampPayload {
            item_key: i.key.clone(),
            sale_item_type: i.sale_item_type.clone(),
            sale_item_id: i.sale_item_id,
            redownload_url: url,
            item_url: i.item_url.clone(),
            tralbum_id: Some(i.tralbum_id),
            tralbum_type: Some(i.tralbum_type),
        };
        Ok(self.d.queue.enqueue(EnqueueRequest {
            source: SourceKind::Bandcamp,
            title: format!("{} — {}", i.artist, i.title),
            release_keys: vec![release_key(i.tralbum_type, i.tralbum_id)],
            payload: serde_json::to_value(payload).unwrap_or_default(),
        }))
    }

    /// `bandcamp:download`: enqueues one purchase; returns the import job id.
    pub fn download(&self, key: &str) -> Result<String, SourceError> {
        let id = self.enqueue(&self.find(key)?)?;
        self.notify();
        Ok(id)
    }

    /// `bandcamp:downloadAllMissing`: enqueues every downloadable purchase not fully in the library;
    /// returns how many were enqueued.
    pub fn download_all_missing(&self) -> Result<u32, SourceError> {
        let items = self.load(false)?.items;
        let candidates: Vec<&BcCollectionItem> = items.iter().filter(|i| i.downloadable).collect();
        let badges = if candidates.is_empty() {
            Vec::new()
        } else {
            self.d.library.album_badges(&candidates.iter().map(|i| Self::badge_query(i, None)).collect::<Vec<_>>())
        };
        let active = self.d.queue.active_keys();
        let mut seen = HashSet::new();
        let mut count = 0;
        for (n, i) in candidates.iter().enumerate() {
            let rk = release_key(i.tralbum_type, i.tralbum_id);
            if badges.get(n).is_some_and(|b| b.status == InLibraryStatus::InLibrary) || active.contains_key(&rk) || !seen.insert(rk) {
                continue;
            }
            self.enqueue(i)?;
            count += 1;
        }
        if count > 0 {
            self.notify();
        }
        Ok(count)
    }

    /// Fresh redownload link for a purchase (forces a collection refresh).
    pub fn redownload_url_for(&self, item_key: &str) -> Option<String> {
        self.load(true).ok()?.items.into_iter().find(|i| i.key == item_key)?.redownload_url
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bandcamp::client::RateGate;
    use crate::bandcamp::testdata::{fixture, fixture_json};
    use crate::clock::manual::ManualClock;
    use crate::context::fake::{FakeLibrary, FakeQueue};
    use crate::http::fake::{FakeHttp, html, json};
    use serde_json::Value;
    use std::sync::atomic::{AtomicBool, Ordering};

    struct Auth(AtomicBool);
    impl BandcampAuth for Auth {
        fn is_logged_in(&self) -> bool {
            self.0.load(Ordering::SeqCst)
        }
        fn login(&self) -> Result<bool, SourceError> {
            self.0.store(true, Ordering::SeqCst);
            Ok(true)
        }
        fn logout(&self) {
            self.0.store(false, Ordering::SeqCst);
        }
    }

    struct Setup {
        svc: BandcampService,
        http: Arc<FakeHttp>,
        events: Arc<Mutex<Vec<SourceEvent>>>,
        queue: Arc<FakeQueue>,
        library: Arc<FakeLibrary>,
        page1: Arc<Mutex<Value>>,
        auth: Arc<Auth>,
    }

    fn setup(albums_in: &[&str], tracks_in: &[&str], active: &[(&str, ActiveState)]) -> Setup {
        let page1 = Arc::new(Mutex::new(fixture_json("collection-1.json")));
        let p1 = page1.clone();
        let http = FakeHttp::one(move |c| {
            if c.path() == "/" {
                return Some(html(200, &fixture("homepage.html")));
            }
            if c.path().ends_with("/collection_items") {
                let body: Value = serde_json::from_str(&c.body).unwrap();
                return Some(json(
                    200,
                    &if body["older_than_token"] == "1700000000:2002:t::" { fixture_json("collection-2.json") } else { p1.lock().clone() },
                ));
            }
            if c.path().ends_with("/hidden_items") {
                return Some(json(200, &fixture_json("hidden-1.json")));
            }
            (c.url.host_str() == Some("synthlabel.bandcamp.com")).then(|| html(200, &fixture("album-page.html")))
        });
        let albums: Vec<String> = albums_in.iter().map(|s| s.to_string()).collect();
        let tracks: Vec<String> = tracks_in.iter().map(|s| s.to_string()).collect();
        let mut lib = FakeLibrary::new(move |q| tracks.contains(&q.bandcamp_track_id.clone().unwrap_or_default()));
        lib.album = Some(Box::new(move |q| {
            let total = q.track_count.unwrap_or(0);
            if albums.contains(&q.bandcamp_album_id.clone().unwrap_or_default()) {
                InLibraryBadge { status: InLibraryStatus::InLibrary, have: total, total }
            } else {
                InLibraryBadge { status: InLibraryStatus::Missing, have: 0, total }
            }
        }));
        let library = Arc::new(lib);
        let queue = FakeQueue::with_active(active);
        let events: Arc<Mutex<Vec<SourceEvent>>> = Arc::default();
        let ev = events.clone();
        let clock = ManualClock::new(1_700_000_000_000);
        let client = Arc::new(BandcampClient::new(http.clone(), Arc::new(RateGate::standard(clock.clone())), clock.clone(), None, None));
        let auth = Arc::new(Auth(AtomicBool::new(true)));
        let svc = BandcampService::new(BandcampServiceDeps {
            library: library.clone(),
            queue: queue.clone(),
            events: Arc::new(move |e| ev.lock().push(e)),
            client,
            auth: auth.clone(),
            clock,
            ttl_ms: 10 * 60_000,
        });
        Setup { svc, http, events, queue, library, page1, auth }
    }

    fn api_calls(h: &FakeHttp) -> usize {
        h.calls().iter().filter(|c| c.path().contains("/api/")).count()
    }

    fn collection_updates(s: &Setup) -> usize {
        s.events.lock().iter().filter(|e| matches!(e, SourceEvent::BandcampCollectionUpdated)).count()
    }

    #[test]
    fn status_from_cookie_and_identity() {
        let s = setup(&[], &[], &[]);
        assert_eq!(s.svc.status(), BandcampStatus { logged_in: true, fan_id: Some(5550001), username: Some("synthfan".into()) });
        s.auth.0.store(false, Ordering::SeqCst);
        assert_eq!(s.svc.status(), BandcampStatus { logged_in: false, fan_id: None, username: None });
    }

    #[test]
    fn lists_items_with_badges_and_caches() {
        let s = setup(&["1001"], &[], &[("bc:track:2002", ActiveState::Running)]);
        let c = s.svc.collection(false).unwrap();
        assert_eq!(c.items.iter().map(|i| i.key.as_str()).collect::<Vec<_>>(), vec!["a9001", "t9002", "p9003", "p9004", "a9005", "a9006"]);
        let by = |k: &str| c.items.iter().find(|i| i.key == k).unwrap().clone();
        let a = by("a9001");
        assert_eq!(a.badge, InLibraryBadge { status: InLibraryStatus::InLibrary, have: 3, total: 3 });
        assert!(a.downloadable);
        assert_eq!(a.art_url.as_deref(), Some("https://f4.bcbits.com/img/a111_2.jpg"));
        assert_eq!(a.track_count, Some(3));
        assert_eq!((by("t9002").tralbum_type, by("t9002").queue), (TralbumType::Track, Some(crate::context::QueueState::Running)));
        assert!(by("a9006").hidden);
        assert!(by("p9003").physical_only && !by("p9003").downloadable);
        let q = s.library.album_queries.lock().iter().find(|q| q.bandcamp_album_id.as_deref() == Some("1001")).cloned().unwrap();
        assert_eq!(
            (q.album_artist.as_deref(), q.title.as_deref(), q.track_count),
            (Some("Synth Artist"), Some("Synthetic Album"), Some(3))
        );
        assert_eq!(
            q.tracks.unwrap().iter().map(|t| t.bandcamp_track_id.clone().unwrap()).collect::<Vec<_>>(),
            vec!["7001", "7002", "7003"]
        );

        let n = api_calls(&s.http);
        s.svc.collection(false).unwrap();
        assert_eq!(api_calls(&s.http), n);
        s.svc.collection(true).unwrap();
        assert_eq!(api_calls(&s.http), 2 * n);
        assert_eq!(collection_updates(&s), 0);
    }

    #[test]
    fn notifies_when_a_refresh_changes_the_list() {
        let s = setup(&[], &[], &[]);
        s.svc.collection(false).unwrap();
        let mut p1 = fixture_json("collection-1.json");
        let first = p1["items"][0].clone();
        p1["items"] = Value::Array(vec![first]);
        *s.page1.lock() = p1;
        s.svc.collection(true).unwrap();
        assert_eq!(collection_updates(&s), 1);
    }

    #[test]
    fn item_with_tracks_from_the_album_page() {
        let s = setup(&[], &["7002"], &[]);
        let d = s.svc.item("a9001").unwrap();
        assert_eq!(d.summary.key, "a9001");
        assert_eq!(d.release_date.as_deref(), Some("2023-09-05"));
        assert_eq!(d.label.as_deref(), Some("Synth Label"));
        assert_eq!(d.tags, Some(vec!["electronic".into(), "ambient".into(), "Berlin".into()]));
        let t: Vec<(u32, &str, &str, bool)> =
            d.tracks.iter().map(|x| (x.track_num, x.title.as_str(), x.artist.as_str(), x.in_library)).collect();
        assert_eq!(
            t,
            vec![
                (1, "Opening & \"Intro\"", "Synth Artist", false),
                (2, "Café Noir", "Guest Singer", true),
                (3, "Closing Theme", "Synth Artist", false)
            ]
        );
    }

    #[test]
    fn enqueues_downloads_with_the_payload() {
        let s = setup(&[], &[], &[]);
        assert_eq!(s.svc.download("a9001").unwrap(), "job-1");
        let e = &s.queue.enqueued()[0];
        assert_eq!(e.source, SourceKind::Bandcamp);
        assert_eq!(e.title, "Synth Artist — Synthetic Album");
        assert_eq!(e.release_keys, vec!["bc:album:1001"]);
        assert_eq!(
            e.payload,
            serde_json::json!({
                "itemKey": "a9001", "saleItemType": "a", "saleItemId": 9001,
                "redownloadUrl": "https://bandcamp.com/download?from=collection&payment_id=1&sig=aaa&sitem_id=9001",
                "itemUrl": "https://synthlabel.bandcamp.com/album/synthetic-album", "tralbumId": 1001, "tralbumType": "album"
            })
        );
        let e = s.svc.download("p9003").unwrap_err();
        assert!(e.kind == SourceErrorKind::Unavailable && e.message.contains("no digital download"));
        let e = s.svc.download("a9005").unwrap_err();
        assert!(e.kind == SourceErrorKind::Unavailable && e.message.contains("pre-order"));
        assert_eq!(s.svc.download("zzz").unwrap_err().kind, SourceErrorKind::Unavailable);
    }

    #[test]
    fn download_all_missing_skips_present_queued_preorder_physical() {
        let s = setup(&["1001"], &[], &[("bc:track:2002", ActiveState::Queued)]);
        assert_eq!(s.svc.download_all_missing().unwrap(), 2);
        assert_eq!(
            s.queue.enqueued().iter().map(|e| e.release_keys[0].clone()).collect::<Vec<_>>(),
            vec!["bc:album:4100", "bc:album:6006"]
        );
        assert_eq!(collection_updates(&s), 1);
    }

    #[test]
    fn logout_clears_and_refuses_the_collection() {
        let s = setup(&[], &[], &[]);
        s.svc.collection(false).unwrap();
        assert_eq!(s.svc.logout(), BandcampStatus { logged_in: false, fan_id: None, username: None });
        assert_eq!(collection_updates(&s), 1);
        assert_eq!(s.svc.collection(false).unwrap_err().kind, SourceErrorKind::Auth);
    }
}
