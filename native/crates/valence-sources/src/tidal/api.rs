//! Typed TIDAL endpoints on top of [`TidalClient`].

use std::collections::HashSet;
use std::sync::Arc;

use serde::de::DeserializeOwned;
use valence_import::source::{CancelToken, SourceError, SourceErrorKind};

use super::client::{Base, TidalClient};
use super::ipc::TidalSearchType;
use super::types::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FavoriteKind {
    Albums,
    Tracks,
    Artists,
}

impl FavoriteKind {
    fn path(self) -> &'static str {
        match self {
            Self::Albums => "albums",
            Self::Tracks => "tracks",
            Self::Artists => "artists",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtistAlbumFilter {
    EpsAndSingles,
    Compilations,
}

const PAGE: u32 = 100;
const PLAYLIST_PAGE: u32 = 50;
const MAX_ITEMS: u32 = 10_000;

pub type UserIdFn = Arc<dyn Fn() -> Option<String> + Send + Sync>;

pub struct TidalApi {
    client: Arc<TidalClient>,
    user_id: UserIdFn,
}

fn s(v: impl ToString) -> Option<String> {
    Some(v.to_string())
}

impl TidalApi {
    pub fn new(client: Arc<TidalClient>, user_id: UserIdFn) -> Self {
        TidalApi { client, user_id }
    }

    pub fn client(&self) -> &Arc<TidalClient> {
        &self.client
    }

    fn uid(&self) -> Result<String, SourceError> {
        (self.user_id)().filter(|u| !u.is_empty()).ok_or_else(|| SourceError::new(SourceErrorKind::Auth, "Not logged in to TIDAL"))
    }

    fn none() -> CancelToken {
        CancelToken::new()
    }

    pub fn favorites<T: DeserializeOwned>(
        &self,
        kind: FavoriteKind,
        offset: u32,
        limit: u32,
    ) -> Result<TidalPage<TidalFavorite<T>>, SourceError> {
        self.client.get(
            &format!("users/{}/favorites/{}", self.uid()?, kind.path()),
            &[
                ("limit", s(limit.clamp(1, PAGE))),
                ("offset", s(offset.min(MAX_ITEMS))),
                ("order", s("DATE")),
                ("orderDirection", s("DESC")),
            ],
            Base::V1,
            true,
            &Self::none(),
        )
    }

    /// All of the user's own and favorited playlists (v2 folders, falling back to v1), deduped by uuid.
    pub fn playlists(&self) -> Result<Vec<TidalPlaylist>, SourceError> {
        match self.playlists_v2() {
            Ok(v) => Ok(v),
            Err(e)
                if matches!(
                    e.kind,
                    SourceErrorKind::Auth | SourceErrorKind::Abuse | SourceErrorKind::Cancelled | SourceErrorKind::RateLimit
                ) =>
            {
                Err(e)
            }
            Err(_) => self.playlists_v1(),
        }
    }

    fn playlists_v2(&self) -> Result<Vec<TidalPlaylist>, SourceError> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        let mut cursor: Option<String> = None;
        let mut offset = 0u32;
        for _ in 0..MAX_ITEMS / PLAYLIST_PAGE {
            let r: TidalFolderPage = self.client.get(
                "my-collection/playlists/folders",
                &[
                    ("folderId", s("root")),
                    ("includeOnly", s("PLAYLIST")),
                    ("offset", s(offset)),
                    ("limit", s(PLAYLIST_PAGE)),
                    ("order", s("DATE")),
                    ("orderDirection", s("DESC")),
                    ("cursor", cursor.clone()),
                ],
                Base::V2,
                true,
                &Self::none(),
            )?;
            let n = r.items.len() as u32;
            let mut added = 0;
            for it in r.items {
                if let Some(p) = it.data
                    && !p.uuid.is_empty()
                    && seen.insert(p.uuid.clone())
                {
                    out.push(p);
                    added += 1;
                }
            }
            // Stop on an empty page or one with nothing new (guards against an ignored offset).
            if n == 0 || added == 0 {
                break;
            }
            if r.total_number_of_items.is_some_and(|t| out.len() as u32 >= t) {
                break;
            }
            match r.cursor.filter(|c| !c.is_empty()) {
                Some(c) => cursor = Some(c),
                None if n < PLAYLIST_PAGE => break,
                None => {}
            }
            offset += n;
        }
        Ok(out)
    }

    fn playlists_v1(&self) -> Result<Vec<TidalPlaylist>, SourceError> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        let mut offset = 0u32;
        while offset < MAX_ITEMS {
            let r: TidalPage<TidalPlaylistEntry> = self.client.get(
                &format!("users/{}/playlistsAndFavoritePlaylists", self.uid()?),
                &[("limit", s(PLAYLIST_PAGE)), ("offset", s(offset)), ("order", s("DATE")), ("orderDirection", s("DESC"))],
                Base::V1,
                true,
                &Self::none(),
            )?;
            let n = r.items.len() as u32;
            let mut added = 0;
            for it in r.items {
                if let Some(p) = it.playlist
                    && !p.uuid.is_empty()
                    && seen.insert(p.uuid.clone())
                {
                    out.push(p);
                    added += 1;
                }
            }
            offset += n;
            if n == 0 || added == 0 || offset >= r.total_number_of_items.unwrap_or(0) {
                break;
            }
        }
        Ok(out)
    }

