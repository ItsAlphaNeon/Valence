//! What the sources need from the rest of the app: in-library lookups for badges, a way to tell the
//! UI something changed (the Electron `ctx.broadcast`), and small shared helpers.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use valence_core::{Env, Settings};
use valence_import::source::ImportQueue;

use serde::{Deserialize, Serialize};
use valence_core::Library;
use valence_core::library::lookup::{BadgeQueryAlbum, BadgeQueryTrack};
use valence_core::model::{InLibraryBadge, InLibraryStatus};

use crate::bandcamp::BandcampStatus;
use crate::tidal::TidalStatus;
use crate::youtube::YoutubeStatus;

/// "Already in library?" lookups (port of the `LibraryLookup` the Electron sources got from the
/// context). Implemented for [`valence_core::Library`]; tests use fakes. Lookup errors are logged
/// and read as "not in library".
pub trait InLibrary: Send + Sync {
    fn match_tracks(&self, tracks: &[BadgeQueryTrack]) -> Vec<bool>;
    fn album_badge(&self, album: &BadgeQueryAlbum) -> InLibraryBadge;
    fn album_badges(&self, albums: &[BadgeQueryAlbum]) -> Vec<InLibraryBadge> {
        albums.iter().map(|a| self.album_badge(a)).collect()
    }
    /// Library tracks credited to each artist.
    fn artist_tracks(&self, names: &[String]) -> Vec<u32> {
        vec![0; names.len()]
    }
    /// Rip tracks per catalog release (HQR_RELEASE tag).
    fn rip_release_counts(&self) -> BTreeMap<String, u32> {
        BTreeMap::new()
    }
    /// YouTube video ids of rips in the library.
    fn youtube_video_ids(&self) -> BTreeSet<String> {
        BTreeSet::new()
    }
    /// Creates or refreshes the library playlist that mirrors a source playlist.
    fn mirror_playlist(&self, _name: &str, _source_key: &str, _tracks: &[BadgeQueryTrack]) {}
}

pub type LibraryHandle = Arc<dyn InLibrary>;

/// A callback with a message (e.g. an abuse signal to pause a source with).
pub type MessageCallback = Arc<dyn Fn(&str) + Send + Sync>;

fn missing(a: &BadgeQueryAlbum) -> InLibraryBadge {
    let total = a.track_count.unwrap_or_else(|| a.tracks.as_ref().map(|t| t.len() as u32).unwrap_or(0));
    InLibraryBadge { status: InLibraryStatus::Missing, have: 0, total }
}

impl InLibrary for Library {
    fn match_tracks(&self, tracks: &[BadgeQueryTrack]) -> Vec<bool> {
        self.lookup().match_tracks(tracks).unwrap_or_else(|e| {
            tracing::warn!("in-library lookup failed: {e}");
            vec![false; tracks.len()]
        })
    }
    fn album_badge(&self, album: &BadgeQueryAlbum) -> InLibraryBadge {
        self.lookup().album_badge(album).unwrap_or_else(|e| {
            tracing::warn!("album badge lookup failed: {e}");
            missing(album)
        })
    }
    fn album_badges(&self, albums: &[BadgeQueryAlbum]) -> Vec<InLibraryBadge> {
        self.lookup().album_badges(albums).unwrap_or_else(|e| {
            tracing::warn!("album badge lookup failed: {e}");
            albums.iter().map(missing).collect()
        })
    }
    fn artist_tracks(&self, names: &[String]) -> Vec<u32> {
        self.lookup().artist_tracks(names).unwrap_or_else(|_| vec![0; names.len()])
    }
    fn rip_release_counts(&self) -> BTreeMap<String, u32> {
        self.lookup().rip_release_counts().unwrap_or_default()
    }
    fn youtube_video_ids(&self) -> BTreeSet<String> {
        self.lookup().youtube_video_ids().unwrap_or_default()
    }
    fn mirror_playlist(&self, name: &str, source_key: &str, tracks: &[BadgeQueryTrack]) {
        if let Err(e) = Library::mirror_playlist(self, name, source_key, tracks) {
            tracing::warn!(source_key, "could not mirror playlist: {e}");
        }
    }
}

/// Everything a source's `register` needs from the app.
#[derive(Clone)]
pub struct SourceDeps {
    pub env: Arc<Env>,
    pub settings: Arc<Settings>,
    pub library: Arc<Library>,
    pub queue: Arc<dyn ImportQueue>,
    pub secrets: crate::secrets::Secrets,
    pub events: EventSink,
    pub login: Arc<dyn crate::login::LoginWindow>,
}

/// Something the UI should react to (the Electron build's broadcasts).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "payload", rename_all = "camelCase")]
pub enum SourceEvent {
    /// `tidal:statusChanged`
    TidalStatus(TidalStatus),
    /// `bandcamp:status-changed`
    BandcampStatus(BandcampStatus),
    /// `bandcamp:collection-updated`: re-request the collection.
    BandcampCollectionUpdated,
    /// `hqrip:catalogUpdated`: re-request the rip catalog.
    HqripCatalogUpdated,
    /// `hqrip:youtubeChanged`
    YoutubeStatus(Box<YoutubeStatus>),
}

/// Receives [`SourceEvent`]s; called from whatever thread made the change.
pub type EventSink = Arc<dyn Fn(SourceEvent) + Send + Sync>;

