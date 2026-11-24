//! YouTube playlist → season albums. Syncs the user's public SiIvaGunner playlist on startup, every
//! six hours and on demand; queues uploads not yet in the library; keeps each season album numbered
//! by upload time; owns the season table and covers (re-filing and re-embedding when they change).
//!
//! Numbering is per season: an import renumbers its own season once the batch is done, and startup
//! renumbers only the seasons left out of order. Ties in upload time go by video id, then path, so
//! every device numbers a season the same way and they never fight over the tags through Syncthing.
//!
//! Every desktop syncs the playlist, so a video one device filed can look missing on another for as
//! long as Syncthing takes to deliver it. The other devices' ledgers say it's on its way, so nothing
//! downloads it again unless it hasn't turned up after [`ARRIVAL_GRACE_MS`].

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use base64::Engine;
use parking_lot::{Condvar, Mutex};
use serde::{Deserialize, Serialize};
use valence_core::Library;
use valence_core::library::organizer::to_abs;
use valence_core::library::scanner::{ExactPaths, walk_library};
use valence_core::model::{Artwork, SourceKind, TagPatch};
use valence_core::sync::ledger::keys_filed_elsewhere;
use valence_core::tags::{ArtworkChange, is_audio_path, probe_file};
use valence_core::{Env, Settings};
use valence_import::source::{EnqueueRequest, ImportQueue, SourceError, SourceErrorKind};

use super::duplicates::{RipCopy, plan_duplicates};
use super::ipc::*;
use super::metadata::SIIVAGUNNER_CHANNEL_ID;
use super::playlist::{PlaylistEntry, parse_flat_playlist, playlist_url};
use super::seasons::{SeasonStore, normalize_cover, placeholder_svg, season_album, season_for, svg_to_jpeg, validate_seasons};
use super::ytdlp::{RunOptions, YtDlpRunner, yt_dlp_error};
use crate::clock::now_ms;
use crate::context::{EventSink, SourceEvent};

pub const PLAYLIST_KEY: &str = "library.rips.youtubePlaylist";
pub const AUTOSYNC_KEY: &str = "rips.youtube.autoSync";
const SYNC_EVERY_MS: u64 = 6 * 3_600_000;
const FIRST_SYNC_DELAY_MS: u64 = 20_000;
const RENUMBER_DELAY_MS: u64 = 15_000;
/// How long a video another device filed may take to get here, from when this device first needed it.
pub const ARRIVAL_GRACE_MS: u64 = 3 * 24 * 3_600_000;
const VIDEO_KEY: &str = "youtube:";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeasonRow {
    pub id: i64,
    pub rel_path: String,
    pub youtube_uploaded: Option<String>,
    pub track_no: Option<u32>,
    pub track_total: Option<u32>,
}

