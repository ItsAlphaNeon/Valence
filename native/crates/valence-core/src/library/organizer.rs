//! Computes library paths for tracks and places files without ever overwriting (port of
//! `src/main/library/organizer.ts`). Files are staged under an ASCII temp name
//! (`.<hex>.valence-tmp`) in the target folder and hard-linked into place (a link fails instead of
//! replacing), so Syncthing never sees partial files or silent clobbers. On filesystems without
//! hard links (exFAT, FAT32, some network shares) an exclusive copy takes the link's place.
//!
//! The import pipeline reuses [`choose_rel_path`] and [`place_file`].

use std::collections::HashSet;
use std::fs::OpenOptions;
use std::io;
use std::path::{Path, PathBuf};

use crate::error::{Error, IoContext, Result};
use crate::model::TrackTags;
use crate::platform::device::random_hex;
use crate::shared::path_template::render_rel_stem;
use crate::shared::sanitize::{fold_key, sanitize, sanitize_component};

use super::indexer::effective_album_artist;

pub const TMP_SUFFIX: &str = ".valence-tmp";

/// Absolute path of a library-relative ("/"-separated) path.
pub fn to_abs(root: &Path, rel: &str) -> PathBuf {
    let mut p = root.to_path_buf();
    for part in rel.split('/').filter(|s| !s.is_empty()) {
        p.push(part);
    }
    p
}

fn list_names(abs: &Path) -> Option<Vec<String>> {
    let rd = std::fs::read_dir(abs).ok()?;
    Some(rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
}

/// Reuses the on-disk casing of existing folders so case-insensitive and case-sensitive devices
/// agree.
pub fn resolve_dir_casing(root: &Path, rel_dir: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    for part in rel_dir.split('/').filter(|s| !s.is_empty()) {
        match list_names(&to_abs(root, &out.join("/"))) {
            None => out.push(part.to_string()),
            Some(names) => {
                let key = fold_key(part);
                out.push(names.into_iter().find(|n| fold_key(n) == key).unwrap_or_else(|| part.to_string()));
            }
        }
    }
    out.join("/")
}

/// The folder a track files into, spelled as it already is on disk.
pub fn rel_dir_for(root: &Path, tags: &TrackTags, template: &str) -> String {
    let stem = render_rel_stem(template, tags);
    let dir = stem.rfind('/').map(|i| &stem[..i]).unwrap_or("");
    resolve_dir_casing(root, dir)
}

/// Suffix candidates for a title collision, in order: disc, track artist, then a counter.
pub fn collision_suffixes(tags: &TrackTags) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(d) = tags.discnumber.filter(|d| *d != 0)
        && tags.totaldiscs.unwrap_or(0) > 1
    {
        out.push(format!(" (Disc {d})"));
    }
    let album_artist = effective_album_artist(tags);
    if let Some(a) = tags.artist.as_deref().filter(|a| !a.is_empty())
        && fold_key(a) != fold_key(&album_artist)
    {
        out.push(format!(" ({})", sanitize_component(a, 40)));
    }
    for n in 2..100 {
        out.push(format!(" ({n})"));
    }
    out
}

/// Picks a free relative path for a track, honouring collisions within the target folder.
/// `is_self` says the existing file at a path is this same track (re-placing over itself);
/// `taken` holds `fold_key`s of paths already handed out in this batch.
pub fn choose_rel_path(
    root: &Path,
    tags: &TrackTags,
    ext: &str,
    template: &str,
    is_self: &dyn Fn(&str) -> bool,
    taken: &HashSet<String>,
) -> String {
    let stem = render_rel_stem(template, tags);
    let (dir, base) = match stem.rfind('/') {
        Some(i) => (&stem[..i], &stem[i + 1..]),
        None => ("", stem.as_str()),
    };
    let rel_dir = resolve_dir_casing(root, dir);
    let existing: HashSet<String> = list_names(&to_abs(root, &rel_dir)).unwrap_or_default().iter().map(|n| fold_key(n)).collect();
    let join = |name: &str| if rel_dir.is_empty() { name.to_string() } else { format!("{rel_dir}/{name}") };
    let dot_ext = if ext.starts_with('.') { ext.to_string() } else { format!(".{ext}") };
    let mut suffixes = vec![String::new()];
    suffixes.extend(collision_suffixes(tags));
    for suffix in suffixes {
        let name = format!("{}{dot_ext}", sanitize(&format!("{base}{suffix}")));
        let rel = join(&name);
        if is_self(&rel) || (!existing.contains(&fold_key(&name)) && !taken.contains(&fold_key(&rel))) {
            return rel;
        }
    }
    format!("{rel_dir}/{base} ({}){dot_ext}", random_hex(3))
}

