//! UI-facing TIDAL operations (browse with in-library badges, enqueueing downloads). One method per
//! `tidal:*` IPC handler of the Electron build.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde_json::json;
use valence_core::model::SourceKind;
use valence_core::shared::artist_credit::join_credit;
use valence_import::source::{ActiveState, CancelToken, EnqueueRequest, ImportQueue, SourceError, SourceErrorKind};

use super::api::{ArtistAlbumFilter, FavoriteKind, TidalApi};
use super::ipc::*;
use super::links::{NUMERIC_RE, UUID_RE, parse_tidal_link};
use super::mapper::{full_title, main_artists, map_album_tags, release_keys, to_badge_query_album, to_badge_query_track};
use super::summaries::{album_summary, artist_summary, playlist_summary, track_summary};
use super::types::{TidalAlbum, TidalArtist, TidalTrack};
use crate::context::{LibraryHandle, QueueState, count_badge};

/// What the service needs from the auth layer.
pub trait TidalAuthLike: Send + Sync {
    fn status(&self) -> TidalStatus;
    fn login(&self) -> Result<TidalStatus, SourceError>;
    fn logout(&self);
}

impl TidalAuthLike for super::auth::TidalAuth {
    fn status(&self) -> TidalStatus {
        super::auth::TidalAuth::status(self)
    }
    fn login(&self) -> Result<TidalStatus, SourceError> {
        super::auth::TidalAuth::login(self)
    }
    fn logout(&self) {
        super::auth::TidalAuth::logout(self)
    }
}

pub struct TidalServiceDeps {
    pub queue: Arc<dyn ImportQueue>,
    pub library: LibraryHandle,
    pub auth: Arc<dyn TidalAuthLike>,
    pub api: Arc<TidalApi>,
    /// Called after login/logout (e.g. to clear the browse cache).
    pub on_session_change: Option<crate::tidal::StatusCallback>,
}

/// The TIDAL source as the UI sees it. Every method blocks on the network; call them off the UI
/// thread. Errors are [`SourceError`]s (`kind` says why: `Auth` means "log in again").
pub struct TidalService {
    d: TidalServiceDeps,
}

fn parse_err(m: String) -> SourceError {
    SourceError::new(SourceErrorKind::Parse, m)
}

fn numeric_id(id: &str, what: &str) -> Result<String, SourceError> {
    let s = id.trim();
    if !NUMERIC_RE.is_match(s) {
        return Err(parse_err(format!("Invalid TIDAL {what} id: {s}")));
    }
    Ok(s.to_string())
}

fn playlist_id(id: &str) -> Result<String, SourceError> {
    let s = id.trim();
    if !UUID_RE.is_match(s) {
        return Err(parse_err(format!("Invalid TIDAL playlist id: {s}")));
    }
    Ok(s.to_lowercase())
}

type Active = HashMap<String, ActiveState>;

fn album_queue(a: &TidalAlbum, k: &Active) -> Option<QueueState> {
    k.get(&format!("tidal:album:{}", a.id)).or_else(|| a.upc.as_ref().and_then(|u| k.get(&format!("upc:{u}")))).map(|s| (*s).into())
}

fn track_queue(t: &TidalTrack, k: &Active) -> Option<QueueState> {
    k.get(&format!("tidal:track:{}", t.id))
        .or_else(|| t.album.as_ref().and_then(|a| k.get(&format!("tidal:album:{}", a.id))))
        .map(|s| (*s).into())
}

fn joined<T>(r: std::thread::Result<Result<T, SourceError>>) -> Result<T, SourceError> {
    r.unwrap_or_else(|_| Err(SourceError::new(SourceErrorKind::Network, "TIDAL request failed")))
}

fn track_title(t: &TidalTrack) -> String {
    format!(
        "TIDAL · {} — {}",
        join_credit(&main_artists(t.artists.as_deref(), t.artist.as_ref())),
        full_title(Some(&t.title), t.version.as_deref())
    )
}

impl TidalService {
    pub fn new(d: TidalServiceDeps) -> Self {
        TidalService { d }
    }

    fn keys(&self) -> Active {
        self.d.queue.active_keys()
    }

