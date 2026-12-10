//! The UI's view of the other crates. Every call the views make goes through [`LibraryApi`] /
//! [`PlayerApi`], which mirror the README contracts (`valence_core::Library`,
//! `valence_audio::Player`). `real.rs` adapts the real crates; `fake.rs` serves generated data so
//! the UI can run (and be measured) without them.
//!
//! All library calls are synchronous and may hit SQLite: call them from
//! `cx.background_spawn`, never on the UI thread.

pub mod audio;
pub mod fake;
pub mod real;
pub mod types;

use std::{collections::HashMap, path::PathBuf, sync::Arc};

use crossbeam_channel::Receiver;
use serde_json::Value;
use valence_core::model::{
    AlbumRow, ArtistRow, FavoriteCounts, GenreRow, HistoryEntry, LibraryCollection, LibraryStats, RipGameRow, TrackQuery, TrackRow,
    TrackTags,
};

pub use types::*;

use crate::theme::Rgb;

pub trait LibraryApi: Send + Sync {
    fn stats(&self) -> LibraryStats;
    fn tracks(&self, q: &TrackQuery) -> TracksPage;
    fn track_ids(&self, q: &TrackQuery) -> Vec<i64>;
    fn track(&self, id: i64) -> Option<TrackRow>;
    fn tracks_by_ids(&self, ids: &[i64]) -> Vec<TrackRow>;
    fn album(&self, id: i64) -> Option<AlbumDetail>;
    fn albums(&self, q: &AlbumQuery) -> Vec<AlbumRow>;
    fn albums_page(&self, q: &AlbumQuery) -> AlbumsPage;
    fn artists(&self, collection: LibraryCollection) -> Vec<ArtistRow>;
    fn genres(&self) -> Vec<GenreRow>;
    fn search(&self, text: &str, collection: LibraryCollection) -> SearchResult;
    fn set_rating(&self, ids: &[i64], stars: u8);
    fn get_tags(&self, id: i64) -> Option<TrackTags>;
    /// `patch`: field name (Picard spelling) → value (null clears).
    fn edit_tags(&self, ids: &[i64], patch: &serde_json::Map<String, Value>) -> EditTagsResult;
    fn set_artwork(&self, ids: &[i64], image: Option<PathBuf>) -> anyhow::Result<()>;
    fn reveal(&self, id: i64);
    fn playlists(&self) -> Vec<PlaylistInfo>;
    fn playlist_tracks(&self, id: &str) -> Vec<TrackRow>;
    fn create_playlist(&self, name: &str, ids: &[i64]) -> anyhow::Result<String>;
    fn add_to_playlist(&self, id: &str, ids: &[i64]) -> anyhow::Result<()>;
    fn set_playlist_items(&self, id: &str, ids: &[i64]) -> anyhow::Result<()>;
    fn rename_playlist(&self, id: &str, name: &str) -> anyhow::Result<()>;
    fn delete_playlist(&self, id: &str) -> anyhow::Result<()>;
    fn save_smart_playlist(&self, name: &str, rules: &SmartRules, id: Option<&str>) -> anyhow::Result<String>;
    fn play_items(&self, ids: &[i64]) -> Vec<PlayItem>;
    fn set_liked(&self, target: &LikeTarget, liked: bool);
    fn favorite_counts(&self) -> FavoriteCounts;
    fn favorite_counts_in(&self, collection: LibraryCollection) -> FavoriteCounts {
        let _ = collection;
        self.favorite_counts()
    }
    /// Liked album artists on one side (music or rips).
    fn liked_artists(&self, collection: LibraryCollection) -> Vec<ArtistRow> {
        self.artists(collection).into_iter().filter(|a| a.liked).collect()
    }
    fn history(&self, limit: u32) -> Vec<HistoryEntry>;
    fn listening_stats(&self, range: StatsRange) -> ListeningStats;
    fn rip_games(&self) -> Vec<RipGameRow>;
    fn record_play(&self, track_id: i64, played_at: i64, ms: u64, completed: bool, skipped: bool);
    /// Cached artwork file for an art hash at roughly `size` px.
    fn art_path(&self, hash: &str, size: u32) -> Option<PathBuf>;
    /// The full-size original cover of an album (archive or embedded).
    fn art_original(&self, album_id: i64) -> Option<PathBuf>;
    /// One vibrant colour per art hash.
    fn art_color(&self, hash: &str) -> Option<Rgb>;
    /// Rescans the library folder; `force` re-reads every file's tags.
    fn rescan(&self, force: bool) -> Result<valence_core::model::ScanSummary, String>;
    fn subscribe(&self) -> Receiver<LibraryEvent>;

