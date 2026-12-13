//! Adapter onto the real crates: `valence_core::Core` (library, settings), `valence_audio::Player`
//! and `valence_metadata::MetadataService`. Query errors are logged and turned into empty results
//! so a failing query never takes the UI down.

use std::{collections::HashMap, path::PathBuf, sync::Arc};

use crossbeam_channel::{Receiver, unbounded};
use serde_json::Value;
use valence_core::{
    Core, EnvOptions,
    model::{
        AlbumRow, ArtistQuery, ArtistRow, Artwork, EditTagsRequest, FavoriteCounts, GenreQuery, GenreRow, HistoryEntry, LibraryCollection,
        LibraryStats, RecordPlay, RipGameRow, SetLikedRequest, ThemeScheme, TrackQuery, TrackRow, TrackTags,
    },
};

use super::{
    audio::{AudioPlayer, CoreBridge},
    *,
};
use crate::theme::{Rgb, ThemeDef, UserThemes};

pub struct CoreLibrary {
    core: Core,
    meta: Arc<valence_metadata::MetadataService>,
}

fn setting_str(s: &valence_core::Settings, key: &str) -> Option<String> {
    s.get(key).and_then(|v| v.as_str().map(str::trim).filter(|v| !v.is_empty()).map(String::from))
}

fn ok<T: Default>(what: &str, r: valence_core::Result<T>) -> T {
    r.unwrap_or_else(|e| {
        tracing::warn!("library {what}: {e}");
        T::default()
    })
}

pub fn open() -> anyhow::Result<Backend> {
    // Development builds never touch the real ~/Music: they need a sandbox.
    if cfg!(debug_assertions) && (std::env::var_os("VALENCE_LIBRARY_ROOT").is_none() || std::env::var_os("VALENCE_DATA_DIR").is_none()) {
        anyhow::bail!("debug build without VALENCE_LIBRARY_ROOT and VALENCE_DATA_DIR (refusing to open the real library)");
    }
    // ...nor the real Inbox (it moves what it imports): theirs lives in the sandbox data folder.
    let inbox_dir = (cfg!(debug_assertions) && std::env::var_os("VALENCE_INBOX").is_none())
        .then(|| std::env::var_os("VALENCE_DATA_DIR").map(|d| std::path::PathBuf::from(d).join("Inbox")))
        .flatten();
    let core = Core::open(EnvOptions { app_version: Some(crate::VERSION.into()), inbox_dir, ..Default::default() })?;
    tracing::info!("library at {}", core.env.library_root.display());
    let data_dir = core.env.data_dir.clone();
    let settings = core.settings.clone();
    let library = core.library.clone();
    // Same cache folder and settings keys as the Electron import service, so cached MusicBrainz
    // responses carry over.
    let meta = Arc::new(valence_metadata::MetadataService::new(valence_metadata::MetadataConfig {
        contact: setting_str(&settings, "metadata.mbContact").unwrap_or_default(),
        app_version: crate::VERSION.into(),
        acoustid_key: setting_str(&settings, "metadata.acoustidKey"),
        fpcalc: valence_core::platform::binaries::fpcalc_path(),
        cache_dir: Some(data_dir.join("cache").join("http")),
    }));
    let imports = valence_import::service::ImportService::new(
        core.env.clone(),
        settings.clone(),
        library.clone(),
        meta.clone(),
        Arc::new(|p: &std::path::Path| valence_core::library::organizer::trash(p)),
    );
    imports.start();
    let sources = {
        let (tx, events) = unbounded();
        let deps = valence_sources::SourceDeps {
            env: core.env.clone(),
            settings: settings.clone(),
            library: library.clone(),
            queue: imports.import_queue(),
            // Shares secrets.json (and its key) with the Electron build, so its sign-ins carry over.
            secrets: valence_sources::secrets::FileSecretStore::open(&data_dir),
            events: Arc::new(move |e| {
                let _ = tx.send(e);
            }),
            login: valence_sources::login::default_login_window(),
        };
        Arc::new(Sources {
            tidal: valence_sources::tidal::register(&deps),
            bandcamp: valence_sources::bandcamp::register(&deps),
            rips: valence_sources::hqrip::register(&deps),
            youtube: valence_sources::youtube::register(&deps),
            events,
        })
    };
    let lib: Arc<dyn LibraryApi> = Arc::new(CoreLibrary { core, meta });
    let bridge = Arc::new(CoreBridge {
        lib: lib.clone(),
        similar: Arc::new(move |seed, exclude, n| library.similar(seed, exclude, n as u32).unwrap_or_default()),
    });
    let get = {
        let s = settings.clone();
        move |k: &str| s.get(k)
    };
    crate::migrate::import_electron_player_state(&data_dir);
    let mut cfg = valence_audio::PlayerConfig::new(data_dir);
    cfg.bridge = Some(bridge.clone());
    cfg.prefs = valence_audio::PlaybackPrefs::from_settings(&get);
    let player = Arc::new(AudioPlayer::new(valence_audio::Player::new(cfg), bridge));
    // Playback preferences and Discord follow their settings.
    let (p2, s2) = (player.clone(), settings.clone());
    let changes = settings.subscribe();
    std::thread::Builder::new()
        .name("valence-player-settings".into())
        .spawn(move || {
            for c in changes.iter() {
                let get = |k: &str| s2.get(k);
                p2.settings_changed(&c.key, &get);
            }
        })
        .ok();
    Ok(Backend { lib, player, fake: false, imports: Some(imports), sources: Some(sources) })
}