    fn albums(&self, list: &[TidalAlbum]) -> Vec<TidalAlbumSummary> {
        let badges = self.d.library.album_badges(&list.iter().map(|a| to_badge_query_album(a, None)).collect::<Vec<_>>());
        let k = self.keys();
        list.iter().zip(badges).map(|(a, b)| album_summary(a, b, album_queue(a, &k))).collect()
    }

    fn tracks(&self, list: &[TidalTrack], album: Option<&TidalAlbum>) -> (Vec<bool>, Vec<TidalTrackSummary>) {
        let have = if list.is_empty() {
            Vec::new()
        } else {
            self.d.library.match_tracks(&list.iter().map(|t| to_badge_query_track(t, album.map(Into::into))).collect::<Vec<_>>())
        };
        let k = self.keys();
        let items =
            list.iter().enumerate().map(|(i, t)| track_summary(t, have.get(i).copied().unwrap_or(false), track_queue(t, &k))).collect();
        (have, items)
    }

    fn artists(&self, list: &[TidalArtist]) -> Vec<TidalArtistSummary> {
        let n = self.d.library.artist_tracks(&list.iter().map(|a| a.name.clone()).collect::<Vec<_>>());
        list.iter().enumerate().map(|(i, a)| artist_summary(a, n.get(i).copied().unwrap_or(0))).collect()
    }

    fn changed(&self) -> TidalStatus {
        let s = self.d.auth.status();
        if let Some(cb) = &self.d.on_session_change {
            cb(&s);
        }
        s
    }

    /// `tidal:status`
    pub fn status(&self) -> TidalStatus {
        self.d.auth.status()
    }

    /// `tidal:login`: opens the login window and blocks until it is done.
    pub fn login(&self) -> Result<TidalStatus, SourceError> {
        self.d.auth.login()?;
        Ok(self.changed())
    }

    /// `tidal:logout`
    pub fn logout(&self) -> TidalStatus {
        self.d.auth.logout();
        self.changed()
    }

    /// `tidal:favorites`: one page (limit 1–100) of the user's favorites of a kind.
    pub fn favorites(&self, kind: TidalFavoriteKind, offset: u32, limit: u32) -> Result<TidalFavorites, SourceError> {
        let limit = limit.clamp(1, 100);
        if kind == TidalFavoriteKind::Playlists {
            let all = self.d.api.playlists()?;
            let items = all.iter().skip(offset as usize).take(limit as usize).map(|p| playlist_summary(p, None)).collect();
            return Ok(TidalFavorites::Playlists(TidalPageResult { items, offset, limit, total: all.len() as u32 }));
        }
        macro_rules! page {
            ($ty:ty, $fk:expr) => {{
                let page = self.d.api.favorites::<$ty>($fk, offset, limit)?;
                let total = page.total_number_of_items;
                let raw: Vec<$ty> = page.items.into_iter().filter_map(|f| f.item).collect();
                (raw, page.offset.unwrap_or(offset), page.limit.unwrap_or(limit), total)
            }};
        }
        Ok(match kind {
            TidalFavoriteKind::Albums => {
                let (raw, o, l, t) = page!(TidalAlbum, FavoriteKind::Albums);
                let items = self.albums(&raw);
                TidalFavorites::Albums(TidalPageResult { total: t.unwrap_or(items.len() as u32), items, offset: o, limit: l })
            }
            TidalFavoriteKind::Tracks => {
                let (raw, o, l, t) = page!(TidalTrack, FavoriteKind::Tracks);
                let items = self.tracks(&raw, None).1;
                TidalFavorites::Tracks(TidalPageResult { total: t.unwrap_or(items.len() as u32), items, offset: o, limit: l })
            }
            _ => {
                let (raw, o, l, t) = page!(TidalArtist, FavoriteKind::Artists);
                let items = self.artists(&raw);
                TidalFavorites::Artists(TidalPageResult { total: t.unwrap_or(items.len() as u32), items, offset: o, limit: l })
            }
        })
    }