    fn settings_all(&self) -> HashMap<String, Value>;
    fn setting_set(&self, key: &str, value: Value);
    fn library_root(&self) -> PathBuf;
    /// User themes from `<library>/.valence/themes`.
    fn themes(&self) -> crate::theme::UserThemes {
        crate::theme::load_user_themes(self.library_root().join(".valence").join("themes"))
    }
    fn write_example_theme(&self) -> anyhow::Result<PathBuf> {
        anyhow::bail!("needs the real library")
    }
    fn app_info(&self) -> Vec<(String, String)> {
        vec![]
    }
    fn data_dir(&self) -> PathBuf;
    /// Get Info → MusicBrainz: identify the songs (or map them onto `release_id`) and propose tag
    /// changes; writes nothing. Blocking network I/O.
    fn lookup_tracks(&self, ids: &[i64], release_id: Option<&str>) -> anyhow::Result<valence_metadata::TrackLookupResult> {
        let _ = (ids, release_id);
        anyhow::bail!("MusicBrainz lookups need the real library")
    }
}

pub trait PlayerApi: Send + Sync {
    fn state(&self) -> PlayerState;
    fn command(&self, c: PlayerCommand);
    fn subscribe(&self) -> Receiver<PlayerEvent>;
    fn output_devices(&self) -> Vec<(String, String)> {
        vec![(String::new(), "System default".into())]
    }
    /// OS media controls and Discord (the real player only).
    fn start_integrations(&self, _hwnd: Option<isize>, _settings: &dyn Fn(&str) -> Option<Value>) {}
}

/// Handles to the library and player, shared by every window.
#[derive(Clone)]
pub struct Backend {
    pub lib: Arc<dyn LibraryApi>,
    pub player: Arc<dyn PlayerApi>,
    /// True when running on generated data (no real core/audio crates yet, or `VALENCE_FAKE=1`).
    pub fake: bool,
    /// The import queue, pipeline, archive and Inbox (None on generated data).
    pub imports: Option<Arc<valence_import::service::ImportService>>,
    /// TIDAL, Bandcamp, rip albums and YouTube (None on generated data).
    pub sources: Option<Arc<Sources>>,
}

/// The download sources and their change events (the Electron build's source broadcasts).
pub struct Sources {
    pub tidal: Arc<valence_sources::tidal::TidalService>,
    pub bandcamp: Arc<valence_sources::bandcamp::BandcampService>,
    pub rips: Arc<valence_sources::hqrip::HqripService>,
    pub youtube: Arc<valence_sources::youtube::YoutubeService>,
    pub events: Receiver<valence_sources::SourceEvent>,
}

impl Backend {
    /// The real library and player. Generated data is used only when asked for (`VALENCE_FAKE=1`)
    /// or for a debug build with no sandbox (`VALENCE_LIBRARY_ROOT` + `VALENCE_DATA_DIR`), so a dev
    /// build never touches the real ~/Music. Otherwise a failure is returned: showing made-up songs
    /// in place of someone's library would be worse than an error.
    pub fn open() -> anyhow::Result<Backend> {
        let want_fake = std::env::var("VALENCE_FAKE").is_ok_and(|v| v == "1");
        let unsandboxed_debug = cfg!(debug_assertions)
            && (std::env::var_os("VALENCE_LIBRARY_ROOT").is_none() || std::env::var_os("VALENCE_DATA_DIR").is_none());
        if !want_fake && !unsandboxed_debug {
            return real::open();
        }
        if !want_fake {
            tracing::warn!(
                "debug build without VALENCE_LIBRARY_ROOT and VALENCE_DATA_DIR: using generated data so the real library is never touched"
            );
        }
        let n = std::env::var("VALENCE_FAKE_TRACKS").ok().and_then(|v| v.parse().ok()).unwrap_or(3_000);
        let lib = Arc::new(fake::FakeLibrary::new(n));
        let player = Arc::new(fake::FakePlayer::new());
        Ok(Backend { lib, player, fake: true, imports: None, sources: None })
    }
}

impl gpui::Global for Backend {}