fn theme_def(f: valence_core::model::ThemeFile) -> ThemeDef {
    let map = |v: Option<Vec<(String, String)>>| {
        v.unwrap_or_default().into_iter().map(|(k, v)| (k.trim_start_matches("--").to_string(), v)).collect::<HashMap<_, _>>()
    };
    ThemeDef {
        id: f.id,
        name: f.name,
        description: f.description,
        scheme: f.scheme.map(|s| match s {
            ThemeScheme::Light => "light".to_string(),
            ThemeScheme::Dark => "dark".to_string(),
        }),
        art_tint: f.art_tint,
        accent: f.accent,
        tokens: map(f.tokens),
        light: map(f.light),
        dark: map(f.dark),
        css: f.css.map(Value::String),
        file: Some(f.file),
        preview: None,
    }
}

impl LibraryApi for CoreLibrary {
    fn stats(&self) -> LibraryStats {
        ok("stats", self.core.library.stats())
    }
    fn tracks(&self, q: &TrackQuery) -> TracksPage {
        ok("tracks", self.core.library.tracks(q))
    }
    fn track_ids(&self, q: &TrackQuery) -> Vec<i64> {
        ok("track_ids", self.core.library.track_ids(q))
    }
    fn track(&self, id: i64) -> Option<TrackRow> {
        ok("track", self.core.library.track(id))
    }
    fn tracks_by_ids(&self, ids: &[i64]) -> Vec<TrackRow> {
        ok("tracks_by_ids", self.core.library.tracks_by_ids(ids))
    }
    fn album(&self, id: i64) -> Option<AlbumDetail> {
        ok("album", self.core.library.album(id))
    }
    fn albums(&self, q: &AlbumQuery) -> Vec<AlbumRow> {
        ok("albums", self.core.library.albums(q))
    }
    fn albums_page(&self, q: &AlbumQuery) -> AlbumsPage {
        ok("albums_page", self.core.library.albums_page(q))
    }
    fn artists(&self, collection: LibraryCollection) -> Vec<ArtistRow> {
        ok("artists", self.core.library.artists(&ArtistQuery { collection: Some(collection), ..Default::default() }))
    }
    fn genres(&self) -> Vec<GenreRow> {
        ok("genres", self.core.library.genres(&GenreQuery::default()))
    }
    fn search(&self, text: &str, collection: LibraryCollection) -> SearchResult {
        ok("search", self.core.library.search(text, collection))
    }
    fn set_rating(&self, ids: &[i64], stars: u8) {
        ok("set_rating", self.core.library.set_rating(ids, stars))
    }
    fn get_tags(&self, id: i64) -> Option<TrackTags> {
        ok("get_tags", self.core.library.get_tags(id)).map(|i| i.tags)
    }
    fn edit_tags(&self, ids: &[i64], patch: &serde_json::Map<String, Value>) -> EditTagsResult {
        ok("edit_tags", self.core.library.edit_tags(&EditTagsRequest { ids: ids.to_vec(), patch: patch.clone() }))
    }
    fn set_artwork(&self, ids: &[i64], image: Option<PathBuf>) -> anyhow::Result<()> {
        let art = match image {
            None => None,
            Some(p) => {
                let data = std::fs::read(&p)?;
                let mime = match p.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
                    Some("png") => "image/png",
                    Some("webp") => "image/webp",
                    _ => "image/jpeg",
                };
                Some(Artwork { data, mime: mime.into() })
            }
        };
        let r = self.core.library.set_artwork(ids, art)?;
        if let Some(e) = r.errors.first() {
            anyhow::bail!("{}", e.error);
        }
        Ok(())
    }
    fn reveal(&self, id: i64) {
        ok("reveal", self.core.library.reveal(id))
    }
    fn playlists(&self) -> Vec<PlaylistInfo> {
        ok("playlists", self.core.library.playlists())
    }
    fn playlist_tracks(&self, id: &str) -> Vec<TrackRow> {
        ok("playlist_tracks", self.core.library.playlist_tracks(id))
    }
    fn create_playlist(&self, name: &str, ids: &[i64]) -> anyhow::Result<String> {
        Ok(self.core.library.create_playlist(name, ids)?)
    }
    fn add_to_playlist(&self, id: &str, ids: &[i64]) -> anyhow::Result<()> {
        self.core.library.add_to_playlist(id, ids)?;
        Ok(())
    }
    fn set_playlist_items(&self, id: &str, ids: &[i64]) -> anyhow::Result<()> {
        self.core.library.set_playlist_items(id, ids)?;
        Ok(())
    }
    fn rename_playlist(&self, id: &str, name: &str) -> anyhow::Result<()> {
        self.core.library.rename_playlist(id, name)?;
        Ok(())
    }
    fn delete_playlist(&self, id: &str) -> anyhow::Result<()> {
        Ok(self.core.library.delete_playlist(id)?)
    }
    fn save_smart_playlist(&self, name: &str, rules: &SmartRules, id: Option<&str>) -> anyhow::Result<String> {
        Ok(self.core.library.save_smart_playlist(name, rules, id)?)
    }
    fn play_items(&self, ids: &[i64]) -> Vec<PlayItem> {
        ok("play_items", self.core.library.play_items(ids))
            .into_iter()
            .map(|i| PlayItem {
                id: i.id,
                track_id: Some(i.track_id),
                path: i.path.to_string_lossy().to_string(),
                title: i.title,
                artist: i.artist,
                album: i.album,
                album_key: i.album_key,
                track_no: i.track_no,
                disc_no: i.disc_no,
                duration_ms: i.duration_ms,
                art_hash: i.art_hash,
            })
            .collect()
    }
    fn set_liked(&self, target: &LikeTarget, liked: bool) {
        let req = match target {
            LikeTarget::Tracks(ids) => SetLikedRequest::Track { ids: ids.clone() },
            LikeTarget::Albums(ids) => SetLikedRequest::Album { ids: ids.clone() },
            LikeTarget::Artists(names) => SetLikedRequest::Artist { names: names.clone() },
        };
        ok("set_liked", self.core.library.set_liked(&req, liked))
    }
    fn favorite_counts(&self) -> FavoriteCounts {
        ok("favorite_counts", self.core.library.favorite_counts(LibraryCollection::All))
    }
    fn favorite_counts_in(&self, collection: LibraryCollection) -> FavoriteCounts {
        ok("favorite_counts", self.core.library.favorite_counts(collection))
    }
    fn liked_artists(&self, collection: LibraryCollection) -> Vec<ArtistRow> {
        ok("artists", self.core.library.artists(&ArtistQuery { collection: Some(collection), liked: Some(true), ..Default::default() }))
    }
    fn history(&self, limit: u32) -> Vec<HistoryEntry> {
        ok("history", self.core.library.history(Some(limit)))
    }
    fn listening_stats(&self, range: StatsRange) -> ListeningStats {
        ok("listening_stats", self.core.library.listening_stats(range))
    }
    fn rip_games(&self) -> Vec<RipGameRow> {
        ok("rip_games", self.core.library.rip_games())
    }
    fn record_play(&self, track_id: i64, played_at: i64, ms: u64, completed: bool, skipped: bool) {
        ok("record_play", self.core.library.record_play(&RecordPlay { track_id, played_at, ms: ms as f64, completed, skipped }))
    }
    fn art_path(&self, hash: &str, size: u32) -> Option<PathBuf> {
        ok("art_path", self.core.library.art_path(hash, size))
    }
    fn art_original(&self, album_id: i64) -> Option<PathBuf> {
        ok("art_original", self.core.library.art_original(album_id)).map(|o| o.path)
    }
    fn art_color(&self, hash: &str) -> Option<Rgb> {
        self.core.library.art_color(hash).map(|c| Rgb { r: c.r as f32, g: c.g as f32, b: c.b as f32 })
    }
    fn rescan(&self, force: bool) -> Result<valence_core::model::ScanSummary, String> {
        self.core.library.rescan(force).map_err(|e| e.to_string())
    }
    fn subscribe(&self) -> Receiver<LibraryEvent> {
        let (tx, rx) = unbounded();
        let lib_rx = self.core.library.subscribe();
        let set_rx = self.core.settings.subscribe();
        let tx2 = tx.clone();
        std::thread::Builder::new()
            .name("valence-lib-events".into())
            .spawn(move || {
                for ev in lib_rx.iter() {
                    let out = match ev {
                        valence_core::model::LibraryEvent::Changed(c) => LibraryEvent::Changed(c),
                        valence_core::model::LibraryEvent::ScanProgress(p) => LibraryEvent::ScanProgress(p.map(|p| (p.done, p.total))),
                        valence_core::model::LibraryEvent::ThemesChanged => LibraryEvent::ThemesChanged,
                    };
                    if tx.send(out).is_err() {
                        break;
                    }
                }
            })
            .ok();
        std::thread::Builder::new()
            .name("valence-setting-events".into())
            .spawn(move || {
                for c in set_rx.iter() {
                    if tx2.send(LibraryEvent::SettingChanged(c.key, c.value)).is_err() {
                        break;
                    }
                }
            })
            .ok();
        rx
    }
    fn settings_all(&self) -> HashMap<String, Value> {
        self.core.settings.all().into_iter().collect()
    }
    fn setting_set(&self, key: &str, value: Value) {
        if let Err(e) = self.core.settings.set(key, value) {
            tracing::warn!("setting {key}: {e}");
        }
    }
    fn library_root(&self) -> PathBuf {
        self.core.env.library_root.clone()
    }
    fn data_dir(&self) -> PathBuf {
        self.core.env.data_dir.clone()
    }
    fn lookup_tracks(&self, ids: &[i64], release_id: Option<&str>) -> anyhow::Result<valence_metadata::TrackLookupResult> {
        // Settings can change while the app runs; the service reads these per request.
        self.meta.set_contact(setting_str(&self.core.settings, "metadata.mbContact").unwrap_or_default());
        self.meta.set_acoustid_key(setting_str(&self.core.settings, "metadata.acoustidKey"));
        let lib = &self.core.library;
        let tracks = lib
            .tracks_by_ids(ids)?
            .into_iter()
            .map(|r| {
                let tags = lib.get_tags(r.id)?.map(|t| t.tags).unwrap_or_default();
                Ok(valence_metadata::LookupTrack {
                    id: r.id,
                    file: self.core.env.library_root.join(&r.rel_path),
                    rel_path: r.rel_path,
                    tags,
                    duration_ms: r.duration_ms,
                })
            })
            .collect::<valence_core::Result<Vec<_>>>()?;
        Ok(valence_metadata::lookup_tracks(&self.meta, &tracks, release_id)?)
    }
    fn themes(&self) -> UserThemes {
        let u = self.core.library.themes();
        UserThemes {
            dir: u.dir,
            themes: u.themes.into_iter().map(theme_def).collect(),
            errors: u.errors.into_iter().map(|e| (e.file, e.error)).collect(),
        }
    }
    fn write_example_theme(&self) -> anyhow::Result<PathBuf> {
        Ok(self.core.library.write_example_theme()?)
    }
    fn app_info(&self) -> Vec<(String, String)> {
        let i = self.core.env.app_info();
        vec![
            ("Version".into(), i.version),
            ("Library".into(), i.library_root.display().to_string()),
            ("Data folder".into(), i.data_dir.display().to_string()),
            ("Inbox".into(), i.inbox_dir.display().to_string()),
            ("Archive".into(), i.archive_dir.map(|p| p.display().to_string()).unwrap_or_else(|| "Not set".into())),
            ("Device ID".into(), i.device_id),
            ("Platform".into(), i.platform),
        ]
    }
}