    /// `tidal:search`. Empty `types` searches everything.
    pub fn search(&self, query: &str, types: &[TidalSearchType]) -> Result<TidalSearchResult, SourceError> {
        let q = query.trim();
        if q.is_empty() {
            return Ok(TidalSearchResult::default());
        }
        let types = if types.is_empty() { &TidalSearchType::ALL[..] } else { types };
        let r = self.d.api.search(q, types, 25)?;
        let top_hit = r.top_hit.as_ref().and_then(|h| {
            let kind = match h.kind.as_str() {
                "ARTISTS" => TidalLinkKind::Artist,
                "ALBUMS" => TidalLinkKind::Album,
                "TRACKS" => TidalLinkKind::Track,
                "PLAYLISTS" => TidalLinkKind::Playlist,
                _ => return None,
            };
            let id = h.value.uuid.clone().or_else(|| h.value.id.map(|i| i.to_string()))?;
            Some(TidalLink { kind, id })
        });
        Ok(TidalSearchResult {
            artists: self.artists(&r.artists.map(|p| p.items).unwrap_or_default()),
            albums: self.albums(&r.albums.map(|p| p.items).unwrap_or_default()),
            tracks: self.tracks(&r.tracks.map(|p| p.items).unwrap_or_default(), None).1,
            playlists: r.playlists.map(|p| p.items).unwrap_or_default().iter().map(|p| playlist_summary(p, None)).collect(),
            top_hit,
        })
    }

    /// `tidal:album`
    pub fn album(&self, id: &str) -> Result<TidalAlbumDetail, SourceError> {
        let aid = numeric_id(id, "album")?;
        let cancel = CancelToken::new();
        let album = self.d.api.album(&aid, &cancel)?;
        let list = self.d.api.album_tracks(&aid, &cancel)?;
        let (_, tracks) = self.tracks(&list, Some(&album));
        let badge = self.d.library.album_badge(&to_badge_query_album(&album, Some(&list)));
        Ok(TidalAlbumDetail { album: album_summary(&album, badge, album_queue(&album, &self.keys())), tracks })
    }

    /// `tidal:artist`
    pub fn artist(&self, id: &str) -> Result<TidalArtistDetail, SourceError> {
        let aid = numeric_id(id, "artist")?;
        let api = &self.d.api;
        let (artist, main, eps, comps) = std::thread::scope(|s| {
            let a = s.spawn(|| api.artist(&aid));
            let m = s.spawn(|| api.artist_albums(&aid, None));
            let e = s.spawn(|| api.artist_albums(&aid, Some(ArtistAlbumFilter::EpsAndSingles)));
            let c = s.spawn(|| api.artist_albums(&aid, Some(ArtistAlbumFilter::Compilations)));
            (joined(a.join()), joined(m.join()), joined(e.join()), joined(c.join()))
        });
        let artist = artist?;
        Ok(TidalArtistDetail {
            artist: self.artists(std::slice::from_ref(&artist)).remove(0),
            albums: self.albums(&main?),
            eps_and_singles: self.albums(&eps?),
            compilations: self.albums(&comps?),
        })
    }

    /// `tidal:playlist`
    pub fn playlist(&self, uuid: &str) -> Result<TidalPlaylistDetail, SourceError> {
        let pid = playlist_id(uuid)?;
        let pl = self.d.api.playlist(&pid)?;
        let list = self.d.api.playlist_tracks(&pid)?;
        let (have, tracks) = self.tracks(&list, None);
        Ok(TidalPlaylistDetail { playlist: playlist_summary(&pl, Some(count_badge(&have))), tracks })
    }

    /// `tidal:track` (for pasted track links)
    pub fn track(&self, id: &str) -> Result<TidalTrackSummary, SourceError> {
        let t = self.d.api.track(&numeric_id(id, "track")?, &CancelToken::new())?;
        Ok(self.tracks(std::slice::from_ref(&t), None).1.remove(0))
    }

    /// `tidal:resolveLink`
    pub fn resolve_link(&self, url: &str) -> Option<TidalLink> {
        parse_tidal_link(url, TidalLinkKind::Album)
    }

