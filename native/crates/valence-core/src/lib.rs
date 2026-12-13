//! Valence core: the data layer of the native app (shared model, paths, settings, index database,
//! tags, library, sync, media). A port of the Electron build's main process (`src/main`) that reads
//! and writes the same files: the database in the data folder, tags in audio files, and the
//! `.valence` logs Syncthing shares with other desktops and the phone.
//!
//! # Getting started
//!
//! ```no_run
//! use valence_core::{Core, EnvOptions};
//! let core = Core::open(EnvOptions::default())?; // VALENCE_* env vars, then OS defaults
//! let events = core.library.subscribe();           // LibraryEvent::Changed / ScanProgress / ThemesChanged
//! let page = core.library.tracks(&Default::default())?;
//! let theme: String = core.settings.get_or("ui.theme", "auto".to_string());
//! # Ok::<(), valence_core::Error>(())
//! ```
//!
//! # API overview
//!
//! - [`Core::open`]`(EnvOptions) -> Core { env: Arc<Env>, settings: Arc<Settings>, library: Arc<Library> }`
//!   resolves directories, opens everything and starts the initial scan + watcher on background
//!   threads. [`Core::shutdown`] stops them.
//! - [`Library`] (`Send + Sync`, use from background tasks; every call is synchronous) mirrors the
//!   `library:*` IPC channels:
//!   - reads: `stats`, `tracks(&TrackQuery) -> TracksPage`, `track_ids`, `track`, `tracks_by_ids`,
//!     `albums(&AlbumQuery)`, `albums_page`, `album(id) -> AlbumDetail`, `artists(&ArtistQuery)`,
//!     `genres(&GenreQuery)`, `search(text, collection)`, `favorite_counts`, `rip_games`,
//!     `history(limit)`, `listening_stats(StatsRange)`, `similar(seeds, exclude, n)`,
//!     `playlists`, `playlist_tracks(id)`, `play_items(ids)`, `get_tags(id)`;
//!   - writes: `rescan(force)`, `set_rating`, `edit_tags(&EditTagsRequest)`, `set_artwork`,
//!     `record_play(&RecordPlay)`, `set_liked(&SetLikedRequest, bool)`, `create_playlist`,
//!     `add_to_playlist`, `set_playlist_items`, `rename_playlist`, `delete_playlist`,
//!     `save_smart_playlist`, `reveal(id)`;
//!   - art: `art_path(hash, size) -> Option<PathBuf>` (cached JPEG; size 0 = full-size original),
//!     `art_color(hash)`, `art_original(album_id)`;
//!   - themes: `themes() -> UserThemes`, `write_example_theme()`;
//!   - events: `subscribe() -> crossbeam_channel::Receiver<LibraryEvent>`.
//! - [`Settings`]: `get(key) -> Option<Value>`, `get_or::<T>(key, fallback)`, `set(key, Value)`,
//!   `all()`, `subscribe() -> Receiver<SettingChange>`. Keys with a shared prefix (`library.`,
//!   `transcode.`, `art.`, ...) sync through `~/Music/.valence/settings.json`.
//! - [`Env`]: directories, device id, `app_info()`.
//!
//! Lower-level modules ([`tags`], [`library::organizer`], [`sync`], [`media`], [`shared`]) are
//! public for the import pipeline and tools.

pub mod core;
pub mod db;
pub mod error;
pub mod js;
pub mod library;
pub mod media;
pub mod model;
pub mod platform;
pub mod settings;
pub mod shared;
pub mod sync;
pub mod tags;
pub mod watch;

pub use crate::core::Core;
pub use error::{Error, Result};
pub use library::Library;
pub use platform::{Env, EnvOptions};
pub use settings::{SettingChange, Settings};

// The handles are shared across UI and background threads.
const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Library>();
    assert_send_sync::<Settings>();
    assert_send_sync::<Env>();
    assert_send_sync::<Core>();
};
