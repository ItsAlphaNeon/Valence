//! The library service (port of `src/main/library/service.ts`): owns the index DB, scanning and
//! watching, playlists, plays and favorites, and exposes every `library:*` IPC channel as a plain
//! synchronous method on [`Library`].

pub mod art;
pub mod indexer;
pub mod insights;
pub mod lookup;
pub mod organizer;
pub mod playlists;
pub mod queries;
pub mod scanner;
pub mod themes;
pub mod watcher;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender};
use parking_lot::{Condvar, Mutex};
use rusqlite::{Connection, OptionalExtension, params};
use sha1::{Digest, Sha1};

use crate::db::{Db, kv_get};
use crate::error::{Error, Result};
use crate::model::*;
use crate::platform::Env;
use crate::settings::Settings;
use crate::shared::path_template::{DEFAULT_TEMPLATE, RIP_TEMPLATE};
use crate::sync::claims::Claims;
use crate::sync::device_log::{DeviceLog, ensure_valence_dir};
use crate::sync::favorites::{FavoriteCode, FavoritesLog, artist_favorite_key, track_key};
use crate::sync::plays::{self, PlayEvent};
use crate::sync::{shared_clock, stignore};
use crate::tags::{self, ProbeResult};
use art::ArtCache;
use indexer::{Indexer, path_key};
use lookup::LibraryLookup;
use organizer::{choose_rel_path, move_within_library, resolve_dir_casing, to_abs};
use playlists::PlaylistStore;
use scanner::{ScanOptions, ScanResult, is_track_name, scan_library};

/// Periodic full rescan, a safety net for dropped watch events.
const RESCAN_INTERVAL: Duration = Duration::from_secs(30 * 60);
/// Watcher debounce (Syncthing writes files in bursts).
const WATCH_DEBOUNCE: Duration = Duration::from_millis(2500);

#[derive(Default)]
struct ScanControl {
    running: bool,
    /// Another full scan was requested while one ran (run once more afterwards).
    queued: bool,
    /// Bumped when a scan finishes, so waiters know theirs is done.
    generation: u64,
    last: Option<ScanSummary>,
}

/// The library handle. `Send + Sync`; share it as `Arc<Library>`. Every method is synchronous and
/// may touch the disk or database, so call them off the UI thread.
pub struct Library {
    env: Arc<Env>,
    settings: Arc<Settings>,
    db: Db,
    indexer: Mutex<Indexer>,
    device_log: DeviceLog,
    favorites: FavoritesLog,
    claims: Claims,
    art: ArtCache,
    subscribers: Mutex<Vec<Sender<LibraryEvent>>>,
    scan: Mutex<ScanControl>,
    scan_done: Condvar,
    scanning: AtomicBool,
    repairing: AtomicBool,
    stopped: Arc<AtomicBool>,
    watcher: Mutex<Option<watcher::LibraryWatcher>>,
}

impl Library {
    /// Opens the index database (`<dataDir>/valence.db`, migrating it if needed). Call
    /// [`Library::start`] afterwards to ingest other devices' logs, scan and watch.
    pub fn open(env: Arc<Env>, settings: Arc<Settings>) -> Result<Arc<Library>> {
        let db = Db::open(&env.db_path())?;
        let clock = shared_clock(&env.device_id);
        let device_log = DeviceLog::new(&env.library_root, &env.device_id, clock.clone());
        let favorites = {
            let conn = db.write();
            FavoritesLog::new(&conn, DeviceLog::new(&env.library_root, &env.device_id, clock.clone()), clock.clone())?
        };
        let indexer = {
            let conn = db.write();
            Indexer::new(&conn)?
        };
        let art = ArtCache::new(env.clone())?;
        Ok(Arc::new(Library {
            claims: Claims::new(&env.library_root, &env.device_id),
            env,
            settings,
            db,
            indexer: Mutex::new(indexer),
            device_log,
            favorites,
            art,
            subscribers: Mutex::new(Vec::new()),
            scan: Mutex::new(ScanControl::default()),
            scan_done: Condvar::new(),
            scanning: AtomicBool::new(false),
            repairing: AtomicBool::new(false),
            stopped: Arc::new(AtomicBool::new(false)),
            watcher: Mutex::new(None),
        }))
    }

    /// Prepares `.valence` and `.stignore`, indexes playlists, pulls other devices' plays and
    /// favorites, then starts the initial scan and the watcher on background threads.
    pub fn start(self: &Arc<Self>) {
        let mut info = serde_json::Map::new();
        info.insert("appVersion".into(), serde_json::Value::String(self.env.app_version.clone()));
        if let Err(e) = ensure_valence_dir(&self.env.library_root, &self.env.device_id, info)
            .and_then(|_| stignore::ensure_stignore(&self.env.library_root).map(|_| ()))
        {
            tracing::warn!("library: could not prepare .valence: {e}");
        }
        self.claims.sweep();
        if let Err(e) = self.playlist_store().index_all() {
            tracing::warn!("playlists: index failed: {e}");
        }
        if let Err(e) = plays::ingest(&self.db.write(), &self.env.library_root) {
            tracing::warn!("plays: ingest failed: {e}");
        }
        self.ingest_favorites();

        // A schema upgrade added columns existing rows don't have yet: re-read every file once.
        let full =
            kv_get::<serde_json::Value>(&self.db.read(), "library.fullRescanPending").is_some_and(|v| crate::sync::plays::truthy(Some(&v)));
        let me = Arc::clone(self);
        let _ = std::thread::Builder::new().name("valence-initial-scan".into()).spawn(move || match me.rescan(full) {
            Ok(_) => {
                if full {
                    let _ = me.db.write().execute("DELETE FROM kv WHERE key = 'library.fullRescanPending'", []);
                }
            }
            Err(e) => tracing::warn!("library: initial scan failed: {e}"),
        });

        let weak = Arc::downgrade(self);
        match watcher::LibraryWatcher::start(&self.env.library_root, WATCH_DEBOUNCE, RESCAN_INTERVAL, move |change| {
            if let Some(lib) = weak.upgrade() {
                lib.on_watch(change);
            }
        }) {
            Ok(w) => *self.watcher.lock() = Some(w),
            Err(e) => tracing::warn!("library: watching failed, relying on periodic rescans: {e}"),
        }
    }