/// An event sink that drops everything.
pub fn no_events() -> EventSink {
    Arc::new(|_| {})
}

/// `{ status, have, total }` from per-track presence.
pub fn count_badge(have: &[bool]) -> InLibraryBadge {
    let n = have.iter().filter(|h| **h).count() as u32;
    let total = have.len() as u32;
    let status = if n == 0 {
        InLibraryStatus::Missing
    } else if n == total {
        InLibraryStatus::InLibrary
    } else {
        InLibraryStatus::Partial
    };
    InLibraryBadge { status, have: n, total }
}

/// Queue state of a release key, as the UI shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QueueState {
    Queued,
    Running,
}

impl From<valence_import::source::ActiveState> for QueueState {
    fn from(s: valence_import::source::ActiveState) -> Self {
        match s {
            valence_import::source::ActiveState::Queued => QueueState::Queued,
            valence_import::source::ActiveState::Running => QueueState::Running,
        }
    }
}

#[cfg(test)]
pub mod fake {
    //! Fake library and import queue for service tests.

    use std::collections::HashMap;

    use parking_lot::Mutex;
    use valence_core::model::SourceKind;
    use valence_import::source::{Acquirer, ActiveState, EnqueueRequest, ImportQueue};

    use super::*;

    type TrackPred = Box<dyn Fn(&BadgeQueryTrack) -> bool + Send + Sync>;
    type AlbumBadge = Box<dyn Fn(&BadgeQueryAlbum) -> InLibraryBadge + Send + Sync>;

    pub struct FakeLibrary {
        pub track: TrackPred,
        pub album: Option<AlbumBadge>,
        pub rip_counts: BTreeMap<String, u32>,
        pub video_ids: BTreeSet<String>,
        pub mirrored: Mutex<Vec<(String, String, Vec<BadgeQueryTrack>)>>,
        pub album_queries: Mutex<Vec<BadgeQueryAlbum>>,
    }

    impl FakeLibrary {
        pub fn new(track: impl Fn(&BadgeQueryTrack) -> bool + Send + Sync + 'static) -> Self {
            FakeLibrary {
                track: Box::new(track),
                album: None,
                rip_counts: BTreeMap::new(),
                video_ids: BTreeSet::new(),
                mirrored: Mutex::new(Vec::new()),
                album_queries: Mutex::new(Vec::new()),
            }
        }
    }

    impl InLibrary for FakeLibrary {
        fn match_tracks(&self, tracks: &[BadgeQueryTrack]) -> Vec<bool> {
            tracks.iter().map(|t| (self.track)(t)).collect()
        }
        fn album_badge(&self, a: &BadgeQueryAlbum) -> InLibraryBadge {
            self.album_queries.lock().push(a.clone());
            if let Some(f) = &self.album {
                return f(a);
            }
            let tracks = a.tracks.clone().unwrap_or_default();
            let have = tracks.iter().filter(|t| (self.track)(t)).count() as u32;
            let total = a.track_count.unwrap_or(tracks.len() as u32);
            let status = if have == 0 {
                InLibraryStatus::Missing
            } else if have >= total {
                InLibraryStatus::InLibrary
            } else {
                InLibraryStatus::Partial
            };
            InLibraryBadge { status, have, total }
        }
        fn rip_release_counts(&self) -> BTreeMap<String, u32> {
            self.rip_counts.clone()
        }
        fn youtube_video_ids(&self) -> BTreeSet<String> {
            self.video_ids.clone()
        }
        fn mirror_playlist(&self, name: &str, source_key: &str, tracks: &[BadgeQueryTrack]) {
            self.mirrored.lock().push((name.into(), source_key.into(), tracks.to_vec()));
        }
    }

    #[derive(Default)]
    pub struct FakeQueue {
        pub enqueued: Mutex<Vec<EnqueueRequest>>,
        pub active: Mutex<HashMap<String, ActiveState>>,
        pub paused: Mutex<Vec<(SourceKind, String)>>,
        pub resumed: Mutex<Vec<SourceKind>>,
        pub registered: Mutex<Vec<(SourceKind, usize)>>,
    }

    impl FakeQueue {
        pub fn new() -> Arc<Self> {
            Arc::new(Self::default())
        }
        pub fn with_active(active: &[(&str, ActiveState)]) -> Arc<Self> {
            let q = Self::default();
            *q.active.lock() = active.iter().map(|(k, s)| (k.to_string(), *s)).collect();
            Arc::new(q)
        }
        pub fn enqueued(&self) -> Vec<EnqueueRequest> {
            self.enqueued.lock().clone()
        }
    }

    impl ImportQueue for FakeQueue {
        fn register_acquirer(&self, source: SourceKind, _acquirer: Arc<dyn Acquirer>, concurrency: usize) {
            self.registered.lock().push((source, concurrency));
        }
        fn enqueue(&self, req: EnqueueRequest) -> String {
            let mut e = self.enqueued.lock();
            e.push(req);
            format!("job-{}", e.len())
        }
        fn active_keys(&self) -> HashMap<String, ActiveState> {
            self.active.lock().clone()
        }
        fn pause_source(&self, source: SourceKind, reason: &str) {
            self.paused.lock().push((source, reason.to_string()));
        }
        fn resume_source(&self, _source: SourceKind) {}
        fn resume_after_login(&self, source: SourceKind) {
            self.resumed.lock().push(source);
        }
    }
}
