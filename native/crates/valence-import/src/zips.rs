//! Zip archives of music (port of `import/zip.ts`). A zip unpacks into a temp folder under staging
//! and is then imported like any folder. The temp copy is deleted once no job needs it any more:
//! every job from that zip is done, cancelled or removed (failed jobs keep it, so Retry works; a
//! job that finds its files gone unpacks the zip again). The zip itself is only read, except in
//! the Inbox, where it moves to Inbox/Imported once everything from it has been imported.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use parking_lot::{Condvar, Mutex};
use sha1::{Digest, Sha1};
use valence_core::db::Db;
use valence_core::shared::sanitize::{is_ignored_name, sanitize_component};
use valence_core::tags::is_audio_path;

use crate::source::CancelToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZipErrorKind {
    Unsafe,
    Unreadable,
    Encrypted,
    Unsupported,
    TooLarge,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{message}")]
pub struct ZipError {
    pub message: String,
    pub kind: ZipErrorKind,
}

fn zerr(kind: ZipErrorKind, message: impl Into<String>) -> ZipError {
    ZipError { message: message.into(), kind }
}

pub fn is_zip_path(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip"))
}

/// Splits an entry name into safe parts; `None` for folders and junk; errors on zip-slip.
pub fn entry_parts(file_name: &str, label: &str) -> Result<Option<Vec<String>>, ZipError> {
    let norm = file_name.replace('\\', "/");
    if norm.ends_with('/') {
        return Ok(None);
    }
    let b = norm.as_bytes();
    if norm.starts_with('/') || (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':') {
        return Err(zerr(ZipErrorKind::Unsafe, format!("Unsafe path in {label}: {file_name}")));
    }
    let parts: Vec<String> = norm.split('/').filter(|p| !p.is_empty() && *p != ".").map(str::to_string).collect();
    if parts.iter().any(|p| p == "..") {
        return Err(zerr(ZipErrorKind::Unsafe, format!("Unsafe path in {label}: {file_name}")));
    }
    match parts.last() {
        None => Ok(None),
        Some(last) if is_ignored_name(last) || parts.iter().any(|p| p == "__MACOSX") => Ok(None),
        Some(_) => Ok(Some(parts)),
    }
}

/// Audio plus the sidecars a loose import uses (cover art, booklets, cue sheets, rip logs).
fn is_sidecar(name: &str) -> bool {
    let l = name.to_lowercase();
    [".jpg", ".jpeg", ".png", ".webp", ".pdf", ".cue", ".log"].iter().any(|e| l.ends_with(e))
}

fn safe_file_name(name: &str) -> String {
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => {
            let ext: String =
                name[i..].chars().filter(|c| *c == '.' || c.is_ascii_alphanumeric()).take(10).collect::<String>().to_lowercase();
            (&name[..i], ext)
        }
        _ => (name, String::new()),
    };
    format!("{}{ext}", sanitize_component(stem, 100))
}

/// Mapper for music zips: keeps audio and sidecars (Unicode names kept, made filesystem-safe).
pub fn music_entry_path(file_name: &str, label: &str) -> Result<Option<String>, ZipError> {
    let Some(parts) = entry_parts(file_name, label)? else { return Ok(None) };
    if parts.iter().any(|p| p.starts_with('.')) {
        return Ok(None);
    }
    let last = &parts[parts.len() - 1];
    if !is_audio_path(last) && !is_sidecar(last) {
        return Ok(None);
    }
    let mut out: Vec<String> = parts[..parts.len() - 1].iter().map(|p| sanitize_component(p, 255)).collect();
    out.push(safe_file_name(last));
    Ok(Some(out.join("/")))
}

fn unique_path(path: PathBuf, used: &mut HashSet<String>) -> PathBuf {
    let ext = path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    let s = path.to_string_lossy().into_owned();
    let stem = &s[..s.len() - ext.len()];
    let mut p = s.clone();
    let mut i = 2;
    while used.contains(&p.to_lowercase()) {
        p = format!("{stem} ({i}){ext}");
        i += 1;
    }
    used.insert(p.to_lowercase());
    PathBuf::from(p)
}

fn gb(n: u64) -> String {
    let g = n as f64 / 1024f64.powi(3);
    if n < 10 * 1024u64.pow(3) { format!("{g:.1} GB") } else { format!("{g:.0} GB") }
}

pub struct UnzipOptions<'a> {
    /// Entry name → relative output path, `None` to skip it; errors reject the whole zip.
    pub map_path: &'a dyn Fn(&str) -> Result<Option<String>, ZipError>,
    pub cancel: Option<&'a CancelToken>,
    /// Refuses (before writing anything) when the kept entries add up to more than this.
    pub max_bytes: Option<u64>,
    /// Names the archive in error messages, e.g. "Bandcamp zip" or the file name.
    pub label: String,
}