    /// Stops watching and background work. The database closes when the last `Arc` drops.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        self.watcher.lock().take();
    }

    fn on_watch(self: &Arc<Self>, change: watcher::WatchBatch) {
        match change {
            watcher::WatchBatch::Rescan => {
                let _ = self.rescan(false);
            }
            watcher::WatchBatch::Changes { valence, playlist, audio } => {
                if !valence.is_empty() {
                    if plays::ingest(&self.db.write(), &self.env.library_root).unwrap_or(0) > 0 {
                        self.emit_change(LibraryChange { plays: true, ..Default::default() });
                    }
                    if self.ingest_favorites() > 0 {
                        self.emit_change(LibraryChange { favorites: true, ..Default::default() });
                    }
                    // The folder itself counts too: on Linux, files written right after a folder
                    // appears can arrive before the watch on it, so only the folder is reported.
                    if valence.iter().any(|r| under(r, ".valence/playlists")) {
                        self.reindex_playlists();
                    }
                    if valence.iter().any(|r| under(r, ".valence/themes")) {
                        self.emit(LibraryEvent::ThemesChanged);
                    }
                }
                if !playlist.is_empty() {
                    self.reindex_playlists();
                }
                if !audio.is_empty() {
                    self.on_audio_changed(&audio);
                }
            }
        }
    }

    fn on_audio_changed(self: &Arc<Self>, rels: &[String]) {
        let only_files = rels.iter().all(|r| match std::fs::metadata(to_abs(&self.env.library_root, r)) {
            Ok(m) => !m.is_dir(),
            Err(_) => watcher::looks_like_file(r),
        });
        let result = if only_files && rels.len() < 200 { self.index_paths(rels).map(|_| ()) } else { self.rescan(false).map(|_| ()) };
        if let Err(e) = result {
            tracing::warn!("library: indexing changed files failed: {e}");
        }
    }

    /// Pulls other devices' favorites; returns how many changed (a bad log line never breaks
    /// startup).
    fn ingest_favorites(&self) -> usize {
        match self.favorites.ingest(&self.db.write(), &self.env.library_root) {
            Ok(n) => n,
            Err(e) => {
                tracing::warn!("favorites: ingest failed: {e}");
                0
            }
        }
    }

    fn reindex_playlists(&self) {
        match self.playlist_store().index_all() {
            Ok(()) => self.emit_change(LibraryChange { playlists: true, ..Default::default() }),
            Err(e) => tracing::warn!("playlists: reindex failed: {e}"),
        }
    }

    // ---- events ----

    /// Receives `library:changed`, `library:scanProgress` and theme-folder changes from now on.
    pub fn subscribe(&self) -> Receiver<LibraryEvent> {
        let (tx, rx) = crossbeam_channel::unbounded();
        self.subscribers.lock().push(tx);
        rx
    }

    fn emit(&self, ev: LibraryEvent) {
        self.subscribers.lock().retain(|s| s.send(ev.clone()).is_ok());
    }

    fn emit_change(&self, c: LibraryChange) {
        self.emit(LibraryEvent::Changed(c));
    }

    // ---- accessors ----

    pub fn env(&self) -> &Arc<Env> {
        &self.env
    }

    pub fn root(&self) -> &Path {
        &self.env.library_root
    }

    /// The index database (for the import pipeline and tools; UI code should use the methods).
    pub fn db(&self) -> &Db {
        &self.db
    }

    pub fn is_scanning(&self) -> bool {
        self.scanning.load(Ordering::SeqCst)
    }

    /// "Already in library?" lookups for source browsers.
    pub fn lookup(&self) -> LibraryLookup<'_> {
        LibraryLookup::new(&self.db)
    }

    fn playlist_store(&self) -> PlaylistStore<'_> {
        PlaylistStore::new(&self.db, &self.env.library_root)
    }

    /// Cross-device import locks (`.valence/locks`).
    pub fn claims(&self) -> &Claims {
        &self.claims
    }

    /// Playlists follow a file that moved (an import upgrade landed at another path).
    pub fn path_moved(&self, from_rel: &str, to_rel: &str) -> Result<()> {
        self.playlist_store().path_moved(from_rel, to_rel)
    }

    /// Drops a file from the index right away (an import is about to replace it).
    pub fn remove_from_index(&self, rel: &str) -> Result<bool> {
        let conn = self.db.write();
        self.indexer.lock().remove_by_path(&conn, rel)
    }

    /// Appends an event to this device's `<name>.jsonl` log (the import ledger).
    pub fn append_log(&self, name: &str, event: serde_json::Map<String, serde_json::Value>) -> Result<()> {
        self.device_log.append(name, event, None).map(|_| ())
    }

    /// The library path template (`library.template` setting).
    pub fn template(&self) -> String {
        self.settings.get_or("library.template", DEFAULT_TEMPLATE.to_string())
    }

    /// Path template for one track: rips live under their own top folder, everything else uses
    /// the library template.
    pub fn template_for(&self, tags: &TrackTags) -> String {
        if tags.hq_rip.as_deref().is_some_and(|r| !r.is_empty()) { RIP_TEMPLATE.to_string() } else { self.template() }
    }

    pub fn exists(&self, rel: &str) -> bool {
        to_abs(&self.env.library_root, rel).exists()
    }

    // ---- scanning ----

    /// Blocks until no scan is running (the startup scan included), so the index matches the disk.
    pub fn idle(&self) {
        let mut st = self.scan.lock();
        while st.running {
            self.scan_done.wait(&mut st);
        }
    }

    /// Full diff scan; concurrent calls coalesce (a call during a scan waits for it and queues one
    /// more pass). Blocks until done.
    pub fn rescan(&self, force: bool) -> Result<ScanSummary> {
        {
            let mut st = self.scan.lock();
            if st.running {
                st.queued = true;
                let generation = st.generation;
                while st.generation == generation {
                    self.scan_done.wait(&mut st);
                }
                return Ok(st.last.clone().unwrap_or_default());
            }
            st.running = true;
        }
        self.scanning.store(true, Ordering::SeqCst);
        let mut force = force;
        let result = loop {
            let r = self.scan_once(force);
            let again = {
                let mut st = self.scan.lock();
                std::mem::take(&mut st.queued)
            };
            if !again || r.is_err() || self.stopped.load(Ordering::SeqCst) {
                break r;
            }
            force = false;
        };
        self.scanning.store(false, Ordering::SeqCst);
        {
            let mut st = self.scan.lock();
            st.running = false;
            st.generation += 1;
            if let Ok(s) = &result {
                st.last = Some(s.clone());
            }
        }
        self.scan_done.notify_all();
        self.emit(LibraryEvent::ScanProgress(None));
        result
    }

    fn scan_once(&self, force: bool) -> Result<ScanSummary> {
        let progress = |done: u32, total: u32| {
            if total > 20 && (done.is_multiple_of(25) || done == total) {
                self.emit(LibraryEvent::ScanProgress(Some(ScanProgress { done, total })));
            }
        };
        let opts = ScanOptions { force, only: None, concurrency: 8, stop: Some(self.stopped.clone()) };
        let r = scan_library(&self.env.library_root, &self.db, &self.indexer, &opts, &progress)?;
        let store = self.playlist_store();
        for m in &r.moved {
            store.path_moved(&m.from, &m.to)?;
        }
        if r.added > 0 || r.updated > 0 || r.removed > 0 {
            store.refresh_mirrors()?;
            self.emit_change(LibraryChange { full: true, ..Default::default() });
        }
        if !r.errors.is_empty() {
            tracing::warn!("scan: {} unreadable files, e.g. {:?}", r.errors.len(), r.errors.iter().take(5).collect::<Vec<_>>());
        }
        self.repair_shared_ids();
        Ok(r.summary())
    }

    /// Indexes specific files right away (used after imports and tag edits).
    pub fn index_paths(&self, rels: &[String]) -> Result<ScanResult> {
        let opts = ScanOptions { force: true, only: Some(rels.to_vec()), concurrency: 8, stop: None };
        let r = scan_library(&self.env.library_root, &self.db, &self.indexer, &opts, &|_, _| {})?;
        let store = self.playlist_store();
        for m in &r.moved {
            store.path_moved(&m.from, &m.to)?;
        }
        if r.added > 0 || r.updated > 0 || r.removed > 0 {
            store.refresh_mirrors()?;
            self.emit_change(LibraryChange { albums: Some(r.touched_albums.clone()), ..Default::default() });
        }
        if r.added > 0 {
            self.repair_shared_ids();
        }
        Ok(r)
    }

    /// Indexes the audio in one folder that the index doesn't have yet, for a check that can't
    /// wait for the watcher (it reports files Syncthing delivered after a debounce, and can drop
    /// them).
    pub fn index_new_in(&self, rel_dir: &str) -> Result<()> {
        let dir = resolve_dir_casing(&self.env.library_root, rel_dir);
        let Ok(entries) = std::fs::read_dir(to_abs(&self.env.library_root, &dir)) else { return Ok(()) };
        let fresh: Vec<String> = {
            let conn = self.db.read();
            let mut known = conn.prepare_cached("SELECT 1 FROM tracks WHERE path_key = ?")?;
            let mut out = Vec::new();
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if !is_track_name(&name) {
                    continue;
                }
                let rel = if dir.is_empty() { name } else { format!("{dir}/{name}") };
                if !known.exists([path_key(&rel)])? {
                    out.push(rel);
                }
            }
            out
        };
        if !fresh.is_empty() {
            self.index_paths(&fresh)?;
        }
        Ok(())
    }

    /// Indexes a file from an already-known probe (avoids a second read right after an import).
    pub fn index_probed(&self, rel: &str, probe: &ProbeResult) -> Result<i64> {
        let meta =
            std::fs::metadata(to_abs(&self.env.library_root, rel)).map_err(|e| Error::io_at(to_abs(&self.env.library_root, rel), e))?;
        let st = indexer::FileStat { size: meta.len() as i64, mtime_ms: crate::sync::device_log::mtime_ms(&meta) };
        let conn = self.db.write();
        let mut ix = self.indexer.lock();
        let r = ix.upsert(&conn, rel, &st, probe, None, None)?;
        ix.flush_albums(&conn)?;
        Ok(r.id)
    }

    /// Moves one copy of a track to the Trash. Its plays, like, rating and playlist entries go to
    /// the copy that stays. The caller is responsible for the user having agreed to this exact file.
    pub fn trash_copy(&self, rel: &str, keep_rel: &str) -> Result<()> {
        let row = |conn: &Connection, r: &str| -> Result<Option<(i64, Option<String>, u8)>> {
            Ok(conn
                .query_row("SELECT id, valence_id, rating FROM tracks WHERE rel_path = ?", [r], |x| {
                    Ok((x.get(0)?, x.get(1)?, x.get::<_, Option<i64>>(2)?.unwrap_or(0) as u8))
                })
                .optional()?)
        };
        let (copy, keep) = {
            let conn = self.db.read();
            (row(&conn, rel)?, row(&conn, keep_rel)?)
        };
        organizer::trash(&to_abs(&self.env.library_root, rel))?;
        if let (Some(copy), Some(keep)) = (copy, keep) {
            self.rekey_track(&track_key(copy.1.as_deref(), rel), &track_key(keep.1.as_deref(), keep_rel))?;
            if copy.2 != 0 && keep.2 == 0 {
                self.set_rating(&[keep.0], copy.2)?;
            }
        }
        self.playlist_store().path_moved(rel, keep_rel)?;
        self.index_paths(&[rel.to_string()])?;
        Ok(())
    }

    /// Moves a track's plays and like to a new key (a path-keyed file was replaced by one with an ID).
    pub fn rekey_track(&self, from: &str, to: &str) -> Result<()> {
        if from.is_empty() || to.is_empty() || from == to {
            return Ok(());
        }
        let conn = self.db.write();
        conn.execute("UPDATE plays SET track_key = ? WHERE track_key = ?", params![to, from])?;
        // The like is logged, so other devices follow it.
        self.favorites.move_key(&conn, FavoriteCode::Track, from, to)?;
        drop(conn);
        self.emit_change(LibraryChange { plays: true, favorites: true, ..Default::default() });
        Ok(())
    }

    /// Gives each file its own Valence ID. A file that shares one with another library file is an
    /// edit cut from it (its tags came along: a radio edit made from a download), so plays, likes
    /// and the player would treat the two as one track. The original keeps the ID: the
    /// first-added track, or, for files that arrived together (one scan), the shortest name, since
    /// an edit is usually the original's name plus a suffix. The copy gets a new ID written into
    /// its tags, so every device agrees. The new ID is derived from the old ID and the path, so two
    /// desktops repairing the same file write the same bytes. Only this device's (or ownerless)
    /// files are re-tagged, and two files of the same size and length are left alone: that is one
    /// file seen at two paths, e.g. while Syncthing moves it. Returns how many were re-tagged.
    pub fn repair_shared_ids(&self) -> usize {
        if self.repairing.swap(true, Ordering::SeqCst) {
            return 0;
        }
        let n = self.do_repair_shared_ids().unwrap_or_else(|e| {
            tracing::warn!("library: shared Valence ID repair failed: {e}");
            0
        });
        self.repairing.store(false, Ordering::SeqCst);
        n
    }

    fn do_repair_shared_ids(&self) -> Result<usize> {
        struct Row {
            id: i64,
            rel_path: String,
            size: i64,
            duration_ms: i64,
            owner_device: Option<String>,
            added_at: i64,
        }
        let groups: Vec<(String, Vec<Row>)> = {
            let conn = self.db.read();
            let shared: Vec<String> = conn
                .prepare("SELECT valence_id FROM tracks WHERE valence_id IS NOT NULL GROUP BY valence_id HAVING count(*) > 1")?
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            let mut out = Vec::new();
            let mut stmt = conn.prepare(
                "SELECT id, rel_path, size, duration_ms, owner_device, added_at FROM tracks WHERE valence_id = ? ORDER BY added_at, id",
            )?;
            for vid in shared {
                let rows = stmt
                    .query_map([&vid], |r| {
                        Ok(Row {
                            id: r.get(0)?,
                            rel_path: r.get(1)?,
                            size: r.get(2)?,
                            duration_ms: r.get(3)?,
                            owner_device: r.get(4)?,
                            added_at: r.get(5)?,
                        })
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                out.push((vid, rows));
            }
            out
        };
        let mut changed = Vec::new();
        for (vid, rows) in groups {
            let present: Vec<&Row> = rows.iter().filter(|r| to_abs(&self.env.library_root, &r.rel_path).exists()).collect();
            if present.len() < 2 {
                continue;
            }
            let first = present[0].added_at;
            let name = |r: &Row| r.rel_path.rsplit('/').next().unwrap_or("").to_string();
            let mut candidates: Vec<&Row> = present.iter().copied().filter(|r| r.added_at - first < 60_000).collect();
            candidates.sort_by(|a, b| {
                crate::js::utf16_len(&name(a)).cmp(&crate::js::utf16_len(&name(b))).then_with(|| locale_compare(&a.rel_path, &b.rel_path))
            });
            let Some(keep) = candidates.first().copied() else { continue };
            for copy in &present {
                if copy.id == keep.id || copy.owner_device.as_deref().is_some_and(|o| o != self.env.device_id) {
                    continue;
                }
                if copy.size == keep.size && (copy.duration_ms - keep.duration_ms).abs() <= 1000 {
                    continue;
                }
                let abs = to_abs(&self.env.library_root, &copy.rel_path);
                let outcome = (|| -> Result<bool> {
                    let p = tags::probe_file(&abs, true)?;
                    if p.tags.valence_id.as_deref() != Some(vid.as_str()) {
                        return Ok(false); // already changed on disk; the next index picks it up
                    }
                    let mut t = p.tags.clone();
                    t.valence_id = Some(derived_valence_id(&vid, &copy.rel_path));
                    tags::write_tags(&abs, &t, &tags::WriteOptions { artwork: tags::ArtworkChange::Set(p.picture.clone()), clean: true })?;
                    Ok(true)
                })();
                match outcome {
                    Ok(true) => {
                        tracing::info!("library: {} shared a Valence ID with {}; gave it its own", copy.rel_path, keep.rel_path);
                        changed.push(copy.rel_path.clone());
                    }
                    Ok(false) => {}
                    Err(e) => tracing::warn!("library: could not give {} its own Valence ID: {e}", copy.rel_path),
                }
            }
        }
        if !changed.is_empty() {
            self.index_paths(&changed)?;
        }
        Ok(changed.len())
    }

    // ---- library:* reads ----

    /// `library:stats`.
    pub fn stats(&self) -> Result<LibraryStats> {
        queries::library_stats(&self.db.read(), &self.env.library_root, self.is_scanning())
    }

    /// `library:tracks`.
    pub fn tracks(&self, q: &TrackQuery) -> Result<TracksPage> {
        queries::query_tracks(&self.db.read(), q)
    }

    /// `library:trackIds`: ids in query order (for "play all").
    pub fn track_ids(&self, q: &TrackQuery) -> Result<Vec<i64>> {
        let q = TrackQuery { limit: Some(q.limit.unwrap_or(1_000_000)), offset: Some(0), ..q.clone() };
        Ok(queries::query_tracks(&self.db.read(), &q)?.rows.into_iter().map(|r| r.id).collect())
    }

    /// `library:track`.
    pub fn track(&self, id: i64) -> Result<Option<TrackRow>> {
        queries::track_by_id(&self.db.read(), id)
    }

    /// `library:tracksByIds` (in the order given; unknown ids skipped).
    pub fn tracks_by_ids(&self, ids: &[i64]) -> Result<Vec<TrackRow>> {
        queries::tracks_by_ids(&self.db.read(), ids)
    }

    /// `library:albums`.
    pub fn albums(&self, q: &AlbumQuery) -> Result<Vec<AlbumRow>> {
        queries::query_albums(&self.db.read(), q)
    }

    /// `library:albumsPage` (default limit 200).
    pub fn albums_page(&self, q: &AlbumQuery) -> Result<AlbumsPage> {
        queries::query_albums_page(&self.db.read(), q)
    }

    /// `library:album`.
    pub fn album(&self, id: i64) -> Result<Option<AlbumDetail>> {
        let conn = self.db.read();
        let Some(album) = queries::album_by_id(&conn, id)? else { return Ok(None) };
        let tracks = queries::query_tracks(&conn, &TrackQuery { album_id: Some(id), ..Default::default() })?.rows;
        Ok(Some(AlbumDetail { album, tracks }))
    }

    /// `library:artists`.
    pub fn artists(&self, q: &ArtistQuery) -> Result<Vec<ArtistRow>> {
        queries::query_artists(&self.db.read(), q)
    }

    /// `library:genres`.
    pub fn genres(&self, q: &GenreQuery) -> Result<Vec<GenreRow>> {
        queries::query_genres(&self.db.read(), q)
    }

    /// `library:search` (collection defaults to Main).
    pub fn search(&self, text: &str, collection: LibraryCollection) -> Result<SearchResult> {
        queries::search_library(&self.db.read(), text, collection)
    }

    /// `library:favoriteCounts` (the IPC default is All).
    pub fn favorite_counts(&self, collection: LibraryCollection) -> Result<FavoriteCounts> {
        queries::favorite_counts(&self.db.read(), collection)
    }

    /// `library:ripGames`.
    pub fn rip_games(&self) -> Result<Vec<RipGameRow>> {
        queries::rip_games(&self.db.read())
    }

    /// `library:history`: every device's plays, newest first (default 300, at most 2000).
    pub fn history(&self, limit: Option<u32>) -> Result<Vec<HistoryEntry>> {
        let limit = limit.map(|l| l.clamp(1, 2000)).unwrap_or(300);
        queries::listening_history(&self.db.read(), limit)
    }

    /// `library:listeningStats`.
    pub fn listening_stats(&self, range: StatsRange) -> Result<ListeningStats> {
        let conn = self.db.read();
        let lib = queries::library_stats(&conn, &self.env.library_root, self.is_scanning())?;
        insights::listening_stats(&conn, range, lib, crate::sync::hlc::system_now() as i64)
    }

    /// `library:similar`: up to `n` main-library track ids for autoplay after the seeds.
    pub fn similar(&self, seed_ids: &[i64], exclude_ids: &[i64], n: u32) -> Result<Vec<i64>> {
        insights::similar_tracks(
            &self.db.read(),
            seed_ids,
            exclude_ids,
            n,
            &mut insights::default_random(),
            crate::sync::hlc::system_now() as i64,
        )
    }

    /// `library:playItems`: what the player needs for each track id (order kept).
    pub fn play_items(&self, ids: &[i64]) -> Result<Vec<LibraryPlayItem>> {
        Ok(self.tracks_by_ids(ids)?.iter().map(|t| self.play_item(t)).collect())
    }

    pub fn play_item(&self, t: &TrackRow) -> LibraryPlayItem {
        LibraryPlayItem {
            // One id per library row: two files can carry the same Valence ID (an edit cut from a
            // downloaded file keeps its tags), and the player must never confuse them.
            id: format!("t{}", t.id),
            track_id: t.id,
            path: to_abs(&self.env.library_root, &t.rel_path),
            title: t.title.clone(),
            artist: t.artist.clone(),
            album: t.album.clone(),
            album_key: t.album_id.map(|a| format!("a{a}")),
            track_no: t.track_no,
            disc_no: t.disc_no,
            duration_ms: t.duration_ms,
            art_hash: t.art_hash.clone(),
            valence_id: t.valence_id.clone(),
            rg: ReplayGainInfo {
                track_gain: t.rg_track_gain,
                track_peak: t.rg_track_peak,
                album_gain: t.rg_album_gain,
                album_peak: t.rg_album_peak,
            },
        }
    }

    // ---- art ----

    /// A cached square JPEG of the cover with this hash, at least `size` px (snapped to 64, 128,
    /// 300, 600 or 1200); `size` 0 gives the embedded picture at full size. Renders on first use.
    pub fn art_path(&self, hash: &str, size: u32) -> Result<Option<PathBuf>> {
        self.art.path(&self.db, hash, size)
    }

    /// `library:artColor`.
    pub fn art_color(&self, hash: &str) -> Option<ArtColor> {
        if hash.is_empty() {
            return None;
        }
        self.art.color(&self.db, hash)
    }

    /// `library:artOriginal`: the archived cover-original if there is one, else the full-size
    /// embedded art.
    pub fn art_original(&self, album_id: i64) -> Result<Option<ArtOriginal>> {
        self.art.original_for(&self.db, album_id)
    }

    // ---- themes ----

    /// `settings:themes`: user themes from `~/Music/.valence/themes/*.json`.
    pub fn themes(&self) -> UserThemes {
        themes::load_user_themes(&self.env.library_root)
    }

    /// `settings:themeExample`: writes the example theme (unless one exists), returns its path.
    pub fn write_example_theme(&self) -> Result<PathBuf> {
        themes::write_example_theme(&self.env.library_root)
    }

    // ---- writes ----

    /// `library:recordPlay`.
    pub fn record_play(&self, p: &RecordPlay) -> Result<()> {
        let Some(t) = self.track(p.track_id)? else { return Ok(()) };
        let ev = PlayEvent {
            track_key: track_key(t.valence_id.as_deref(), &t.rel_path),
            played_at: p.played_at,
            ms: p.ms,
            completed: p.completed,
            skipped: p.skipped,
        };
        plays::record(&self.db.write(), &self.device_log, &self.env.device_id, &ev)?;
        self.emit_change(LibraryChange { tracks: Some(vec![t.id]), plays: true, ..Default::default() });
        Ok(())
    }

    /// `library:setRating`: writes POPM / RATING into each file, then re-indexes.
    pub fn set_rating(&self, ids: &[i64], stars: u8) -> Result<()> {
        let mut rels = Vec::new();
        for t in self.tracks_by_ids(ids)? {
            tags::write_rating(&to_abs(&self.env.library_root, &t.rel_path), stars)?;
            rels.push(t.rel_path);
        }
        self.index_paths(&rels)?;
        Ok(())
    }

    /// `library:setLiked`: likes or unlikes tracks / albums (by id) or artists (by album artist).
    pub fn set_liked(&self, req: &SetLikedRequest, liked: bool) -> Result<()> {
        match req {
            SetLikedRequest::Artist { names } => {
                let keys: Vec<String> = names.iter().map(|n| artist_favorite_key(n)).collect();
                self.favorites.set(&self.db.write(), FavoriteCode::Artist, &keys, liked, None)?;
                self.emit_change(LibraryChange { favorites: true, ..Default::default() });
            }
            SetLikedRequest::Track { ids } => {
                let keys: Vec<String> = self.tracks_by_ids(ids)?.iter().map(|t| track_key(t.valence_id.as_deref(), &t.rel_path)).collect();
                self.favorites.set(&self.db.write(), FavoriteCode::Track, &keys, liked, None)?;
                self.emit_change(LibraryChange { favorites: true, tracks: Some(ids.clone()), ..Default::default() });
            }
            SetLikedRequest::Album { ids } => {
                let keys: Vec<String> = {
                    let conn = self.db.read();
                    let mut stmt = conn.prepare_cached("SELECT album_key FROM albums WHERE id IN (SELECT value FROM json_each(?))")?;
                    stmt.query_map([serde_json::to_string(ids)?], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
                };
                self.favorites.set(&self.db.write(), FavoriteCode::Album, &keys, liked, None)?;
                self.emit_change(LibraryChange { favorites: true, albums: Some(ids.clone()), ..Default::default() });
            }
        }
        Ok(())
    }

    /// `library:getTags`: the file's tags as stored, and whether it has embedded art.
    pub fn get_tags(&self, id: i64) -> Result<Option<TagsInfo>> {
        let Some(t) = self.track(id)? else { return Ok(None) };
        let p = tags::probe_file(&to_abs(&self.env.library_root, &t.rel_path), true)?;
        Ok(Some(TagsInfo { has_art: p.picture.is_some(), tags: p.tags }))
    }

    /// `library:editTags`: Get Info edits. Rewrites tags, then re-paths each file per the template
    /// (user edits move files on this device).
    pub fn edit_tags(&self, req: &EditTagsRequest) -> Result<EditTagsResult> {
        let edits: Vec<(i64, TagPatch)> = req.ids.iter().map(|id| (*id, req.patch.clone())).collect();
        self.edit_tags_each(&edits, tags::ArtworkChange::Keep)
    }

    /// `library:setArtwork`: replaces (Some) or removes (None) the embedded cover.
    pub fn set_artwork(&self, ids: &[i64], artwork: Option<Artwork>) -> Result<EditTagsResult> {
        let edits: Vec<(i64, TagPatch)> = ids.iter().map(|id| (*id, TagPatch::new())).collect();
        self.edit_tags_each(&edits, tags::ArtworkChange::Set(artwork))
    }

    /// `edit_tags` with a patch per track (a season renumber); everything is re-indexed together
    /// at the end.
    pub fn edit_tags_each(&self, edits: &[(i64, TagPatch)], artwork: tags::ArtworkChange) -> Result<EditTagsResult> {
        let mut res = EditTagsResult::default();
        let mut changed = Vec::new();
        let mut taken: HashSet<String> = HashSet::new();
        let patches: HashMap<i64, &TagPatch> = edits.iter().map(|(id, p)| (*id, p)).collect();
        let ids: Vec<i64> = edits.iter().map(|(id, _)| *id).collect();
        let albums_before = self.album_keys_of(&ids)?;
        for t in self.tracks_by_ids(&ids)? {
            let outcome = (|| -> Result<String> {
                let abs = to_abs(&self.env.library_root, &t.rel_path);
                let p = tags::probe_file(&abs, true)?;
                let tags_new = tags::apply_patch(&p.tags, patches.get(&t.id).copied().unwrap_or(&TagPatch::new()))?;
                let art = match &artwork {
                    tags::ArtworkChange::Keep => tags::ArtworkChange::Set(p.picture.clone()),
                    other => other.clone(),
                };
                tags::write_tags(&abs, &tags_new, &tags::WriteOptions { artwork: art, clean: true })?;
                res.updated += 1;
                let ext = t.rel_path.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
                // path_key folds case and Unicode normalization: on macOS, Syncthing stores "é" as
                // "e" + a combining accent, and the file must still count as itself (or it becomes
                // "Title (2)").
                let me = path_key(&t.rel_path);
                let target = choose_rel_path(
                    &self.env.library_root,
                    &tags_new,
                    ext,
                    &self.template_for(&tags_new),
                    &|r: &str| path_key(r) == me,
                    &taken,
                );
                taken.insert(path_key(&target));
                // A target that differs only in normalization is the same name: leave the file.
                let moving = nfc(&target) != nfc(&t.rel_path);
                if moving {
                    move_within_library(&self.env.library_root, &t.rel_path, &target)?;
                    let conn = self.db.write();
                    // Keep the row (id, added_at, path-keyed plays) by renaming it before re-indexing.
                    conn.execute("UPDATE tracks SET rel_path = ?, path_key = ? WHERE id = ?", params![target, path_key(&target), t.id])?;
                    conn.execute(
                        "UPDATE plays SET track_key = ? WHERE track_key = ?",
                        params![format!("path:{target}"), format!("path:{}", t.rel_path)],
                    )?;
                    // A like follows a path-keyed track (logged, so other devices follow too).
                    if t.valence_id.is_none() {
                        self.favorites.move_key(&conn, FavoriteCode::Track, &format!("path:{}", t.rel_path), &format!("path:{target}"))?;
                    }
                    drop(conn);
                    self.playlist_store().path_moved(&t.rel_path, &target)?;
                    res.moved += 1;
                }
                Ok(if moving { target } else { t.rel_path.clone() })
            })();
            match outcome {
                Ok(rel) => changed.push(rel),
                Err(e) => res.errors.push(EditTagsError { id: t.id, error: e.to_string() }),
            }
        }
        self.index_paths(&changed)?;
        self.follow_liked_albums(&albums_before)?;
        Ok(res)
    }

    /// album_key of each track's album, for following a liked album when tags move its tracks.
    fn album_keys_of(&self, ids: &[i64]) -> Result<HashMap<i64, String>> {
        let conn = self.db.read();
        let mut stmt = conn.prepare_cached(
            "SELECT t.id, a.album_key FROM tracks t JOIN albums a ON a.id = t.album_id WHERE t.id IN (SELECT value FROM json_each(?))",
        )?;
        let rows = stmt.query_map([serde_json::to_string(ids)?], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// A liked album whose tracks all moved to another album (new folder or title) stays liked there.
    fn follow_liked_albums(&self, before: &HashMap<i64, String>) -> Result<()> {
        let liked: Vec<String> = {
            let conn = self.db.read();
            let mut out: Vec<String> = Vec::new();
            for k in before.values() {
                if !out.contains(k) && FavoritesLog::get(&conn, FavoriteCode::Album, k)?.is_some_and(|r| r.liked) {
                    out.push(k.clone());
                }
            }
            out
        };
        if liked.is_empty() {
            return Ok(());
        }
        let ids: Vec<i64> = before.keys().copied().collect();
        let after = self.album_keys_of(&ids)?;
        let conn = self.db.write();
        for old in liked {
            if conn.prepare_cached("SELECT 1 FROM albums WHERE album_key = ?")?.exists([&old])? {
                continue;
            }
            let mut votes: Vec<(String, u32)> = Vec::new();
            for (id, k) in before {
                if *k != old {
                    continue;
                }
                if let Some(now) = after.get(id).filter(|n| **n != old) {
                    match votes.iter_mut().find(|(v, _)| v == now) {
                        Some(slot) => slot.1 += 1,
                        None => votes.push((now.clone(), 1)),
                    }
                }
            }
            votes.sort_by_key(|v| std::cmp::Reverse(v.1));
            if let Some((target, _)) = votes.first() {
                self.favorites.move_key(&conn, FavoriteCode::Album, &old, target)?;
            }
        }
        Ok(())
    }

    /// `library:reveal`: shows the file in Explorer / Finder / the file manager.
    pub fn reveal(&self, id: i64) -> Result<()> {
        let Some(t) = self.track(id)? else { return Ok(()) };
        organizer::show_in_folder(&to_abs(&self.env.library_root, &t.rel_path))
    }

    // ---- playlists ----

    fn rel_paths(&self, track_ids: &[i64]) -> Result<Vec<String>> {
        Ok(self.tracks_by_ids(track_ids)?.into_iter().map(|t| t.rel_path).collect())
    }

    /// `library:playlists`.
    pub fn playlists(&self) -> Result<Vec<PlaylistInfo>> {
        self.playlist_store().list()
    }

    /// `library:playlistTracks` (smart playlists are evaluated now).
    pub fn playlist_tracks(&self, id: &str) -> Result<Vec<TrackRow>> {
        let rels = self.playlist_store().items(id)?;
        if rels.is_empty() {
            return Ok(Vec::new());
        }
        let ids: Vec<i64> = {
            let conn = self.db.read();
            let mut stmt = conn.prepare_cached("SELECT id, rel_path FROM tracks WHERE rel_path IN (SELECT value FROM json_each(?))")?;
            let by_path: HashMap<String, i64> =
                stmt.query_map([serde_json::to_string(&rels)?], |r| Ok((r.get(1)?, r.get(0)?)))?.collect::<rusqlite::Result<_>>()?;
            rels.iter().filter_map(|r| by_path.get(r).copied()).collect()
        };
        self.tracks_by_ids(&ids)
    }

    /// `library:createPlaylist`: a new regular playlist; returns its id.
    pub fn create_playlist(&self, name: &str, track_ids: &[i64]) -> Result<String> {
        let id = self.playlist_store().create(name, &self.rel_paths(track_ids)?)?;
        self.emit_change(LibraryChange { playlists: true, ..Default::default() });
        Ok(id)
    }

    /// `library:addToPlaylist`. Returns the playlist's id afterwards: editing a mirrored
    /// playlist makes it a regular one.
    pub fn add_to_playlist(&self, id: &str, track_ids: &[i64]) -> Result<String> {
        let new_id = self.playlist_store().add_items(id, &self.rel_paths(track_ids)?)?;
        self.emit_change(LibraryChange { playlists: true, ..Default::default() });
        Ok(new_id)
    }

    /// `library:setPlaylistItems` (reorder / remove). Returns the playlist's id afterwards.
    pub fn set_playlist_items(&self, id: &str, track_ids: &[i64]) -> Result<String> {
        let new_id = self.playlist_store().set_items(id, &self.rel_paths(track_ids)?)?;
        self.emit_change(LibraryChange { playlists: true, ..Default::default() });
        Ok(new_id)
    }

    /// `library:renamePlaylist`. Returns the playlist's id afterwards.
    pub fn rename_playlist(&self, id: &str, name: &str) -> Result<String> {
        let new_id = self.playlist_store().rename(id, name)?;
        self.emit_change(LibraryChange { playlists: true, ..Default::default() });
        Ok(new_id)
    }

    /// `library:deletePlaylist` (its file goes to the OS trash).
    pub fn delete_playlist(&self, id: &str) -> Result<()> {
        self.playlist_store().remove(id)?;
        self.emit_change(LibraryChange { playlists: true, ..Default::default() });
        Ok(())
    }

    /// `library:saveSmartPlaylist`: creates (id None) or updates a smart playlist; returns its id.
    pub fn save_smart_playlist(&self, name: &str, rules: &SmartRules, id: Option<&str>) -> Result<String> {
        let r = self.playlist_store().save_smart(name, rules, id)?;
        self.emit_change(LibraryChange { playlists: true, ..Default::default() });
        Ok(r)
    }

    /// Mirrors a source playlist as a relative m3u8 in `~/Music/Playlists` (import seam).
    pub fn mirror_playlist(&self, name: &str, source_key: &str, tracks: &[lookup::BadgeQueryTrack]) -> Result<()> {
        self.playlist_store().mirror(name, source_key, tracks)?;
        self.emit_change(LibraryChange { playlists: true, ..Default::default() });
        Ok(())
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::SeqCst);
    }
}

/// `rel` is the folder `dir` or something inside it (library-relative, "/"-separated).
fn under(rel: &str, dir: &str) -> bool {
    rel.strip_prefix(dir).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

fn nfc(s: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    s.nfc().collect()
}

/// `a.localeCompare(b)` approximated: case-insensitive first, then exact (ICU's root collation
/// orders letters this way for the ASCII-ish paths this is used on).
pub(crate) fn locale_compare(a: &str, b: &str) -> std::cmp::Ordering {
    a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| b.cmp(a))
}

/// A UUID (version 5 layout) from the shared ID and the copy's path: the same on every device.
pub fn derived_valence_id(shared: &str, rel_path: &str) -> String {
    let mut h: [u8; 20] = Sha1::digest(format!("valence-id|{shared}|{}", nfc(rel_path).to_lowercase()).as_bytes()).into();
    h[6] = (h[6] & 0x0f) | 0x50;
    h[8] = (h[8] & 0x3f) | 0x80;
    let x = hex::encode(&h[..16]);
    format!("{}-{}-{}-{}-{}", &x[0..8], &x[8..12], &x[12..16], &x[16..20], &x[20..32])
}