fn tmp_name() -> String {
    format!(".{}{TMP_SUFFIX}", random_hex(6))
}

/// Copies `src` to `dst`, failing if `dst` exists (`COPYFILE_EXCL`).
fn copy_exclusive(src: &Path, dst: &Path) -> io::Result<()> {
    let mut from = std::fs::File::open(src)?;
    let mut to = OpenOptions::new().write(true).create_new(true).open(dst)?;
    let r = io::copy(&mut from, &mut to).and_then(|_| to.sync_all());
    if r.is_err() {
        drop(to);
        let _ = std::fs::remove_file(dst);
    }
    r.map(|_| ())
}

fn copy_and_sync(src: &Path, dst: &Path) -> io::Result<()> {
    std::fs::copy(src, dst)?;
    OpenOptions::new().write(true).open(dst)?.sync_all()
}

type LinkFn<'a> = &'a dyn Fn(&Path, &Path) -> io::Result<()>;

fn default_link(from: &Path, to: &Path) -> io::Result<()> {
    std::fs::hard_link(from, to)
}

/// Whether a link error means "this filesystem can't hard-link" (exFAT, FAT32, network shares;
/// Windows reports exFAT's refusal as ERROR_INVALID_FUNCTION, Node as EISDIR).
fn no_hardlinks(e: &io::Error) -> bool {
    use io::ErrorKind::*;
    if matches!(e.kind(), Unsupported | CrossesDevices | IsADirectory) {
        return true;
    }
    match e.raw_os_error() {
        #[cfg(windows)]
        Some(1 | 50 | 17 | 4390) => true, // INVALID_FUNCTION, NOT_SUPPORTED, NOT_SAME_DEVICE, NOT_A_REPARSE_POINT
        #[cfg(unix)]
        Some(code) => [1, 18, 21, 38, 45, 78, 95].contains(&code), // EPERM EXDEV EISDIR ENOSYS ENOTSUP...
        _ => false,
    }
}

/// Atomically links `tmp` to `final_`; never replaces an existing file. Returns false if
/// `final_` exists. On success `tmp` is gone.
fn link_no_clobber(tmp: &Path, final_: &Path, link: LinkFn<'_>) -> Result<bool> {
    match link(tmp, final_) {
        Ok(()) => {
            std::fs::remove_file(tmp).at(tmp)?;
            Ok(true)
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) if no_hardlinks(&e) => {
            // Filesystem without hard links: exclusive copy instead.
            match copy_exclusive(tmp, final_) {
                Ok(()) => {}
                Err(e2) if e2.kind() == io::ErrorKind::AlreadyExists => return Ok(false),
                Err(e2) => return Err(Error::io_at(final_, e2)),
            }
            std::fs::remove_file(tmp).at(tmp)?;
            Ok(true)
        }
        Err(e) => Err(Error::io_at(final_, e)),
    }
}