/// Tracks whose number isn't their place in the season (rows in upload order), with the right one:
/// `(id, track, total)`.
pub fn misnumbered(rows: &[SeasonRow]) -> Vec<(i64, u32, u32)> {
    let n = rows.len() as u32;
    rows.iter()
        .enumerate()
        .filter(|(i, r)| !(r.track_no == Some(*i as u32 + 1) && r.track_total == Some(n)))
        .map(|(i, r)| (r.id, i as u32 + 1, n))
        .collect()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct StateFile {
    last_sync: Option<u64>,
    playlist_title: Option<String>,
    entries: Vec<PlaylistEntry>,
    summary: Option<String>,
    error: Option<String>,
    /// Videos another device filed that aren't here yet → when this device first noticed.
    awaiting: BTreeMap<String, u64>,
}

#[derive(Default)]
struct Timers {
    next_sync: Option<u64>,
    renumber: HashMap<String, u64>,
    stop: bool,
}

pub struct YoutubeServiceDeps {
    pub env: Arc<Env>,
    pub settings: Arc<Settings>,
    pub library: Arc<Library>,
    pub queue: Arc<dyn ImportQueue>,
    pub events: EventSink,
    pub ytdlp: Arc<dyn YtDlpRunner>,
}

/// YouTube rips as the UI sees them. Methods block; call them off the UI thread.
pub struct YoutubeService {
    d: YoutubeServiceDeps,
    pub seasons: SeasonStore,
    state: Mutex<StateFile>,
    syncing: AtomicBool,
    sync_lock: Mutex<()>,
    renumber_lock: Mutex<()>,
    placeholders: Mutex<HashMap<String, Vec<u8>>>,
    timers: Mutex<Timers>,
    wake: Condvar,
}

fn err(kind: SourceErrorKind, m: impl Into<String>) -> SourceError {
    SourceError::new(kind, m)
}

fn db_err(e: impl std::fmt::Display) -> SourceError {
    err(SourceErrorKind::Parse, e.to_string())
}

impl YoutubeService {
    pub fn new(d: YoutubeServiceDeps) -> Arc<Self> {
        let state_file = d.env.data_dir.join("cache").join("youtube-playlist.json");
        let state = std::fs::read_to_string(&state_file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        Arc::new(YoutubeService {
            seasons: SeasonStore::new(&d.env.library_root),
            d,
            state: Mutex::new(state),
            syncing: AtomicBool::new(false),
            sync_lock: Mutex::new(()),
            renumber_lock: Mutex::new(()),
            placeholders: Mutex::new(HashMap::new()),
            timers: Mutex::new(Timers::default()),
            wake: Condvar::new(),
        })
    }

    fn state_file(&self) -> PathBuf {
        self.d.env.data_dir.join("cache").join("youtube-playlist.json")
    }

    fn save_state(&self) {
        let text = match serde_json::to_string(&*self.state.lock()) {
            Ok(t) => t,
            Err(_) => return,
        };
        let f = self.state_file();
        let r = f.parent().map(std::fs::create_dir_all).unwrap_or(Ok(())).and_then(|_| std::fs::write(&f, text));
        if let Err(e) = r {
            tracing::warn!("youtube: could not save sync state: {e}");
        }
    }

    /// The playlist link from settings, normalized; None when unset or not a playlist.
    pub fn url(&self) -> Option<String> {
        playlist_url(self.d.settings.get(PLAYLIST_KEY).and_then(|v| v.as_str().map(str::to_string)).as_deref())
    }

    pub fn auto_sync(&self) -> bool {
        self.d.settings.get_or(AUTOSYNC_KEY, true)
    }

    // ---- timers ----

    /// Starts the background work: the sync schedule (follows the playlist and auto-sync
    /// settings), delayed renumbers, and a renumber of seasons left out of order once the startup
    /// scan is done.
    pub fn start(self: &Arc<Self>) {
        self.reschedule();
        let me = self.clone();
        let _ = std::thread::Builder::new().name("youtube-timers".into()).spawn(move || me.timer_loop());
        let me = self.clone();
        let rx = self.d.settings.subscribe();
        let _ = std::thread::Builder::new().name("youtube-settings".into()).spawn(move || {
            for change in rx.iter() {
                if me.timers.lock().stop {
                    return;
                }
                if change.key == PLAYLIST_KEY || change.key == AUTOSYNC_KEY {
                    me.reschedule();
                    me.broadcast();
                }
            }
        });
        let me = self.clone();
        let _ = std::thread::Builder::new().name("youtube-renumber-check".into()).spawn(move || {
            me.d.library.idle();
            for album in me.misnumbered_seasons() {
                me.schedule_renumber(&album);
            }
        });
    }

    pub fn stop(&self) {
        let mut t = self.timers.lock();
        t.stop = true;
        t.next_sync = None;
        t.renumber.clear();
        self.wake.notify_all();
    }

    fn reschedule(&self) {
        let mut t = self.timers.lock();
        t.next_sync = None;
        if self.auto_sync() && self.url().is_some() {
            let due = self.state.lock().last_sync.unwrap_or(0) + SYNC_EVERY_MS;
            let wait = due.saturating_sub(now_ms()).clamp(FIRST_SYNC_DELAY_MS, SYNC_EVERY_MS);
            t.next_sync = Some(now_ms() + wait);
        }
        self.wake.notify_all();
    }

    fn timer_loop(self: Arc<Self>) {
        loop {
            let mut due_sync = false;
            let mut due_albums = Vec::new();
            {
                let mut t = self.timers.lock();
                if t.stop {
                    return;
                }
                let now = now_ms();
                if t.next_sync.is_some_and(|n| n <= now) {
                    due_sync = true;
                    t.next_sync = Some(now + SYNC_EVERY_MS);
                }
                let ready: Vec<String> = t.renumber.iter().filter(|(_, at)| **at <= now).map(|(a, _)| a.clone()).collect();
                for a in ready {
                    t.renumber.remove(&a);
                    due_albums.push(a);
                }
                if !due_sync && due_albums.is_empty() {
                    let next = t.next_sync.into_iter().chain(t.renumber.values().copied()).min();
                    let wait = next.map(|n| n.saturating_sub(now)).unwrap_or(3_600_000).clamp(50, 3_600_000);
                    self.wake.wait_for(&mut t, Duration::from_millis(wait));
                    continue;
                }
            }
            if due_sync {
                self.sync();
            }
            for album in due_albums {
                let busy = self.d.queue.active_keys().keys().any(|k| k.starts_with(VIDEO_KEY));
                if busy {
                    self.schedule_renumber(&album);
                } else if let Err(e) = self.renumber(&album) {
                    tracing::warn!("youtube: renumbering {album} failed: {}", e.message);
                }
            }
        }
    }

    // ---- status / sync ----

    fn entry_states(&self) -> Vec<YoutubeEntry> {
        let have = self.d.library.lookup().youtube_video_ids().unwrap_or_default();
        let active = self.d.queue.active_keys();
        let st = self.state.lock();
        st.entries
            .iter()
            .map(|e| {
                let state = if have.contains(&e.id) {
                    YoutubeEntryState::InLibrary
                } else if e.unavailable {
                    YoutubeEntryState::Unavailable
                } else if e.channel_id.as_deref() != Some(SIIVAGUNNER_CHANNEL_ID) {
                    YoutubeEntryState::NotSiivagunner
                } else {
                    match active.get(&format!("{VIDEO_KEY}{}", e.id)) {
                        Some(valence_import::source::ActiveState::Queued) => YoutubeEntryState::Queued,
                        Some(valence_import::source::ActiveState::Running) => YoutubeEntryState::Running,
                        None if Self::still_arriving(&st, &e.id) => YoutubeEntryState::Arriving,
                        None => YoutubeEntryState::Missing,
                    }
                };
                YoutubeEntry { id: e.id.clone(), title: e.title.clone(), duration_sec: e.duration_sec, channel: e.channel.clone(), state }
            })
            .collect()
    }

    fn still_arriving(st: &StateFile, id: &str) -> bool {
        st.awaiting.get(id).is_some_and(|since| now_ms().saturating_sub(*since) < ARRIVAL_GRACE_MS)
    }

    /// Videos another device filed that are on their way here, and not worth downloading yet.
    fn arriving(&self, have: &BTreeSet<String>) -> HashSet<String> {
        let now = now_ms();
        let mut st = self.state.lock();
        let mut awaiting = BTreeMap::new();
        for key in keys_filed_elsewhere(&self.d.env.library_root, &self.d.env.device_id, VIDEO_KEY) {
            let id = key[VIDEO_KEY.len()..].to_string();
            if !have.contains(&id) {
                let since = st.awaiting.get(&id).copied().unwrap_or(now);
                awaiting.insert(id, since);
            }
        }
        st.awaiting = awaiting;
        st.awaiting.keys().filter(|id| Self::still_arriving(&st, id)).cloned().collect()
    }

    /// Why a queued video needs no download any more, or None. Jobs can wait a long time.
    pub fn skip_reason(&self, video_id: &str) -> Option<String> {
        let have = self.d.library.lookup().youtube_video_ids().unwrap_or_default();
        if have.contains(video_id) {
            return Some("Already in library".into());
        }
        self.arriving(&have).contains(video_id).then(|| "Filed by another device; waiting for Syncthing to bring it here".into())
    }

    /// `hqrip:youtubeStatus`
    pub fn status(&self) -> YoutubeStatus {
        let st = self.state.lock().clone();
        YoutubeStatus {
            playlist_url: self.url(),
            auto_sync: self.auto_sync(),
            syncing: self.syncing.load(Ordering::SeqCst),
            last_sync: st.last_sync,
            playlist_title: st.playlist_title,
            entries: self.entry_states(),
            summary: st.summary,
            error: st.error,
            yt_dlp_version: self.d.ytdlp.current_version(),
        }
    }

    fn broadcast(&self) {
        (self.d.events)(SourceEvent::YoutubeStatus(Box::new(self.status())));
    }

    /// `hqrip:youtubeSync`: reads the playlist and queues every SiIvaGunner upload that isn't in
    /// the library or queued yet. A second call while one runs waits for it.
    pub fn sync(&self) -> YoutubeStatus {
        let Some(_g) = self.sync_lock.try_lock() else {
            drop(self.sync_lock.lock());
            return self.status();
        };
        self.syncing.store(true, Ordering::SeqCst);
        self.do_sync();
        self.syncing.store(false, Ordering::SeqCst);
        self.broadcast();
        self.status()
    }

    fn do_sync(&self) {
        let Some(url) = self.url() else {
            self.state.lock().error = Some("Set your SiIvaGunner playlist link first".into());
            return;
        };
        self.broadcast();
        let r = (|| -> Result<(), SourceError> {
            let r = self.d.ytdlp.run(
                &["--flat-playlist".into(), "-J".into(), url],
                RunOptions { timeout: Some(Duration::from_secs(600)), ..Default::default() },
            )?;
            if r.code != 0 {
                return Err(yt_dlp_error(&r.stderr, "Couldn’t read the playlist"));
            }
            let list =
                parse_flat_playlist(&r.stdout).map_err(|e| err(SourceErrorKind::Parse, format!("Couldn’t read the playlist: {e}")))?;
            let have = self.d.library.lookup().youtube_video_ids().unwrap_or_default();
            let active = self.d.queue.active_keys();
            let arriving = self.arriving(&have);
            let (mut queued, mut skipped, mut unavailable) = (0, 0, 0);
            let key = |id: &str| format!("{VIDEO_KEY}{id}");
            for e in &list.entries {
                if e.unavailable {
                    unavailable += 1;
                } else if e.channel_id.as_deref() != Some(SIIVAGUNNER_CHANNEL_ID) {
                    skipped += 1;
                } else if !have.contains(&e.id) && !active.contains_key(&key(&e.id)) && !arriving.contains(&e.id) {
                    self.d.queue.enqueue(EnqueueRequest {
                        source: SourceKind::Youtube,
                        title: format!("YouTube · {}", e.title),
                        release_keys: vec![key(&e.id)],
                        payload: serde_json::json!({ "videoId": e.id, "title": e.title }),
                    });
                    queued += 1;
                }
            }
            let in_lib = list.entries.iter().filter(|e| have.contains(&e.id)).count();
            let waiting = list.entries.iter().filter(|e| !have.contains(&e.id) && active.contains_key(&key(&e.id))).count();
            let coming = list
                .entries
                .iter()
                .filter(|e| !have.contains(&e.id) && !active.contains_key(&key(&e.id)) && arriving.contains(&e.id))
                .count();
            let mut parts =
                vec![if queued > 0 { format!("Queued {queued} rip{}", if queued == 1 { "" } else { "s" }) } else { "Nothing new".into() }];
            if waiting > 0 {
                parts.push(format!("{waiting} still downloading"));
            }
            if coming > 0 {
                parts.push(format!("{coming} on the way from another device"));
            }
            if in_lib > 0 {
                parts.push(format!("{in_lib} already in library"));
            }
            if skipped > 0 {
                parts.push(format!("{skipped} skipped (other channels)"));
            }
            if unavailable > 0 {
                parts.push(format!("{unavailable} unavailable"));
            }
            let mut st = self.state.lock();
            st.last_sync = Some(now_ms());
            st.playlist_title = list.title;
            st.entries = list.entries;
            st.summary = Some(parts.join(" · "));
            st.error = None;
            Ok(())
        })();
        if let Err(e) = r {
            tracing::warn!("youtube: playlist sync failed: {}", e.message);
            self.state.lock().error = Some(e.message);
        }
        self.save_state();
    }

    // ---- duplicate rips ----

    /// `hqrip:youtubeDuplicates`: extra copies of videos in the library, with the one that would
    /// stay. Reads only. Index rows count only if their file is on disk under exactly that
    /// spelling, so a stale row is never "the copy that stays".
    pub fn duplicates(&self) -> Result<Vec<RipDuplicateGroup>, SourceError> {
        let root = self.d.env.library_root.clone();
        let on_disk = ExactPaths::new(&root);
        let rows: Vec<RipCopy> = {
            let conn = self.d.library.db().read();
            let mut stmt = conn
                .prepare("SELECT youtube_video_id, rel_path, title, duration_ms FROM tracks WHERE youtube_video_id IS NOT NULL AND youtube_video_id <> ''")
                .map_err(db_err)?;
            let rows = stmt
                .query_map([], |r| {
                    Ok(RipCopy {
                        video_id: r.get(0)?,
                        rel_path: r.get(1)?,
                        title: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                        duration_ms: r.get::<_, Option<i64>>(3)?.unwrap_or(0).max(0) as u64,
                    })
                })
                .map_err(db_err)?;
            rows.flatten().collect()
        };
        let mut copies: Vec<RipCopy> = rows.into_iter().filter(|r| on_disk.exists(&r.rel_path)).collect();
        // Syncthing conflict copies aren't tracks, so they aren't in the index: the last resort of a race.
        let walk = walk_library(&root, None).map_err(db_err)?;
        for c in walk.conflicts {
            if !is_audio_path(&c.rel) {
                continue;
            }
            if let Ok(p) = probe_file(&to_abs(&root, &c.rel), false)
                && let Some(v) = p.tags.youtube_video_id.clone()
            {
                copies.push(RipCopy {
                    video_id: v,
                    title: p.tags.title.clone().unwrap_or_else(|| c.rel.clone()),
                    rel_path: c.rel.clone(),
                    duration_ms: p.format.duration_ms,
                });
            }
        }
        Ok(plan_duplicates(&copies))
    }

    /// `hqrip:youtubeTrashDuplicates`: moves exactly these files to the Trash, after the user
    /// agreed to that list. The list is checked against a fresh plan, so a file that stopped being
    /// a duplicate since stays, and the copy a group keeps can't go.
    pub fn trash_duplicates(&self, rel_paths: &[String]) -> Result<TrashDuplicatesResult, SourceError> {
        let plan = self.duplicates()?;
        let keep_for: HashMap<&str, &str> = plan.iter().flat_map(|g| g.trash.iter().map(move |t| (t.as_str(), g.keep.as_str()))).collect();
        let mut res = TrashDuplicatesResult::default();
        let mut albums = BTreeSet::new();
        let mut seen = HashSet::new();
        for rel in rel_paths {
            if !seen.insert(rel.clone()) {
                continue;
            }
            let Some(keep) = keep_for.get(rel.as_str()) else {
                res.errors.push(TrashError { rel_path: rel.clone(), error: "Not a duplicate any more, so it stays".into() });
                continue;
            };
            let album: Option<String> = {
                let conn = self.d.library.db().read();
                conn.query_row("SELECT album FROM tracks WHERE hq_rip = 'YouTube' AND rel_path = ?", [rel], |r| r.get(0)).ok()
            };
            match self.d.library.trash_copy(rel, keep) {
                Ok(()) => {
                    albums.extend(album);
                    res.trashed.push(rel.clone());
                }
                Err(e) => res.errors.push(TrashError { rel_path: rel.clone(), error: e.to_string() }),
            }
        }
        for a in albums {
            let _ = self.renumber(&a);
        }
        self.broadcast();
        Ok(res)
    }

    // ---- season albums ----

    /// A season's rips in upload order (the same order on every device).
    fn album_tracks(&self, album: &str) -> Vec<SeasonRow> {
        let conn = self.d.library.db().read();
        let Ok(mut stmt) = conn.prepare(
            "SELECT id, rel_path, youtube_uploaded, track_no, track_total FROM tracks WHERE hq_rip = 'YouTube' AND album = ? ORDER BY coalesce(youtube_uploaded, date), youtube_video_id, rel_path",
        ) else {
            return Vec::new();
        };
        stmt.query_map([album], |r| {
            Ok(SeasonRow {
                id: r.get(0)?,
                rel_path: r.get(1)?,
                youtube_uploaded: r.get(2)?,
                track_no: r.get::<_, Option<i64>>(3)?.map(|n| n as u32),
                track_total: r.get::<_, Option<i64>>(4)?.map(|n| n as u32),
            })
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }

    /// Season albums with any track whose number doesn't match its place by upload time.
    pub fn misnumbered_seasons(&self) -> Vec<String> {
        let albums: Vec<String> = {
            let conn = self.d.library.db().read();
            let Ok(mut stmt) = conn.prepare("SELECT DISTINCT album FROM tracks WHERE hq_rip = 'YouTube' AND album IS NOT NULL") else {
                return Vec::new();
            };
            stmt.query_map([], |r| r.get(0)).map(|rows| rows.flatten().collect()).unwrap_or_default()
        };
        albums.into_iter().filter(|a| !misnumbered(&self.album_tracks(a)).is_empty()).collect()
    }

    /// Provisional position `(track, total)` for a new upload in its season album.
    pub fn position_for(&self, album: &str, uploaded: &str) -> (u32, u32) {
        let rows = self.album_tracks(album);
        let before = rows.iter().filter(|r| r.youtube_uploaded.as_deref().unwrap_or("") < uploaded).count() as u32;
        (before + 1, rows.len() as u32 + 1)
    }

    /// Renumbers a season by upload time, a little after the last import into it (a batch
    /// renumbers once).
    pub fn schedule_renumber(&self, album: &str) {
        let mut t = self.timers.lock();
        if t.stop {
            return;
        }
        t.renumber.insert(album.to_string(), now_ms() + RENUMBER_DELAY_MS);
        self.wake.notify_all();
    }

    /// Writes track N of M (by upload time) into every track of a season album whose number is
    /// off. One season at a time; returns how many tracks were rewritten.
    pub fn renumber(&self, album: &str) -> Result<u32, SourceError> {
        let _g = self.renumber_lock.lock();
        let edits: Vec<(i64, TagPatch)> = misnumbered(&self.album_tracks(album))
            .into_iter()
            .map(|(id, track, total)| {
                let mut p = TagPatch::new();
                p.insert("tracknumber".into(), track.into());
                p.insert("totaltracks".into(), total.into());
                (id, p)
            })
            .collect();
        if edits.is_empty() {
            return Ok(0);
        }
        let res = self.d.library.edit_tags_each(&edits, ArtworkChange::Keep).map_err(db_err)?;
        if let Some(first) = res.errors.first() {
            tracing::warn!("youtube: could not renumber {} rip(s) in {album}: {:?}", res.errors.len(), first);
        }
        Ok(res.updated)
    }

    fn placeholder(&self, season: &SeasonDef) -> Result<Vec<u8>, String> {
        let key = format!("{}|{}", season.key, season.name);
        if let Some(b) = self.placeholders.lock().get(&key) {
            return Ok(b.clone());
        }
        let index = self.seasons.list().iter().position(|s| s.key == season.key).unwrap_or(0);
        let buf = svg_to_jpeg(&placeholder_svg(season, index))?;
        self.placeholders.lock().insert(key, buf.clone());
        Ok(buf)
    }

    /// Cover file for a season: the user's, or a placeholder written into `dir`.
    pub fn cover_for(&self, season: &SeasonDef, dir: &Path) -> Result<PathBuf, String> {
        let custom = self.seasons.cover_file(&season.key);
        if custom.exists() {
            return Ok(custom);
        }
        let file = dir.join(format!("season-{}.jpg", season.key));
        std::fs::write(&file, self.placeholder(season)?).map_err(|e| e.to_string())?;
        Ok(file)
    }

    fn read_cover(&self, s: &SeasonDef) -> Result<Artwork, String> {
        let custom = self.seasons.cover_file(&s.key);
        let data = if custom.exists() { std::fs::read(&custom).map_err(|e| e.to_string())? } else { self.placeholder(s)? };
        Ok(Artwork { data, mime: "image/jpeg".into() })
    }

    /// `hqrip:seasons`
    pub fn season_info(&self) -> Result<Vec<SeasonInfo>, SourceError> {
        let counts: HashMap<String, u32> = {
            let conn = self.d.library.db().read();
            let mut stmt = conn.prepare("SELECT album, count(*) n FROM tracks WHERE hq_rip = 'YouTube' GROUP BY album").map_err(db_err)?;
            stmt.query_map([], |r| Ok((r.get::<_, Option<String>>(0)?.unwrap_or_default(), r.get::<_, i64>(1)? as u32)))
                .map_err(db_err)?
                .flatten()
                .collect()
        };
        let mut out = Vec::new();
        for s in self.seasons.list() {
            let custom = self.seasons.has_cover(&s.key);
            let data = if custom {
                std::fs::read(self.seasons.cover_file(&s.key)).map_err(db_err)?
            } else {
                self.placeholder(&s).map_err(db_err)?
            };
            let album = season_album(&s.name);
            out.push(SeasonInfo {
                tracks: counts.get(&album).copied().unwrap_or(0),
                album,
                cover: format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(&data)),
                custom_cover: custom,
                season: s,
            });
        }
        Ok(out)
    }

    /// `hqrip:setSeasons`: saves an edited season table and moves YouTube rips whose season (or
    /// season name) changed.
    pub fn set_seasons(&self, input: &[SeasonDef]) -> Result<Vec<SeasonInfo>, SourceError> {
        let clean = validate_seasons(input).map_err(|m| err(SourceErrorKind::Parse, m))?;
        let seasons = self.seasons.save(&clean).map_err(|m| err(SourceErrorKind::Parse, m))?;
        let rows: Vec<(i64, Option<String>, String)> = {
            let conn = self.d.library.db().read();
            let mut stmt = conn
                .prepare("SELECT id, album, coalesce(youtube_uploaded, date) AS up FROM tracks WHERE hq_rip = 'YouTube' AND coalesce(youtube_uploaded, date) IS NOT NULL")
                .map_err(db_err)?;
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(db_err)?.flatten().collect()
        };
        let mut touched = BTreeSet::new();
        for (id, old_album, up) in rows {
            let s = season_for(&up, &seasons);
            let album = season_album(&s.name);
            if old_album.as_deref() == Some(album.as_str()) {
                continue;
            }
            let cover = self.read_cover(&s).map_err(db_err)?;
            let mut patch = TagPatch::new();
            patch.insert("album".into(), album.clone().into());
            patch.insert("hqr_release".into(), format!("youtube:{}", s.key).into());
            if let Err(e) = self.d.library.edit_tags_each(&[(id, patch)], ArtworkChange::Set(Some(cover))) {
                tracing::warn!("youtube: could not re-file rip {id}: {e}");
            }
            touched.insert(album);
            touched.extend(old_album);
        }
        for a in touched {
            let _ = self.renumber(&a);
        }
        self.broadcast();
        self.season_info()
    }

    /// `hqrip:setSeasonCover`: sets (or with None, clears) a season's cover and embeds it into
    /// every track of that season.
    pub fn set_season_cover(&self, key: &str, data: Option<&[u8]>) -> Result<Vec<SeasonInfo>, SourceError> {
        let s = self.seasons.list().into_iter().find(|x| x.key == key).ok_or_else(|| err(SourceErrorKind::Parse, "Unknown season"))?;
        let file = self.seasons.cover_file(key);
        match data {
            Some(bytes) => {
                // Normalized to a square-cropped JPEG so every player shows it the same way.
                let jpeg = normalize_cover(bytes).map_err(|m| err(SourceErrorKind::Parse, m))?;
                if let Some(dir) = file.parent() {
                    std::fs::create_dir_all(dir).map_err(db_err)?;
                }
                std::fs::write(&file, jpeg).map_err(db_err)?;
            }
            None => {
                let _ = std::fs::remove_file(&file);
            }
        }
        let ids: Vec<(i64, TagPatch)> = self.album_tracks(&season_album(&s.name)).into_iter().map(|r| (r.id, TagPatch::new())).collect();
        if !ids.is_empty() {
            let cover = self.read_cover(&s).map_err(db_err)?;
            self.d.library.edit_tags_each(&ids, ArtworkChange::Set(Some(cover))).map_err(db_err)?;
        }
        self.season_info()
    }
}

/// yt-dlp's "last update check" in the index database (`kv` table), like the Electron build.
pub struct KvLastUpdate(pub Arc<Library>);

impl super::ytdlp::LastUpdate for KvLastUpdate {
    fn get(&self) -> u64 {
        valence_core::db::kv_get::<f64>(&self.0.db().read(), "ytdlp.updatedAt").unwrap_or(0.0) as u64
    }
    fn set(&self, ms: u64) {
        let _ = valence_core::db::kv_set(&self.0.db().write(), "ytdlp.updatedAt", &ms);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: i64, no: Option<u32>, total: Option<u32>) -> SeasonRow {
        SeasonRow { id, rel_path: format!("r{id}"), youtube_uploaded: None, track_no: no, track_total: total }
    }

    #[test]
    fn finds_misnumbered_rows() {
        assert_eq!(misnumbered(&[row(1, Some(1), Some(2)), row(2, Some(2), Some(2))]), vec![]);
        assert_eq!(misnumbered(&[row(1, Some(2), Some(2)), row(2, Some(1), Some(2))]), vec![(1, 1, 2), (2, 2, 2)]);
        assert_eq!(misnumbered(&[row(1, Some(1), Some(1)), row(2, None, None)]), vec![(1, 1, 2), (2, 2, 2)]);
    }
}
