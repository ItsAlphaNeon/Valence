//! Valence download sources: TIDAL, Bandcamp, rip albums from Google Drive (highquality.rip and
//! SGFR) and YouTube rips filed into season albums. A port of `src/main/sources/*` of the Electron
//! build, without Electron: blocking network I/O on the caller's thread, downloads on import-queue
//! worker threads, login windows in their own WebView2 window.
//!
//! # Wiring
//!
//! ```ignore
//! use valence_sources::{SourceDeps, SourceEvent, secrets::FileSecretStore, login::default_login_window};
//! let deps = SourceDeps {
//!     env: core.env.clone(),           // Arc<valence_core::Env>
//!     settings: core.settings.clone(), // Arc<valence_core::Settings>
//!     library: core.library.clone(),   // Arc<valence_core::Library>: badges, playlist mirrors, seasons
//!     queue: import_queue.clone(),     // Arc<dyn valence_import::source::ImportQueue>
//!     secrets: FileSecretStore::open(&core.env.data_dir), // shares secrets.json with the Electron build
//!     events: Arc::new(move |e: SourceEvent| { let _ = ui_tx.send(e); }), // replaces ctx.broadcast
//!     login: default_login_window(),   // WebView2 windows (Windows only)
//! };
//! let tidal = valence_sources::tidal::register(&deps);       // Arc<TidalService>
//! let bandcamp = valence_sources::bandcamp::register(&deps); // Arc<BandcampService>
//! let rips = valence_sources::hqrip::register(&deps);        // Arc<HqripService>
//! let youtube = valence_sources::youtube::register(&deps);   // Arc<YoutubeService>, timers started
//! // On quit: youtube.stop(); rips.stop();
//! ```
//!
//! Each `register` also registers that source's [`valence_import::source::Acquirer`] with the
//! queue (concurrency: TIDAL 1, Bandcamp 2, rips 1, YouTube 2). Every service method blocks
//! (network, disk, ffmpeg, yt-dlp): call them from background tasks, never the UI thread. Errors
//! are [`valence_import::source::SourceError`]s whose `kind` tells the UI what happened (`Auth` =
//! log in again, `RateLimit` = try later, `Drm` = protected stream refused, …). Every UI type is
//! serde camelCase, matching `src/shared/ipc/{tidal,bandcamp,hqrip}.ts`.
//!
//! # Events ([`SourceEvent`], through [`SourceDeps::events`])
//!
//! `TidalStatus(TidalStatus)`, `BandcampStatus(BandcampStatus)`, `BandcampCollectionUpdated`
//! (re-request the collection), `HqripCatalogUpdated` (re-request the catalog),
//! `YoutubeStatus(Box<YoutubeStatus>)`.
//!
//! # [`tidal::TidalService`] (the `tidal:*` channels)
//!
//! - `status() -> TidalStatus`
//! - `login() -> Result<TidalStatus>`: opens the login window and blocks until it is done
//! - `logout() -> TidalStatus`
//! - `favorites(kind: TidalFavoriteKind, offset: u32, limit: u32) -> Result<TidalFavorites>`: an
//!   untagged enum of `TidalPageResult<…Summary>`, one variant per kind
//! - `search(query: &str, types: &[TidalSearchType]) -> Result<TidalSearchResult>` (empty = all types)
//! - `album(id: &str) -> Result<TidalAlbumDetail>`
//! - `artist(id: &str) -> Result<TidalArtistDetail>`
//! - `playlist(uuid: &str) -> Result<TidalPlaylistDetail>`
//! - `track(id: &str) -> Result<TidalTrackSummary>` (pasted track links)
//! - `resolve_link(url: &str) -> Option<TidalLink>`
//! - `download(&TidalDownloadRequest) -> Result<TidalDownloadResult>`
//! - `download_playlist(uuid: &str) -> Result<TidalPlaylistDownloadResult>` (also mirrors the playlist)
//!
//! # [`bandcamp::BandcampService`] (the `bandcamp:*` channels)
//!
//! - `status() -> BandcampStatus`
//! - `login() -> Result<BandcampStatus>`: opens the login window and blocks until it is done
//! - `logout() -> BandcampStatus`
//! - `collection(refresh: bool) -> Result<BandcampCollection>` (cached about 10 minutes)
//! - `item(key: &str) -> Result<BandcampItemDetail>`
//! - `download(key: &str) -> Result<String>`: the import job id
//! - `download_all_missing() -> Result<u32>`: how many were queued
//!
//! # [`hqrip::HqripService`] (`hqrip:catalog`, `hqrip:download`, `hqrip:downloadAllMissing`)
//!
//! - `catalog(self: &Arc<Self>, refresh: bool) -> Result<HqrCatalog>`: also starts the slow
//!   background folder listing that fills in track counts and covers
//! - `summaries() -> Vec<HqrRelease>`: the cached catalog with fresh badges, no network
//! - `download(release_id: &str) -> Result<HqrDownloadResult>`
//! - `download_all_missing(HqrCollection) -> HqrDownloadAllResult`
//! - `stop()`
//!
//! # [`youtube::YoutubeService`] (`hqrip:youtube*`, `hqrip:seasons`, `hqrip:setSeason*`)
//!
//! - `status() -> YoutubeStatus`
//! - `sync() -> YoutubeStatus`: runs a playlist sync now
//! - `duplicates() -> Result<Vec<RipDuplicateGroup>>` (reads only)
//! - `trash_duplicates(rel_paths: &[String]) -> Result<TrashDuplicatesResult>`
//! - `season_info() -> Result<Vec<SeasonInfo>>`
//! - `set_seasons(&[SeasonDef]) -> Result<Vec<SeasonInfo>>`: re-files rips whose season changed
//! - `set_season_cover(key: &str, data: Option<&[u8]>) -> Result<Vec<SeasonInfo>>` (None = placeholder)
//! - `stop()`
//!
//! # Building blocks
//!
//! - [`secrets`]: `SecretStore`; `FileSecretStore` is Electron-compatible, `MemorySecrets` is for fakes.
//! - [`login`]: the `LoginWindow` trait and `WebViewLogin` (wry + tao on a dedicated thread, Windows).
//! - [`http`]: the `HttpClient` trait with streaming bodies, and `ReqwestHttp`.
//! - [`context`]: `InLibrary` (badge lookups, implemented for `Library`), `SourceDeps`, `SourceEvent`.

pub mod bandcamp;
pub mod clock;
pub mod context;
pub mod hqrip;
pub mod http;
pub mod login;
pub mod os_crypt;
pub mod secrets;
pub mod tidal;
pub mod youtube;

pub use context::{EventSink, InLibrary, LibraryHandle, QueueState, SourceDeps, SourceEvent};