    /// `tidal:download`: queues an album (optionally only its missing tracks) or one track.
    pub fn download(&self, req: &TidalDownloadRequest) -> Result<TidalDownloadResult, SourceError> {
        match req.kind {
            TidalDownloadKind::Album => {
                let id = numeric_id(&req.id, "album")?;
                let album = self.d.api.album(&id, &CancelToken::new())?;
                let tags = map_album_tags(&album, &[]);
                let title = format!(
                    "TIDAL · {} — {}{}",
                    tags.albumartist.as_deref().unwrap_or("Unknown Artist"),
                    tags.album.as_deref().unwrap_or(""),
                    if req.only_missing { " (missing tracks)" } else { "" }
                );
                let rk = release_keys(album.id, album.upc.as_deref(), None);
                let job_id = self.d.queue.enqueue(EnqueueRequest {
                    source: SourceKind::Tidal,
                    title: title.clone(),
                    release_keys: rk.clone(),
                    payload: json!({ "kind": "album", "id": id, "onlyMissing": req.only_missing }),
                });
                Ok(TidalDownloadResult { job_id, title, release_keys: rk })
            }
            TidalDownloadKind::Track => {
                let id = numeric_id(&req.id, "track")?;
                let track = self.d.api.track(&id, &CancelToken::new())?;
                let title = track_title(&track);
                // Only the track key: an album key here would collide with sibling track jobs.
                let rk = vec![format!("tidal:track:{id}")];
                let job_id = self.d.queue.enqueue(EnqueueRequest {
                    source: SourceKind::Tidal,
                    title: title.clone(),
                    release_keys: rk.clone(),
                    payload: json!({ "kind": "track", "id": id }),
                });
                Ok(TidalDownloadResult { job_id, title, release_keys: rk })
            }
        }
    }