fn move_back(from: &Path, to: &Path) -> io::Result<()> {
    match std::fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(_) => {
            copy_exclusive(from, to)?;
            std::fs::remove_file(from)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaceResult {
    pub rel_path: String,
    pub abs_path: PathBuf,
}

/// Copies (or moves) `src` into the library at `rel_path`, or at the next free name `rechoose`
/// returns if the path got taken concurrently. A `rechoose` that fails abandons the placement,
/// leaving no temp file behind (a moved source goes back where it came from).
pub fn place_file(
    src: &Path,
    root: &Path,
    rel_path: &str,
    rechoose: Option<&mut dyn FnMut() -> Result<String>>,
    move_src: bool,
) -> Result<PlaceResult> {
    place_file_with(src, root, rel_path, rechoose, move_src, &default_link)
}

pub(crate) fn place_file_with(
    src: &Path,
    root: &Path,
    rel_path: &str,
    mut rechoose: Option<&mut dyn FnMut() -> Result<String>>,
    move_src: bool,
    link: LinkFn<'_>,
) -> Result<PlaceResult> {
    let mut rel = rel_path.to_string();
    let original = src.to_path_buf();
    let mut src = src.to_path_buf();
    for _ in 0..5 {
        let final_ = to_abs(root, &rel);
        let dir = final_.parent().map(Path::to_path_buf).unwrap_or_else(|| root.to_path_buf());
        std::fs::create_dir_all(&dir).at(&dir)?;
        let tmp = dir.join(tmp_name());
        if move_src {
            if std::fs::rename(&src, &tmp).is_err() {
                // Another volume: copy, flush, then remove the source.
                copy_and_sync(&src, &tmp).at(&tmp)?;
                std::fs::remove_file(&src).at(&src)?;
            }
        } else {
            copy_and_sync(&src, &tmp).at(&tmp)?;
        }
        let placed = match link_no_clobber(&tmp, &final_, link) {
            Ok(p) => p,
            Err(e) => {
                if move_src {
                    let _ = move_back(&tmp, &original);
                } else {
                    let _ = std::fs::remove_file(&tmp);
                }
                return Err(e);
            }
        };
        if placed {
            return Ok(PlaceResult { rel_path: rel, abs_path: final_ });
        }
        if move_src {
            src = tmp.clone();
        } else {
            let _ = std::fs::remove_file(&tmp);
        }
        let Some(re) = rechoose.as_mut() else {
            if move_src {
                let _ = move_back(&tmp, &original);
            }
            return Err(Error::invalid(format!("Target exists: {rel}")));
        };
        match re() {
            Ok(next) => rel = next,
            Err(e) => {
                if move_src {
                    let _ = move_back(&tmp, &original);
                }
                return Err(e);
            }
        }
    }
    if move_src && src != original {
        let _ = move_back(&src, &original);
    }
    Err(Error::invalid(format!("Could not place file at {rel_path}")))
}

/// Moves a file inside the library without clobbering. Handles case-only renames.
pub fn move_within_library(root: &Path, from_rel: &str, to_rel: &str) -> Result<()> {
    if from_rel == to_rel {
        return Ok(());
    }
    let from = to_abs(root, from_rel);
    let to = to_abs(root, to_rel);
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir).at(dir)?;
    }
    if fold_key(from_rel) == fold_key(to_rel) {
        let tmp = to.parent().unwrap_or(root).join(tmp_name());
        std::fs::rename(&from, &tmp).at(&from)?;
        std::fs::rename(&tmp, &to).at(&to)?;
    } else if !link_no_clobber(&from, &to, &default_link)? {
        return Err(Error::invalid(format!("Target exists: {to_rel}")));
    }
    let from_dir = from_rel.rfind('/').map(|i| &from_rel[..i]).unwrap_or("");
    prune_empty_dirs(root, from_dir);
    Ok(())
}

/// Removes now-empty folders from `rel_dir` upwards (never the root). Ignores OS junk files.
pub fn prune_empty_dirs(root: &Path, rel_dir: &str) {
    let mut rel = if rel_dir == "." { String::new() } else { rel_dir.to_string() };
    while !rel.is_empty() {
        let abs = to_abs(root, &rel);
        let Some(names) = list_names(&abs) else { return };
        let is_junk = |n: &String| matches!(n.to_lowercase().as_str(), "desktop.ini" | "thumbs.db" | ".ds_store");
        if names.iter().any(|n| !is_junk(n)) {
            return;
        }
        for j in &names {
            let _ = std::fs::remove_file(abs.join(j));
        }
        if std::fs::remove_dir(&abs).is_err() {
            return;
        }
        rel = rel.rfind('/').map(|i| rel[..i].to_string()).unwrap_or_default();
    }
}

/// Moves a file to the OS trash (`shell.trashItem`).
pub fn trash(path: &Path) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    trash::delete(path).map_err(|e| Error::io_at(path, io::Error::other(e.to_string())))
}