    pub fn search(&self, query: &str, types: &[TidalSearchType], limit: u32) -> Result<TidalSearchResponse, SourceError> {
        let types: Vec<&str> = types.iter().map(|t| t.as_str()).collect();
        self.client.get(
            "search",
            &[("query", s(query)), ("types", s(types.join(","))), ("limit", s(limit.clamp(1, 300)))],
            Base::V1,
            true,
            &Self::none(),
        )
    }

    /// Fetches every page of a v1 paged collection.
    fn all<T: DeserializeOwned>(&self, path: &str, extra: Option<(&str, &str)>, cancel: &CancelToken) -> Result<Vec<T>, SourceError> {
        let mut out = Vec::new();
        let mut offset = 0u32;
        while offset < MAX_ITEMS {
            let mut params = vec![("limit", s(PAGE)), ("offset", s(offset))];
            if let Some((k, v)) = extra {
                params.insert(0, (k, s(v)));
            }
            let r: TidalPage<T> = self.client.get(path, &params, Base::V1, true, cancel)?;
            let n = r.items.len() as u32;
            out.extend(r.items);
            offset += n;
            let done = match r.total_number_of_items {
                Some(t) => offset >= t,
                None => n < PAGE,
            };
            if n == 0 || done {
                break;
            }
        }
        Ok(out)
    }

    pub fn album(&self, id: &str, cancel: &CancelToken) -> Result<TidalAlbum, SourceError> {
        self.client.get(&format!("albums/{id}"), &[], Base::V1, true, cancel)
    }

    pub fn album_tracks(&self, id: &str, cancel: &CancelToken) -> Result<Vec<TidalTrack>, SourceError> {
        self.all(&format!("albums/{id}/tracks"), None, cancel)
    }

    pub fn artist(&self, id: &str) -> Result<TidalArtist, SourceError> {
        self.client.get(&format!("artists/{id}"), &[], Base::V1, true, &Self::none())
    }

    pub fn artist_albums(&self, id: &str, filter: Option<ArtistAlbumFilter>) -> Result<Vec<TidalAlbum>, SourceError> {
        let f = filter.map(|f| match f {
            ArtistAlbumFilter::EpsAndSingles => ("filter", "EPSANDSINGLES"),
            ArtistAlbumFilter::Compilations => ("filter", "COMPILATIONS"),
        });
        self.all(&format!("artists/{id}/albums"), f, &Self::none())
    }

    pub fn playlist(&self, uuid: &str) -> Result<TidalPlaylist, SourceError> {
        self.client.get(&format!("playlists/{uuid}"), &[], Base::V1, true, &Self::none())
    }

    pub fn playlist_tracks(&self, uuid: &str) -> Result<Vec<TidalTrack>, SourceError> {
        self.all(&format!("playlists/{uuid}/tracks"), None, &Self::none())
    }

    pub fn track(&self, id: &str, cancel: &CancelToken) -> Result<TidalTrack, SourceError> {
        self.client.get(&format!("tracks/{id}"), &[], Base::V1, true, cancel)
    }

