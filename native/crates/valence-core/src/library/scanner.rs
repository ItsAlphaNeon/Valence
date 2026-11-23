//! Walks the library root, diffs against the index by size + mtime and (re)probes changed files
//! (port of `src/main/library/scanner.ts`). Probing runs on a small thread pool; rows are written
//! in batched transactions together with their albums.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use parking_lot::Mutex;
use rusqlite::OptionalExtension;

use super::indexer::{FileStat, Indexer, UpsertKind};
use super::organizer::to_abs;
use crate::db::{Db, in_tx};
use crate::error::Result;
use crate::model::{PathMove, ScanError, ScanSummary};
use crate::shared::sanitize::{is_ignored_name, is_reserved_top_level, is_sync_conflict};
use crate::sync::device_log::mtime_ms;
use crate::tags::{ProbeResult, is_audio_path, probe_file};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalkEntry {
    pub rel: String,
    pub size: i64,
    pub mtime_ms: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WalkResult {
    pub files: Vec<WalkEntry>,
    pub conflicts: Vec<WalkEntry>,
    pub playlists: Vec<WalkEntry>,
}

fn list_dir(abs: &Path) -> Option<HashSet<String>> {
    let rd = std::fs::read_dir(abs).ok()?;
    Some(rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
}

/// Whether each path is on disk under exactly that spelling. `Path::exists` also says yes for
/// another spelling of the same file on macOS and Windows (case, and on macOS Unicode
/// normalization: Syncthing there renames "é" to "e" + combining accent), which kept the old row
/// of a renamed file alive next to its new one. Directory listings are cached for the life of
/// the checker.
pub struct ExactPaths<'a> {
    root: &'a Path,
    listings: Mutex<HashMap<String, Option<HashSet<String>>>>,
}

impl<'a> ExactPaths<'a> {
    pub fn new(root: &'a Path) -> Self {
        Self { root, listings: Mutex::new(HashMap::new()) }
    }

    pub fn exists(&self, rel: &str) -> bool {
        let parts: Vec<&str> = rel.split('/').collect();
        let mut listings = self.listings.lock();
        for (i, part) in parts.iter().enumerate() {
            let dir = parts[..i].join("/");
            let set = listings.entry(dir.clone()).or_insert_with(|| list_dir(&to_abs(self.root, &dir)));
            if !set.as_ref().is_some_and(|s| s.contains(*part)) {
                return false;
            }
        }
        true
    }
}

/// A file name the library indexes as a track (not a Syncthing conflict copy, temp or hidden file).
pub fn is_track_name(name: &str) -> bool {
    !is_sync_conflict(name) && !is_ignored_name(name) && !name.starts_with('.') && is_audio_path(name)
}

pub fn should_skip_dir(name: &str, depth: usize) -> bool {
    if name.starts_with('.') || is_ignored_name(name) {
        return true;
    }
    depth == 0 && is_reserved_top_level(name)
}

fn entry_of(rel: String, meta: &std::fs::Metadata) -> WalkEntry {
    WalkEntry { rel, size: meta.len() as i64, mtime_ms: mtime_ms(meta) }
}

/// `/\.sync-conflict-[^.]*/` removed once.
fn strip_conflict_marker(lower: &str) -> String {
    match lower.find(".sync-conflict-") {
        Some(i) => {
            let rest = &lower[i + 1..];
            let end = rest.find('.').map(|j| i + 1 + j).unwrap_or(lower.len());
            format!("{}{}", &lower[..i], &lower[end..])
        }
        None => lower.to_string(),
    }
}

fn is_m3u_name(name: &str) -> bool {
    let l = name.to_lowercase();
    l.ends_with(".m3u8") || l.ends_with(".m3u")
}

pub fn walk_library(root: &Path, stop: Option<&AtomicBool>) -> Result<WalkResult> {
    let mut out = WalkResult::default();
    fn visit(abs: &Path, rel: &str, depth: usize, out: &mut WalkResult, stop: Option<&AtomicBool>) -> Result<()> {
        if stop.is_some_and(|s| s.load(Ordering::SeqCst)) {
            return Err(crate::Error::invalid("cancelled"));
        }
        let Ok(rd) = std::fs::read_dir(abs) else { return Ok(()) };
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().into_owned();
            let child_rel = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
            let child_abs = abs.join(&name);
            let Ok(ft) = ent.file_type() else { continue };
            if ft.is_dir() {
                if depth == 0 && name.to_lowercase() == "playlists" {
                    collect_playlists(&child_abs, &child_rel, &mut out.playlists);
                    continue;
                }
                if should_skip_dir(&name, depth) {
                    continue;
                }
                visit(&child_abs, &child_rel, depth + 1, out, stop)?;
            } else if ft.is_file() {
                let lower = name.to_lowercase();
                if is_sync_conflict(&lower) && is_audio_path(&strip_conflict_marker(&lower)) {
                    if let Ok(m) = std::fs::metadata(&child_abs) {
                        out.conflicts.push(entry_of(child_rel, &m));
                    }
                    continue;
                }
                if !is_track_name(&name) {
                    continue;
                }
                if let Ok(m) = std::fs::metadata(&child_abs) {
                    out.files.push(entry_of(child_rel, &m));
                }
            }
        }
        Ok(())
    }
    visit(root, "", 0, &mut out, stop)?;
    Ok(out)
}