/// Shows a file selected in Explorer / Finder, or opens its folder elsewhere (`shell.showItemInFolder`).
pub fn show_in_folder(path: &Path) -> Result<()> {
    let spawn = |cmd: &mut std::process::Command| cmd.spawn().map(|_| ()).map_err(|e| Error::io_at(path, e));
    if cfg!(windows) {
        let mut arg = std::ffi::OsString::from("/select,");
        arg.push(path.as_os_str());
        spawn(std::process::Command::new("explorer.exe").arg(arg))
    } else if cfg!(target_os = "macos") {
        spawn(std::process::Command::new("open").arg("-R").arg(path))
    } else {
        spawn(std::process::Command::new("xdg-open").arg(path.parent().unwrap_or(path)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_files(dir: &Path) -> Vec<String> {
        list_names(dir).unwrap_or_default().into_iter().filter(|f| f.ends_with(TMP_SUFFIX)).collect()
    }

    fn eisdir(_: &Path, _: &Path) -> io::Result<()> {
        Err(io::Error::from(io::ErrorKind::IsADirectory))
    }

    fn eacces(_: &Path, _: &Path) -> io::Result<()> {
        Err(io::Error::from(io::ErrorKind::PermissionDenied))
    }

    #[test]
    fn copies_into_place_without_hard_links() {
        let sb = tempfile::tempdir().expect("tmp");
        let root = sb.path().join("copy");
        let src = sb.path().join("copy-src.flac");
        std::fs::write(&src, "master").expect("write");
        place_file_with(&src, &root, "Artist/Album/Song.flac", None, false, &eisdir).expect("place");
        assert_eq!(std::fs::read_to_string(root.join("Artist/Album/Song.flac")).expect("read"), "master");
        assert!(src.exists());
        assert!(tmp_files(&root.join("Artist/Album")).is_empty());

        let moved = sb.path().join("move-src.flac");
        std::fs::write(&moved, "moved master").expect("write");
        place_file_with(&moved, &root, "Artist/Album/Other.flac", None, true, &eisdir).expect("place");
        assert_eq!(std::fs::read_to_string(root.join("Artist/Album/Other.flac")).expect("read"), "moved master");
        assert!(!moved.exists());
        assert!(tmp_files(&root.join("Artist/Album")).is_empty());
    }

    #[test]
    fn never_overwrites_an_existing_file() {
        let sb = tempfile::tempdir().expect("tmp");
        let root = sb.path().join("clobber");
        std::fs::create_dir_all(root.join("A")).expect("mkdir");
        std::fs::write(root.join("A/T.flac"), "old").expect("write");
        let src = sb.path().join("clobber-src.flac");
        std::fs::write(&src, "new").expect("write");
        let mut rechoose = || Ok("A/T (2).flac".to_string());
        let r = place_file_with(&src, &root, "A/T.flac", Some(&mut rechoose), true, &eisdir).expect("place");
        assert_eq!(r.rel_path, "A/T (2).flac");
        assert_eq!(std::fs::read_to_string(root.join("A/T.flac")).expect("read"), "old");
        assert_eq!(std::fs::read_to_string(root.join("A/T (2).flac")).expect("read"), "new");
        assert!(tmp_files(&root.join("A")).is_empty());
        // And with real hard links too.
        let src2 = sb.path().join("again.flac");
        std::fs::write(&src2, "newer").expect("write");
        let mut rechoose2 = || Ok("A/T (3).flac".to_string());
        let r = place_file(&src2, &root, "A/T.flac", Some(&mut rechoose2), false).expect("place");
        assert_eq!(r.rel_path, "A/T (3).flac");
        assert_eq!(std::fs::read_to_string(root.join("A/T.flac")).expect("read"), "old");
    }

    #[test]
    fn puts_a_moved_source_back_when_placing_fails() {
        let sb = tempfile::tempdir().expect("tmp");
        let root = sb.path().join("fail");
        let src = sb.path().join("fail-src.flac");
        std::fs::write(&src, "keep me").expect("write");
        assert!(place_file_with(&src, &root, "A/T.flac", None, true, &eacces).is_err());
        assert_eq!(std::fs::read_to_string(&src).expect("read"), "keep me");
        assert!(tmp_files(&root.join("A")).is_empty());
        let copy_src = sb.path().join("fail-copy.flac");
        std::fs::write(&copy_src, "copy").expect("write");
        assert!(place_file_with(&copy_src, &root, "A/U.flac", None, false, &eacces).is_err());
        assert!(copy_src.exists());
        assert!(tmp_files(&root.join("A")).is_empty());
    }

    #[test]
    fn moves_within_library_and_prunes() {
        let sb = tempfile::tempdir().expect("tmp");
        let root = sb.path();
        std::fs::create_dir_all(root.join("A/B")).expect("mkdir");
        std::fs::write(root.join("A/B/x.mp3"), "x").expect("write");
        std::fs::write(root.join("A/B/desktop.ini"), "junk").expect("write");
        move_within_library(root, "A/B/x.mp3", "C/D/x.mp3").expect("move");
        assert!(root.join("C/D/x.mp3").exists());
        assert!(!root.join("A").exists());
        move_within_library(root, "C/D/x.mp3", "C/D/X.mp3").expect("case rename");
        assert_eq!(list_names(&root.join("C/D")).expect("list"), vec!["X.mp3".to_string()]);
    }
}