/// Extracts the entries `map_path` keeps into `dest_dir`; returns the written paths (zip order).
pub fn unzip(zip_path: &Path, dest_dir: &Path, opts: &UnzipOptions<'_>) -> Result<Vec<PathBuf>, ZipError> {
    let label = &opts.label;
    let unreadable = |e: &dyn std::fmt::Display| zerr(ZipErrorKind::Unreadable, format!("{label} can't be read: {e}"));
    let file = std::fs::File::open(zip_path).map_err(|e| unreadable(&e))?;
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(file)).map_err(|e| unreadable(&e))?;
    std::fs::create_dir_all(dest_dir).map_err(|e| unreadable(&e))?;
    let root = dest_dir.canonicalize().unwrap_or_else(|_| dest_dir.to_path_buf());
    let mut used = HashSet::new();
    let mut plan: Vec<(usize, PathBuf)> = Vec::new();
    let mut total: u64 = 0;
    for i in 0..zip.len() {
        let e = zip.by_index_raw(i).map_err(|e| unreadable(&e))?;
        let name = e.name().map_err(|e| unreadable(&e))?.into_owned();
        let Some(rel) = (opts.map_path)(&name)? else { continue };
        let target = unique_path(root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR)), &mut used);
        if !target.starts_with(&root) || target == root {
            return Err(zerr(ZipErrorKind::Unsafe, format!("Unsafe path in {label}: {name}")));
        }
        if e.encrypted() {
            return Err(zerr(
                ZipErrorKind::Encrypted,
                format!("{label} is password-protected. Extract it yourself, then import the folder."),
            ));
        }
        let m = e.compression();
        if m != zip::CompressionMethod::Stored && m != zip::CompressionMethod::Deflated {
            return Err(zerr(
                ZipErrorKind::Unsupported,
                format!("{label} uses a compression method Valence can't read ({m}). Extract it yourself, then import the folder."),
            ));
        }
        total += e.size();
        plan.push((i, target));
    }
    if let Some(max) = opts.max_bytes
        && total > max
    {
        return Err(zerr(
            ZipErrorKind::TooLarge,
            format!("Not enough free space to unpack {label}: it needs {}, {} is available.", gb(total), gb(max)),
        ));
    }
    let cancelled = || opts.cancel.is_some_and(CancelToken::is_cancelled);
    let mut out = Vec::new();
    for (i, target) in plan {
        if cancelled() {
            return Err(zerr(ZipErrorKind::Cancelled, "Cancelled"));
        }
        let fail = |e: &dyn std::fmt::Display| zerr(ZipErrorKind::Unreadable, format!("{label} couldn't be unpacked: {e}"));
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| fail(&e))?;
        }
        let mut entry = zip.by_index(i).map_err(|e| fail(&e))?;
        let mut f = std::fs::File::create(&target).map_err(|e| fail(&e))?;
        let mut buf = vec![0u8; 256 * 1024];
        loop {
            if cancelled() {
                return Err(zerr(ZipErrorKind::Cancelled, "Cancelled"));
            }
            let n = entry.read(&mut buf).map_err(|e| fail(&e))?;
            if n == 0 {
                break;
            }
            f.write_all(&buf[..n]).map_err(|e| fail(&e))?;
        }
        out.push(target);
    }
    Ok(out)
}

// ---------------------------------------------------------------- temp folders for imports

/// Where a zip unpacks to: `dir` is the temp folder; `content` (inside it, named after the zip)
/// holds the files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZipLocation {
    pub zip: PathBuf,
    pub dir: PathBuf,
    pub content: PathBuf,
}

const COMPLETE: &str = ".complete";
/// Kept free on the staging drive after unpacking.
const RESERVE_BYTES: u64 = 1024 * 1024 * 1024;
const LIVE: &str = "('queued', 'running', 'review', 'failed')";

pub struct ZipStaging {
    /// e.g. `<staging>/zips`
    pub root: PathBuf,
    db: Db,
    /// Folders being unpacked right now.
    busy: Mutex<HashMap<PathBuf, ()>>,
    busy_done: Condvar,
}

impl ZipStaging {
    pub fn new(root: PathBuf, db: Db) -> Arc<ZipStaging> {
        Arc::new(ZipStaging { root, db, busy: Mutex::new(HashMap::new()), busy_done: Condvar::new() })
    }

    /// Same zip file (path, size and mtime) → same folder, so a second drop or an Inbox sweep
    /// reuses an unpack that's already there. A changed zip gets a new folder.
    pub fn locate(&self, zip_path: &Path) -> std::io::Result<ZipLocation> {
        let zip = std::path::absolute(zip_path)?;
        let meta = std::fs::metadata(&zip)?;
        let mtime = valence_core::sync::device_log::mtime_ms(&meta);
        let mut h = Sha1::new();
        h.update(format!("{}|{}|{}", zip.to_string_lossy().to_lowercase(), meta.len(), mtime).as_bytes());
        let id = hex::encode(h.finalize())[..12].to_string();
        let dir = self.root.join(id);
        let base = zip.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let stem = if base.to_lowercase().ends_with(".zip") { &base[..base.len() - 4] } else { &base };
        let name = sanitize_component(stem, 60);
        let content = dir.join(if name == "_" { "Archive".to_string() } else { name });
        Ok(ZipLocation { zip, dir, content })
    }