fn collect_playlists(abs: &Path, rel: &str, out: &mut Vec<WalkEntry>) {
    let Ok(rd) = std::fs::read_dir(abs) else { return };
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().into_owned();
        if !ent.file_type().is_ok_and(|t| t.is_file()) || is_ignored_name(&name) || !is_m3u_name(&name) {
            continue;
        }
        if let Ok(m) = std::fs::metadata(abs.join(&name)) {
            out.push(entry_of(format!("{rel}/{name}"), &m));
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ScanResult {
    pub added: u32,
    pub updated: u32,
    pub removed: u32,
    pub unchanged: u32,
    pub errors: Vec<ScanError>,
    pub conflicts: Vec<WalkEntry>,
    pub playlists: Vec<WalkEntry>,
    pub touched_albums: Vec<i64>,
    pub moved: Vec<PathMove>,
    pub duration_ms: u64,
}

impl ScanResult {
    pub fn summary(&self) -> ScanSummary {
        ScanSummary {
            added: self.added,
            updated: self.updated,
            removed: self.removed,
            unchanged: self.unchanged,
            errors: self.errors.clone(),
            conflicts: self.conflicts.len() as u32,
            playlists: self.playlists.len() as u32,
            touched_albums: self.touched_albums.clone(),
            moved: self.moved.clone(),
            duration_ms: self.duration_ms,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ScanOptions {
    /// Re-probe every file even when size + mtime are unchanged.
    pub force: bool,
    /// Restrict to these relative paths (watcher-driven incremental scans).
    pub only: Option<Vec<String>>,
    pub concurrency: usize,
    /// Set to abandon the walk/probe (app quitting).
    pub stop: Option<Arc<AtomicBool>>,
}

/// One full or partial scan. `progress(done, total)` is called after each probe.
pub fn scan_library(
    root: &Path,
    db: &Db,
    indexer: &Mutex<Indexer>,
    opts: &ScanOptions,
    progress: &(dyn Fn(u32, u32) + Sync),
) -> Result<ScanResult> {
    let t0 = std::time::Instant::now();
    let on_disk = ExactPaths::new(root);
    let stop = opts.stop.as_deref();
    let walk = match &opts.only {
        Some(only) => {
            let mut files = Vec::new();
            for rel in only {
                let Ok(m) = std::fs::metadata(to_abs(root, rel)) else { continue };
                // The watcher reports Syncthing conflict copies too; like the full walk, they
                // aren't tracks.
                let base = rel.rsplit('/').next().unwrap_or(rel);
                if m.is_file() && is_track_name(base) && on_disk.exists(rel) {
                    files.push(entry_of(rel.clone(), &m));
                }
            }
            WalkResult { files, ..Default::default() }
        }
        None => walk_library(root, stop)?,
    };

    let mut known: HashMap<String, (i64, i64)> = HashMap::new();
    {
        let conn = db.read();
        match &opts.only {
            Some(only) => {
                let mut stmt = conn.prepare_cached("SELECT rel_path, size, mtime_ms FROM tracks WHERE rel_path = ?")?;
                for rel in only {
                    if let Some((r, s, m)) = stmt.query_row([rel], |r| Ok((r.get::<_, String>(0)?, r.get(1)?, r.get(2)?))).optional()? {
                        known.insert(r, (s, m));
                    }
                }
            }
            None => {
                let mut stmt = conn.prepare("SELECT rel_path, size, mtime_ms FROM tracks")?;
                for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get(1)?, r.get(2)?)))? {
                    let (r, s, m) = row?;
                    known.insert(r, (s, m));
                }
            }
        }
    }

    let mut seen: HashSet<String> = HashSet::new();
    let mut todo: Vec<WalkEntry> = Vec::new();
    let mut result = ScanResult { conflicts: walk.conflicts, playlists: walk.playlists, ..Default::default() };
    for f in walk.files {
        seen.insert(f.rel.clone());
        match known.get(&f.rel) {
            Some(&(size, mtime)) if !opts.force && size == f.size && mtime == f.mtime_ms => result.unchanged += 1,
            _ => todo.push(f),
        }
    }

    let path_exists = |rel: &str| seen.contains(rel) || on_disk.exists(rel);
    let mut touched: HashSet<i64> = HashSet::new();
    let flush = |batch: Vec<(WalkEntry, ProbeResult)>, result: &mut ScanResult, touched: &mut HashSet<i64>| -> Result<()> {
        if batch.is_empty() {
            return Ok(());
        }
        let conn = db.write();
        let mut ix = indexer.lock();
        in_tx(&conn, || {
            for (f, probe) in &batch {
                let st = FileStat { size: f.size, mtime_ms: f.mtime_ms };
                let r = ix.upsert(&conn, &f.rel, &st, probe, None, Some(&path_exists))?;
                match r.kind {
                    UpsertKind::Insert => result.added += 1,
                    UpsertKind::Update | UpsertKind::Move => result.updated += 1,
                }
                if let (UpsertKind::Move, Some(from)) = (r.kind, r.from) {
                    result.moved.push(PathMove { from, to: f.rel.clone() });
                }
            }
            // Albums are brought up to date in the same transaction as their tracks. Waiting for
            // the end of the scan lost them when the app closed mid-scan: the tracks were saved,
            // the next scan saw them unchanged, and their albums kept no cover, year or rip mark.
            touched.extend(ix.flush_albums(&conn)?);
            Ok(())
        })
    };

    // Probe in parallel, write in batches of 100.
    let total = todo.len() as u32;
    let (tx, rx) = crossbeam_channel::bounded::<(WalkEntry, std::result::Result<ProbeResult, String>)>(64);
    let next = AtomicUsize::new(0);
    let workers = opts.concurrency.clamp(1, 16).min(todo.len().max(1));
    let mut flush_error: Option<crate::Error> = None;
    std::thread::scope(|s| {
        for _ in 0..workers {
            let tx = tx.clone();
            let todo = &todo;
            let next = &next;
            s.spawn(move || {
                loop {
                    if stop.is_some_and(|s| s.load(Ordering::SeqCst)) {
                        return;
                    }
                    let i = next.fetch_add(1, Ordering::SeqCst);
                    let Some(f) = todo.get(i) else { return };
                    let r = probe_file(&to_abs(root, &f.rel), true).map_err(|e| e.to_string());
                    if tx.send((f.clone(), r)).is_err() {
                        return;
                    }
                }
            });
        }
        drop(tx);
        let mut pending: Vec<(WalkEntry, ProbeResult)> = Vec::new();
        let mut done = 0u32;
        for (f, r) in rx.iter() {
            match r {
                Ok(p) => pending.push((f, p)),
                Err(error) => result.errors.push(ScanError { rel: f.rel, error }),
            }
            done += 1;
            progress(done, total);
            if pending.len() >= 100
                && flush_error.is_none()
                && let Err(e) = flush(std::mem::take(&mut pending), &mut result, &mut touched)
            {
                flush_error = Some(e);
            }
        }
        if flush_error.is_none()
            && let Err(e) = flush(std::mem::take(&mut pending), &mut result, &mut touched)
        {
            flush_error = Some(e);
        }
    });
    if let Some(e) = flush_error {
        return Err(e);
    }

    // Removals: rows whose file vanished (only within the scanned scope).
    let gone: Vec<&String> = known.keys().filter(|rel| !seen.contains(*rel)).collect();
    {
        let conn = db.write();
        let mut ix = indexer.lock();
        if !gone.is_empty() {
            in_tx(&conn, || {
                for rel in &gone {
                    // A conflict copy indexed by an earlier version goes too, though the file
                    // stays for Syncthing.
                    let base = rel.rsplit('/').next().unwrap_or(rel);
                    if on_disk.exists(rel) && is_track_name(base) {
                        continue;
                    }
                    if ix.remove_by_path(&conn, rel)? {
                        result.removed += 1;
                    }
                }
                Ok(())
            })?;
        }
        touched.extend(ix.flush_albums(&conn)?);
    }
    let mut touched: Vec<i64> = touched.into_iter().collect();
    touched.sort_unstable();
    result.touched_albums = touched;
    result.duration_ms = t0.elapsed().as_millis() as u64;
    Ok(result)
}