    /// `tidal:downloadPlaylist`: queues every missing streamable track once, then mirrors the
    /// playlist into the library.
    pub fn download_playlist(&self, uuid: &str) -> Result<TidalPlaylistDownloadResult, SourceError> {
        let pid = playlist_id(uuid)?;
        let pl = self.d.api.playlist(&pid)?;
        let list = self.d.api.playlist_tracks(&pid)?;
        let queries: Vec<_> = list.iter().map(|t| to_badge_query_track(t, None)).collect();
        let have = if list.is_empty() { Vec::new() } else { self.d.library.match_tracks(&queries) };
        let active = self.keys();
        let mut res = TidalPlaylistDownloadResult::default();
        let mut seen = HashSet::new();
        for (i, t) in list.iter().enumerate() {
            let id = t.id.to_string();
            if !seen.insert(id.clone()) {
                continue;
            }
            if have.get(i).copied().unwrap_or(false) {
                res.already_in_library += 1;
            } else if !t.streamable() {
                res.unavailable += 1;
            } else if active.contains_key(&format!("tidal:track:{id}"))
                || t.album.as_ref().is_some_and(|a| active.contains_key(&format!("tidal:album:{}", a.id)))
            {
                res.already_queued += 1;
            } else {
                res.job_ids.push(self.d.queue.enqueue(EnqueueRequest {
                    source: SourceKind::Tidal,
                    title: track_title(t),
                    release_keys: vec![format!("tidal:track:{id}")],
                    payload: json!({ "kind": "track", "id": id }),
                }));
                res.queued += 1;
            }
        }
        self.d.library.mirror_playlist(&pl.title, &format!("tidal:playlist:{pid}"), &queries);
        Ok(res)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::manual::ManualClock;
    use crate::context::fake::{FakeLibrary, FakeQueue};
    use crate::http::fake::{FakeHttp, json};
    use crate::tidal::client::{AuthProvider, TidalClient, TidalClientDeps};
    use crate::tidal::config::TidalConfig;
    use crate::tidal::testdata::fixture;
    use serde_json::Value;
    use valence_core::model::{InLibraryBadge, InLibraryStatus};

    const UUID: &str = "0f0b1c2d-3e4f-5a6b-7c8d-9e0fa1b2c3d4";

    struct A;
    impl AuthProvider for A {
        fn access_token(&self) -> Result<String, SourceError> {
            Ok("tok".into())
        }
        fn refresh(&self, _: Option<&str>) -> Result<String, SourceError> {
            Ok("tok".into())
        }
        fn session(&self) -> Option<(String, String)> {
            Some(("42".into(), "US".into()))
        }
    }
    struct Auth;
    impl TidalAuthLike for Auth {
        fn status(&self) -> TidalStatus {
            TidalStatus { logged_in: true, user_id: Some("42".into()), country_code: Some("US".into()) }
        }
        fn login(&self) -> Result<TidalStatus, SourceError> {
            Ok(self.status())
        }
        fn logout(&self) {}
    }

    fn setup(in_library: &[&str], active: &[(&str, ActiveState)]) -> (TidalService, Arc<FakeQueue>, Arc<FakeLibrary>) {
        let album = fixture("album-multidisc.json");
        let tracks: Vec<Value> = fixture("album-multidisc-tracks.json")["items"].as_array().unwrap().clone();
        let http = FakeHttp::one(move |c| {
            let p = c.path();
            let page = |items: Vec<Value>| {
                json(200, &serde_json::json!({ "limit": 100, "offset": 0, "totalNumberOfItems": items.len(), "items": items }))
            };
            Some(match p {
                "/v1/albums/100" => json(200, &album),
                "/v1/albums/100/tracks" => page(tracks.clone()),
                "/v1/tracks/1002" => json(200, &tracks[1]),
                "/v1/users/42/favorites/albums" => json(
                    200,
                    &serde_json::json!({ "limit": 50, "offset": 0, "totalNumberOfItems": 1, "items": [{ "created": "x", "item": album }] }),
                ),
                "/v1/search" => json(
                    200,
                    &serde_json::json!({ "albums": { "items": [album] }, "tracks": { "items": [tracks[0]] }, "artists": { "items": [{ "id": 7, "name": "Kaos & Ethos" }] }, "playlists": { "items": [] }, "topHit": { "type": "ALBUMS", "value": { "id": 100 } } }),
                ),
                _ if p == format!("/v1/playlists/{UUID}") => json(
                    200,
                    &serde_json::json!({ "uuid": UUID, "title": "Road Trip", "numberOfTracks": 5, "duration": 900, "squareImage": "aaaa-bbbb" }),
                ),
                _ if p == format!("/v1/playlists/{UUID}/tracks") => {
                    page(vec![tracks[0].clone(), tracks[1].clone(), tracks[1].clone(), tracks[4].clone(), tracks[2].clone()])
                }
                _ => return None,
            })
        });
        let cfg = TidalConfig { api_v1: "https://api.test/v1".into(), api_v2: "https://api.test/v2".into(), ..Default::default() };
        let client = Arc::new(TidalClient::new(TidalClientDeps {
            cfg,
            auth: Arc::new(A),
            http,
            clock: ManualClock::new(0),
            cache_ttl_ms: 0,
            on_abuse: None,
        }));
        let api = Arc::new(TidalApi::new(client, Arc::new(|| Some("42".into()))));
        let ids: Vec<String> = in_library.iter().map(|s| s.to_string()).collect();
        let library = Arc::new(FakeLibrary::new(move |q| ids.contains(&q.tidal_track_id.clone().unwrap_or_default())));
        let queue = FakeQueue::with_active(active);
        let svc = TidalService::new(TidalServiceDeps {
            queue: queue.clone(),
            library: library.clone(),
            auth: Arc::new(Auth),
            api,
            on_session_change: None,
        });
        (svc, queue, library)
    }

    #[test]
    fn album_has_track_badges_and_queue_state() {
        let (svc, _, _) = setup(&["1001", "1003"], &[("tidal:album:100", ActiveState::Running)]);
        let d = svc.album("100").unwrap();
        assert_eq!(d.album.id, "100");
        assert_eq!(d.album.title, "Test Album (Deluxe Edition)");
        assert_eq!(d.album.artist, "Kaos & Ethos");
        assert_eq!(d.album.number_of_volumes, 2);
        assert_eq!(d.album.queue, Some(QueueState::Running));
        assert_eq!(d.album.year, Some(2021));
        assert_eq!(d.album.badge, InLibraryBadge { status: InLibraryStatus::Partial, have: 2, total: 5 });
        assert_eq!(d.tracks.iter().map(|t| t.in_library).collect::<Vec<_>>(), vec![true, false, true, false, false]);
        assert!(!d.tracks[4].streamable);
        assert_eq!(d.tracks[1].title, "Second Song (Club Mix)");
        assert_eq!(d.tracks[1].artist, "Kaos & Ethos & Partner");
        assert_eq!(d.tracks[1].queue, Some(QueueState::Running));
    }

    #[test]
    fn favorites_and_search() {
        let (svc, _, _) = setup(&[], &[]);
        let TidalFavorites::Albums(fav) = svc.favorites(TidalFavoriteKind::Albums, 0, 50).unwrap() else { panic!("albums") };
        assert_eq!(fav.total, 1);
        assert_eq!(fav.items[0].badge, InLibraryBadge { status: InLibraryStatus::Missing, have: 0, total: 5 });
        let s = svc.search("kaos", &[]).unwrap();
        assert_eq!(s.top_hit, Some(TidalLink { kind: TidalLinkKind::Album, id: "100".into() }));
        assert!(s.albums[0].cover.as_ref().unwrap().ends_with("640x640.jpg"));
        assert_eq!(s.artists[0].id, "7");
        assert!(!s.artists[0].in_library);
        assert_eq!(svc.search("  ", &[]).unwrap(), TidalSearchResult::default());
    }

    #[test]
    fn download_enqueues_album_and_track_jobs() {
        let (svc, queue, _) = setup(&[], &[]);
        let a = svc.download(&TidalDownloadRequest { kind: TidalDownloadKind::Album, id: "100".into(), only_missing: true }).unwrap();
        let t = svc.download(&TidalDownloadRequest { kind: TidalDownloadKind::Track, id: "1002".into(), only_missing: false }).unwrap();
        assert_eq!(a.job_id, "job-1");
        let e = queue.enqueued();
        assert_eq!(e[0].title, "TIDAL · Kaos & Ethos — Test Album (Deluxe Edition) (missing tracks)");
        assert_eq!(e[0].release_keys, vec!["tidal:album:100", "upc:0123456789012"]);
        assert_eq!(e[0].payload, serde_json::json!({ "kind": "album", "id": "100", "onlyMissing": true }));
        assert_eq!(t.release_keys, vec!["tidal:track:1002"]);
        assert_eq!(e[1].payload, serde_json::json!({ "kind": "track", "id": "1002" }));
        let bad = svc.download(&TidalDownloadRequest { kind: TidalDownloadKind::Album, id: "../users/1".into(), only_missing: false });
        assert_eq!(bad.unwrap_err().kind, SourceErrorKind::Parse);
    }

    #[test]
    fn download_playlist_queues_missing_once_and_mirrors() {
        let (svc, queue, library) = setup(&["1001"], &[("tidal:track:1003", ActiveState::Queued)]);
        let r = svc.download_playlist(UUID).unwrap();
        assert_eq!(
            r,
            TidalPlaylistDownloadResult {
                queued: 1,
                already_in_library: 1,
                already_queued: 1,
                unavailable: 1,
                job_ids: vec!["job-1".into()]
            }
        );
        let e = queue.enqueued();
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].payload, serde_json::json!({ "kind": "track", "id": "1002" }));
        assert_eq!(e[0].release_keys, vec!["tidal:track:1002"]);
        let m = library.mirrored.lock();
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].0, "Road Trip");
        assert_eq!(m[0].1, format!("tidal:playlist:{UUID}"));
        assert_eq!(
            m[0].2.iter().map(|q| q.tidal_track_id.clone().unwrap()).collect::<Vec<_>>(),
            vec!["1001", "1002", "1002", "1005", "1003"]
        );
    }

    #[test]
    fn playlist_track_and_links() {
        let (svc, _, _) = setup(&["1001", "1002"], &[("tidal:track:1002", ActiveState::Queued)]);
        let d = svc.playlist(&UUID.to_uppercase()).unwrap();
        assert_eq!(d.playlist.badge, Some(InLibraryBadge { status: InLibraryStatus::Partial, have: 3, total: 5 }));
        assert!(d.playlist.image.unwrap().ends_with("aaaa/bbbb/640x640.jpg"));
        let t = svc.track("1002").unwrap();
        assert_eq!(t.id, "1002");
        assert_eq!(t.title, "Second Song (Club Mix)");
        assert!(t.in_library);
        assert_eq!(t.queue, Some(QueueState::Queued));
        assert_eq!(t.url, "https://tidal.com/browse/track/1002");
        assert!(svc.track("abc").unwrap_err().message.contains("Invalid TIDAL track id"));
        assert_eq!(
            svc.resolve_link("https://tidal.com/browse/track/1002?u"),
            Some(TidalLink { kind: TidalLinkKind::Track, id: "1002".into() })
        );
        assert_eq!(svc.resolve_link("https://example.com"), None);
    }
}