    /// Unpacks the zip (or reuses a complete earlier unpack of the same file).
    pub fn unpack(&self, zip_path: &Path, cancel: Option<&CancelToken>) -> Result<ZipLocation, ZipError> {
        let loc =
            self.locate(zip_path).map_err(|e| zerr(ZipErrorKind::Unreadable, format!("{} can't be read: {e}", zip_path.display())))?;
        {
            let mut busy = self.busy.lock();
            while busy.contains_key(&loc.dir) {
                self.busy_done.wait(&mut busy);
            }
            busy.insert(loc.dir.clone(), ());
        }
        let r = self.do_unpack(&loc, cancel);
        self.busy.lock().remove(&loc.dir);
        self.busy_done.notify_all();
        r.map(|_| loc)
    }

    fn do_unpack(&self, loc: &ZipLocation, cancel: Option<&CancelToken>) -> Result<(), ZipError> {
        if loc.dir.join(COMPLETE).exists() {
            return Ok(());
        }
        let io = |e: std::io::Error| zerr(ZipErrorKind::Unreadable, e.to_string());
        let _ = std::fs::remove_dir_all(&loc.dir);
        std::fs::create_dir_all(&loc.dir).map_err(io)?;
        let label = loc.zip.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "zip".into());
        let map = |n: &str| music_entry_path(n, &label);
        let opts = UnzipOptions {
            map_path: &map,
            cancel,
            max_bytes: fs4::available_space(&loc.dir).ok().map(|a| a.saturating_sub(RESERVE_BYTES)),
            label: label.clone(),
        };
        let r = unzip(&loc.zip, &loc.content, &opts).and_then(|_| {
            let marker = serde_json::json!({ "zip": loc.zip.to_string_lossy(), "at": crate::report::now_ms() });
            std::fs::write(loc.dir.join(COMPLETE), marker.to_string()).map_err(io)
        });
        if r.is_err() {
            for _ in 0..3 {
                if std::fs::remove_dir_all(&loc.dir).is_ok() || !loc.dir.exists() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
        }
        r
    }

    /// True while a queued, running, in-review or failed job still needs this folder.
    pub fn in_use(&self, dir: &Path) -> bool {
        self.db
            .read()
            .query_row(
                &format!("SELECT 1 FROM jobs WHERE status IN {LIVE} AND json_extract(payload_json, '$.zip.dir') = ? LIMIT 1"),
                [dir.to_string_lossy()],
                |_| Ok(()),
            )
            .is_ok()
    }

    /// Deletes the temp folder unless a job still needs it (or it's being unpacked); true when it's gone.
    pub fn release(&self, dir: &Path) -> bool {
        if !self.is_ours(dir) || self.busy.lock().contains_key(dir) || self.in_use(dir) {
            return false;
        }
        for i in 0..5 {
            match std::fs::remove_dir_all(dir) {
                Ok(()) => return true,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return true,
                Err(e) if i == 4 => {
                    tracing::warn!("zip: could not delete {}: {e}", dir.display());
                    return false;
                }
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(200)),
            }
        }
        false
    }

    /// Startup: deletes temp folders no job refers to (left by a crash or an old version).
    pub fn sweep(&self) {
        let Ok(rd) = std::fs::read_dir(&self.root) else { return };
        for e in rd.flatten() {
            self.release(&e.path());
        }
    }

    fn is_ours(&self, dir: &Path) -> bool {
        dir.parent().is_some_and(|p| p == self.root)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let mut w = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        for (name, data) in entries {
            w.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            w.write_all(data).unwrap();
        }
        w.finish().unwrap();
    }

    #[test]
    fn entry_names_are_checked() {
        assert!(entry_parts("../evil.mp3", "z").is_err());
        assert!(entry_parts("C:/evil.mp3", "z").is_err());
        assert_eq!(entry_parts("a/", "z").unwrap(), None);
        assert_eq!(entry_parts("__MACOSX/a/b.mp3", "z").unwrap(), None);
        assert_eq!(music_entry_path("Album/01 Song.FLAC", "z").unwrap().as_deref(), Some("Album/01 Song.flac"));
        assert_eq!(music_entry_path("Album/notes.exe", "z").unwrap(), None);
    }

    #[test]
    fn unpacks_music_and_reuses_a_complete_unpack() {
        let dir = tempfile::tempdir().unwrap();
        let z = dir.path().join("My Album.zip");
        make_zip(&z, &[("01 A.mp3", b"a"), ("cover.jpg", b"c"), ("virus.exe", b"x")]);
        let db = Db::open(&dir.path().join("t.db")).unwrap();
        let st = ZipStaging::new(dir.path().join("zips"), db);
        let loc = st.unpack(&z, None).unwrap();
        assert!(loc.content.join("01 A.mp3").exists() && loc.content.join("cover.jpg").exists());
        assert!(!loc.content.join("virus.exe").exists());
        assert_eq!(st.unpack(&z, None).unwrap(), loc);
        assert!(st.release(&loc.dir));
        assert!(!loc.dir.exists());
    }
}