    /// Lyrics, or None when TIDAL has none for the track.
    pub fn lyrics(&self, id: &str, cancel: &CancelToken) -> Result<Option<TidalLyrics>, SourceError> {
        match self.client.get(&format!("tracks/{id}/lyrics"), &[], Base::V1, true, cancel) {
            Ok(l) => Ok(Some(l)),
            Err(e) if e.kind == SourceErrorKind::Unavailable => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Stream manifest; never cached (URLs are short-lived).
    pub fn playback_info(&self, id: &str, quality: &str, cancel: &CancelToken) -> Result<TidalPlaybackInfo, SourceError> {
        self.client.get(
            &format!("tracks/{id}/playbackinfopostpaywall"),
            &[("playbackmode", s("STREAM")), ("audioquality", s(quality)), ("assetpresentation", s("FULL"))],
            Base::V1,
            false,
            cancel,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::manual::ManualClock;
    use crate::http::fake::{Call, FakeHttp, json};
    use crate::tidal::client::{AuthProvider, TidalClientDeps};
    use crate::tidal::config::TidalConfig;
    use serde_json::{Value, json};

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

    fn mk(route: impl Fn(&Call) -> Option<crate::http::Response> + Send + Sync + 'static) -> (Arc<FakeHttp>, TidalApi) {
        let http = FakeHttp::one(route);
        let cfg = TidalConfig { api_v1: "https://api.test/v1".into(), api_v2: "https://api.test/v2".into(), ..Default::default() };
        let client = TidalClient::new(TidalClientDeps {
            cfg,
            auth: Arc::new(A),
            http: http.clone(),
            clock: ManualClock::new(0),
            cache_ttl_ms: 0,
            on_abuse: None,
        });
        (http, TidalApi::new(Arc::new(client), Arc::new(|| Some("42".into()))))
    }

    fn pl(n: u32) -> Value {
        json!({ "uuid": format!("00000000-0000-0000-0000-{n:012}"), "title": format!("P{n}") })
    }

    #[test]
    fn favorites_page_with_ordering_and_clamped_limit() {
        let (http, api) = mk(|c| {
            (c.path() == "/v1/users/42/favorites/albums").then(|| {
                json(200, &json!({ "limit": 2, "offset": 4, "totalNumberOfItems": 9, "items": [{ "created": "x", "item": { "id": 1 } }, { "created": "y", "item": { "id": 2 } }] }))
            })
        });
        let page = api.favorites::<TidalAlbum>(FavoriteKind::Albums, 4, 2).unwrap();
        assert_eq!(page.items.iter().map(|i| i.item.as_ref().unwrap().id).collect::<Vec<_>>(), vec![1, 2]);
        let c = &http.calls()[0];
        for (k, v) in [("limit", "2"), ("offset", "4"), ("order", "DATE"), ("orderDirection", "DESC"), ("countryCode", "US")] {
            assert_eq!(c.query(k).as_deref(), Some(v));
        }

        let (http, api) = mk(|_| Some(json(200, &json!({ "limit": 100, "offset": 0, "totalNumberOfItems": 0, "items": [] }))));
        api.favorites::<TidalTrack>(FavoriteKind::Tracks, 0, 500).unwrap();
        api.favorites::<TidalArtist>(FavoriteKind::Artists, 0, 50).unwrap();
        let calls = http.calls();
        assert_eq!(calls[0].path(), "/v1/users/42/favorites/tracks");
        assert_eq!(calls[0].query("limit").as_deref(), Some("100"));
        assert_eq!(calls[1].path(), "/v1/users/42/favorites/artists");
    }

    #[test]
    fn pages_v2_playlists_by_cursor_and_dedupes() {
        let (http, api) = mk(|c| {
            if c.path() != "/v2/my-collection/playlists/folders" {
                return None;
            }
            let items = |ns: &[u32]| ns.iter().map(|n| json!({ "itemType": "PLAYLIST", "data": pl(*n) })).collect::<Vec<_>>();
            Some(json(
                200,
                &match c.query("cursor").as_deref() {
                    None => json!({ "items": items(&[1, 2, 3]), "totalNumberOfItems": 5, "cursor": "c2" }),
                    Some("c2") => json!({ "items": items(&[3, 4]), "totalNumberOfItems": 5, "cursor": "c3" }),
                    _ => json!({ "items": items(&[4, 5]), "totalNumberOfItems": 5, "cursor": null }),
                },
            ))
        });
        let all = api.playlists().unwrap();
        assert_eq!(all.iter().map(|p| p.title.as_str()).collect::<Vec<_>>(), vec!["P1", "P2", "P3", "P4", "P5"]);
        assert_eq!(http.count(), 3);
        for c in http.calls() {
            assert_eq!(c.query("folderId").as_deref(), Some("root"));
            assert_eq!(c.query("includeOnly").as_deref(), Some("PLAYLIST"));
            assert!(c.query("limit").unwrap().parse::<u32>().unwrap() <= 50);
        }
    }

    #[test]
    fn stops_when_a_page_adds_nothing_new() {
        let (http, api) = mk(|_| Some(json(200, &json!({ "items": (0..50).map(|i| json!({ "data": pl(i) })).collect::<Vec<_>>() }))));
        assert_eq!(api.playlists().unwrap().len(), 50);
        assert_eq!(http.count(), 2);
    }

    #[test]
    fn falls_back_to_v1_but_not_on_auth() {
        let (http, api) = mk(|c| {
            if c.path().starts_with("/v2/") {
                return Some(json(404, &json!({ "status": 404 })));
            }
            (c.path() == "/v1/users/42/playlistsAndFavoritePlaylists").then(|| {
                json(
                    200,
                    &if c.query("offset").as_deref() == Some("0") {
                        json!({ "limit": 50, "offset": 0, "totalNumberOfItems": 52, "items": ((0..50).map(|i| json!({ "type": "USER_CREATED", "playlist": pl(i) })).collect::<Vec<_>>()) })
                    } else {
                        json!({ "limit": 50, "offset": 50, "totalNumberOfItems": 52, "items": ([49, 50, 51].iter().map(|i| json!({ "type": "USER_FAVORITE", "playlist": pl(*i) })).collect::<Vec<_>>()) })
                    },
                )
            })
        });
        let all = api.playlists().unwrap();
        assert_eq!(all.len(), 52);
        assert_eq!(http.calls().iter().filter(|c| c.path().starts_with("/v1/")).count(), 2);

        let (_, api) = mk(|_| Some(crate::http::fake::with_headers(401, &[], "")));
        assert_eq!(api.playlists().unwrap_err().kind, SourceErrorKind::Auth);
    }

    #[test]
    fn pages_album_tracks_and_passes_filters() {
        let (http, api) = mk(|c| {
            (c.path() == "/v1/albums/9/tracks").then(|| {
                let offset: u32 = c.query("offset").unwrap().parse().unwrap();
                let n = 100.min(150 - offset);
                json(200, &json!({ "limit": 100, "offset": offset, "totalNumberOfItems": 150, "items": (0..n).map(|i| json!({ "id": offset + i })).collect::<Vec<_>>() }))
            })
        });
        let tracks = api.album_tracks("9", &CancelToken::new()).unwrap();
        assert_eq!(tracks.len(), 150);
        assert_eq!(tracks.last().unwrap().id, 149);
        assert_eq!(http.calls().iter().map(|c| c.query("offset").unwrap()).collect::<Vec<_>>(), vec!["0", "100"]);

        let (http, api) = mk(|_| Some(json(200, &json!({ "limit": 100, "offset": 0, "totalNumberOfItems": 0, "items": [] }))));
        api.artist_albums("5", Some(ArtistAlbumFilter::EpsAndSingles)).unwrap();
        api.artist_albums("5", Some(ArtistAlbumFilter::Compilations)).unwrap();
        api.search("daft punk", &[TidalSearchType::Albums, TidalSearchType::Tracks], 10).unwrap();
        let c = http.calls();
        assert_eq!(c[0].query("filter").as_deref(), Some("EPSANDSINGLES"));
        assert_eq!(c[1].query("filter").as_deref(), Some("COMPILATIONS"));
        assert_eq!(c[2].query("query").as_deref(), Some("daft punk"));
        assert_eq!(c[2].query("types").as_deref(), Some("ALBUMS,TRACKS"));
        assert_eq!(c[2].query("limit").as_deref(), Some("10"));
    }

    #[test]
    fn playback_info_is_never_cached_and_lyrics_404_is_none() {
        let (http, api) = mk(|c| {
            Some(if c.path().ends_with("/lyrics") {
                json(404, &json!({ "status": 404, "userMessage": "Lyrics not found" }))
            } else {
                json(200, &json!({ "trackId": 1, "manifestMimeType": "x", "manifest": "" }))
            })
        });
        let cancel = CancelToken::new();
        api.playback_info("1", "LOSSLESS", &cancel).unwrap();
        api.playback_info("1", "LOSSLESS", &cancel).unwrap();
        let c = http.calls();
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].path(), "/v1/tracks/1/playbackinfopostpaywall");
        assert_eq!(c[0].query("playbackmode").as_deref(), Some("STREAM"));
        assert_eq!(c[0].query("audioquality").as_deref(), Some("LOSSLESS"));
        assert_eq!(c[0].query("assetpresentation").as_deref(), Some("FULL"));
        assert_eq!(api.lyrics("1", &cancel).unwrap(), None);
    }
}
