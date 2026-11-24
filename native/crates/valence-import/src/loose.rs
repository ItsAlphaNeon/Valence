//! Loose files (port of `import/loose.ts`): expand dropped/picked paths into audio files, cluster
//! them by album folder, and enqueue one import job per cluster. Originals are only read, never
//! modified or moved (except Inbox files, which move to Inbox/Imported afterwards). Zips (dropped,
//! picked, or inside a folder) unpack to a temp folder first and are planned like folders.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha1::{Digest, Sha1};
use valence_core::model::{SourceKind, TrackTags};
use valence_core::shared::sanitize::is_ignored_name;
use valence_core::tags::{is_audio_path, probe_file};
use valence_metadata::heuristics::cluster_files;

use crate::source::{
    AcquireContext, AcquirePhase, AcquireProgress, AcquireResult, Acquirer, EnqueueRequest, ImportQueue, SourceArtwork, SourceRelease,
    SourceTrack,
};
use crate::zips::{ZipLocation, ZipStaging, is_zip_path};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ZipRef {
    pub path: PathBuf,
    pub dir: PathBuf,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub inbox: bool,
}

/// A loose import job's payload (JSON in the jobs table; same shape as the Electron build's).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoosePayload {
    pub files: Vec<PathBuf>,
    /// Paths relative to this folder feed the folder/filename heuristics.
    pub base: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artwork: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extras: Vec<PathBuf>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub inbox: bool,
    pub title: String,
    /// Set when the files came out of a zip: the zip, and the temp folder its contents are in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zip: Option<ZipRef>,
}

/// Told about a zip that couldn't be unpacked or had no music: (zip, message, its location).
pub type ZipErrorFn<'a> = &'a dyn Fn(&Path, &str, Option<&ZipLocation>);

#[derive(Default)]
pub struct PlanOptions<'a> {
    pub inbox: bool,
    pub skip: Option<&'a dyn Fn(&Path) -> bool>,
    /// Unpacks zips (on their own or inside folders) and plans their contents too; without it zips are ignored.
    pub zips: Option<&'a ZipStaging>,
    /// Leaves a zip out (the Inbox skips zips that already have jobs or failed before).
    pub skip_zip: Option<&'a dyn Fn(&ZipLocation) -> bool>,
    /// A zip that couldn't be unpacked, or had no music in it.
    pub on_zip_error: Option<ZipErrorFn<'a>>,
}

static COVER_NAMES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(cover|folder|front|albumart(?:_\{.*\}_large)?|albumartlarge|artwork)\.(jpe?g|png|webp)$").expect("static regex")
});
static EXTRA_EXT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.(pdf|cue|log)$").expect("static regex"));

fn name_of(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

fn walk(dir: &Path, audio: &mut Vec<PathBuf>, others: &mut Vec<PathBuf>, skip: Option<&dyn Fn(&Path) -> bool>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if is_ignored_name(&name) || name.starts_with('.') {
            continue;
        }
        let p = e.path();
        if skip.is_some_and(|s| s(&p)) {
            continue;
        }
        match e.file_type() {
            Ok(t) if t.is_dir() => walk(&p, audio, others, skip),
            Ok(t) if t.is_file() => {
                if is_audio_path(&name) {
                    audio.push(p)
                } else {
                    others.push(p)
                }
            }
            _ => {}
        }
    }
}

/// Natural sort ("2" before "10"), case-insensitive, like `localeCompare(…, { numeric: true })`.
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let (mut a, mut b) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, _) => return std::cmp::Ordering::Less,
            (_, None) => return std::cmp::Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let mut na = String::new();
                while let Some(c) = a.peek().copied().filter(char::is_ascii_digit) {
                    na.push(c);
                    a.next();
                }
                let mut nb = String::new();
                while let Some(c) = b.peek().copied().filter(char::is_ascii_digit) {
                    nb.push(c);
                    b.next();
                }
                let (ta, tb) = (na.trim_start_matches('0'), nb.trim_start_matches('0'));
                let o = ta.len().cmp(&tb.len()).then(ta.cmp(tb));
                if o != std::cmp::Ordering::Equal {
                    return o;
                }
            }
            (Some(x), Some(y)) => {
                let o = x.to_lowercase().cmp(y.to_lowercase());
                if o != std::cmp::Ordering::Equal {
                    return o;
                }
                a.next();
                b.next();
            }
        }
    }
}

fn uniq_sorted(mut xs: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    xs.retain(|p| seen.insert(p.clone()));
    xs.sort_by(|a, b| natural_cmp(&a.to_string_lossy(), &b.to_string_lossy()));
    xs
}

/// Expands files/folders into audio files (sorted) plus sidecar files (zips among them).
pub fn expand_paths(paths: &[PathBuf], skip: Option<&dyn Fn(&Path) -> bool>) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let (mut audio, mut others) = (Vec::new(), Vec::new());
    for p in paths {
        match std::fs::metadata(p) {
            Ok(m) if m.is_dir() => walk(p, &mut audio, &mut others, skip),
            Ok(m) if m.is_file() => {
                if is_audio_path(&name_of(p)) {
                    audio.push(p.clone())
                } else {
                    others.push(p.clone())
                }
            }
            _ => {}
        }
    }
    (uniq_sorted(audio), uniq_sorted(others))
}

fn parent(p: &Path) -> PathBuf {
    p.parent().map(Path::to_path_buf).unwrap_or_default()
}

fn common_dir(files: &[PathBuf]) -> PathBuf {
    let Some(first) = files.first() else { return PathBuf::new() };
    let mut parts: Vec<_> = parent(first).components().map(|c| c.as_os_str().to_os_string()).collect();
    for f in &files[1..] {
        let q: Vec<_> = parent(f).components().map(|c| c.as_os_str().to_os_string()).collect();
        let i = parts.iter().zip(&q).take_while(|(a, b)| a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()).count();
        parts.truncate(i);
    }
    parts.iter().collect()
}

/// Release key for a loose import: a hash of its files.
pub fn loose_key(files: &[PathBuf]) -> String {
    let mut v: Vec<String> = files.iter().map(|f| f.to_string_lossy().into_owned()).collect();
    v.sort();
    let mut h = Sha1::new();
    h.update(v.join("\n").as_bytes());
    format!("import:{}", &hex::encode(h.finalize())[..20])
}

fn rel_to(base: &Path, f: &Path) -> String {
    let r = f.strip_prefix(base).unwrap_or(f);
    r.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/")
}

fn lower(p: &Path) -> String {
    p.to_string_lossy().to_lowercase()
}

/// Probes tags (fast, no art) and groups audio files into album clusters → payloads.
fn plan_files(audio: &[PathBuf], others: &[PathBuf], inbox: bool) -> Vec<LoosePayload> {
    if audio.is_empty() {
        return Vec::new();
    }
    // Base = parent of the common folder, so the album folder name itself is part of the relPath.
    let common = common_dir(audio);
    let base = match common.parent() {
        Some(p) if audio.len() > 1 => p.to_path_buf(),
        _ => common.clone(),
    };
    let probed: Vec<(String, TrackTags)> = audio
        .iter()
        .map(|f| {
            // Unreadable files still get a job so the report shows the error.
            let tags = probe_file(f, false).map(|p| p.tags).unwrap_or_default();
            (rel_to(&base, f), tags)
        })
        .collect();
    cluster_files(&probed)
        .into_iter()
        .map(|idx| {
            let files: Vec<PathBuf> = idx.iter().map(|&i| audio[i].clone()).collect();
            let dirs: HashSet<String> = files.iter().map(|f| lower(&parent(f))).collect();
            let parent_dirs: HashSet<String> = files.iter().map(|f| lower(&parent(&parent(f)))).collect();
            let nearby: Vec<&PathBuf> = others
                .iter()
                .filter(|o| {
                    let d = lower(&parent(o));
                    dirs.contains(&d) || parent_dirs.contains(&d)
                })
                .collect();
            let is_cover = |o: &&&PathBuf| COVER_NAMES.is_match(&name_of(o));
            let cover = nearby
                .iter()
                .find(|o| is_cover(o) && dirs.contains(&lower(&parent(o))))
                .or_else(|| nearby.iter().find(is_cover))
                .map(|p| (*p).clone());
            let t = &probed[idx[0]].1;
            let title = match &t.album {
                Some(album) if !album.is_empty() => {
                    format!("{} — {album}", t.albumartist.clone().or(t.artist.clone()).unwrap_or_else(|| "Unknown".into()))
                }
                _ => Some(name_of(&parent(&files[0]))).filter(|n| !n.is_empty()).unwrap_or_else(|| name_of(&files[0])),
            };
            LoosePayload {
                extras: nearby
                    .iter()
                    .filter(|o| EXTRA_EXT.is_match(&name_of(o)) && Some(**o) != cover.as_ref())
                    .map(|p| (*p).clone())
                    .collect(),
                files,
                base: base.clone(),
                artwork: cover,
                inbox,
                title,
                zip: None,
            }
        })
        .collect()
}

/// Plans an import of files, folders and zips → one payload per album cluster.
pub fn plan_loose_import(paths: &[PathBuf], opts: &PlanOptions<'_>) -> Vec<LoosePayload> {
    let (audio, others) = expand_paths(paths, opts.skip);
    let (zips, others): (Vec<PathBuf>, Vec<PathBuf>) = others.into_iter().partition(|o| is_zip_path(o));
    let mut payloads = plan_files(&audio, &others, opts.inbox);
    if let Some(st) = opts.zips {
        for z in zips {
            payloads.extend(plan_zip(&z, st, opts));
        }
    }
    payloads
}

fn plan_zip(zip: &Path, zips: &ZipStaging, opts: &PlanOptions<'_>) -> Vec<LoosePayload> {
    let report = |msg: &str, loc: Option<&ZipLocation>| {
        if let Some(f) = opts.on_zip_error {
            f(zip, msg, loc)
        }
    };
    let loc = match zips.locate(zip) {
        Ok(l) => l,
        Err(e) => {
            report(&e.to_string(), None);
            return Vec::new();
        }
    };
    if opts.skip_zip.is_some_and(|f| f(&loc)) {
        return Vec::new();
    }
    let loc = match zips.unpack(zip, None) {
        Ok(l) => l,
        Err(e) => {
            report(&e.message, Some(&loc));
            return Vec::new();
        }
    };
    let (audio, others) = expand_paths(std::slice::from_ref(&loc.content), None);
    let planned = plan_files(&audio, &others, false);
    if planned.is_empty() {
        zips.release(&loc.dir);
        report(&format!("No music found in {}", name_of(zip)), Some(&loc));
        return Vec::new();
    }
    planned
        .into_iter()
        .map(|p| LoosePayload { zip: Some(ZipRef { path: loc.zip.clone(), dir: loc.dir.clone(), inbox: opts.inbox }), ..p })
        .collect()
}

pub fn enqueue_loose(queue: &dyn ImportQueue, payloads: Vec<LoosePayload>) -> Vec<String> {
    payloads
        .into_iter()
        .map(|p| {
            queue.enqueue(EnqueueRequest {
                source: SourceKind::Import,
                title: p.title.clone(),
                release_keys: vec![loose_key(&p.files)],
                payload: serde_json::to_value(&p).unwrap_or(Value::Null),
            })
        })
        .collect()
}

fn existing(files: &[PathBuf]) -> Vec<PathBuf> {
    files.iter().filter(|f| f.exists()).cloned().collect()
}

/// Acquirer for loose imports. With `zips`, a zip job whose temp copy was cleaned up (Retry,
/// restart) unpacks the zip again.
pub struct LooseAcquirer {
    pub zips: Option<Arc<ZipStaging>>,
}

impl Acquirer for LooseAcquirer {
    fn acquire(&self, payload: &Value, ctx: &AcquireContext) -> AcquireResult<SourceRelease> {
        let payload: LoosePayload = serde_json::from_value(payload.clone())?;
        // Re-check existence: the job may have waited (or been restarted) since it was planned.
        let mut present = existing(&payload.files);
        if let (true, Some(z), Some(zips)) = (present.len() < payload.files.len(), &payload.zip, &self.zips) {
            let name = name_of(&z.path);
            ctx.progress(AcquireProgress::new(AcquirePhase::Processing).fraction(0.).message(format!("Unpacking {name}")));
            match zips.unpack(&z.path, Some(&ctx.cancel)) {
                Ok(loc) if loc.dir != z.dir => {
                    // A different file now: its unpack isn't what this job planned, so don't leave it behind.
                    zips.release(&loc.dir);
                    if present.is_empty() {
                        anyhow::bail!("{name} has changed since it was added; import it again");
                    }
                }
                Ok(_) => {}
                Err(e) if present.is_empty() => return Err(e.into()),
                Err(_) => {}
            }
            present = existing(&payload.files);
        }
        if present.is_empty() {
            match &payload.zip {
                Some(z) => anyhow::bail!("{} is no longer there", name_of(&z.path)),
                None => anyhow::bail!("The files are no longer there"),
            }
        }
        Ok(loose_release(&payload, present))
    }
}

fn loose_release(payload: &LoosePayload, present: Vec<PathBuf>) -> SourceRelease {
    SourceRelease {
        source: SourceKind::Import,
        release_keys: vec![loose_key(&payload.files)],
        album_tags: TrackTags::default(),
        tracks: present
            .into_iter()
            .map(|file| SourceTrack {
                raw: serde_json::json!({ "relPath": rel_to(&payload.base, &file) }),
                file,
                tags: TrackTags::default(),
                duration_ms: None,
            })
            .collect(),
        artwork: payload.artwork.clone().map(|f| SourceArtwork { file: Some(f), ..Default::default() }),
        extras: payload.extras.clone(),
        raw: Value::Null,
        title: payload.title.clone(),
        skip_lookups: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_order() {
        let mut v = vec!["10 b.mp3", "2 a.mp3", "1 c.mp3"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, ["1 c.mp3", "2 a.mp3", "10 b.mp3"]);
    }

    #[test]
    fn plans_one_job_per_album_folder_with_its_cover() {
        let dir = tempfile::tempdir().unwrap();
        for (d, f) in [("Artist/Album A", "01 One.mp3"), ("Artist/Album A", "02 Two.mp3"), ("Artist/Album B", "01 Three.mp3")] {
            std::fs::create_dir_all(dir.path().join(d)).unwrap();
            std::fs::write(dir.path().join(d).join(f), b"not really audio").unwrap();
        }
        std::fs::write(dir.path().join("Artist/Album A/cover.jpg"), b"jpg").unwrap();
        std::fs::write(dir.path().join("Artist/Album A/rip.log"), b"log").unwrap();
        let plans = plan_loose_import(&[dir.path().join("Artist")], &PlanOptions::default());
        assert_eq!(plans.len(), 2);
        let a = plans.iter().find(|p| p.files.len() == 2).unwrap();
        assert_eq!(a.title, "Album A");
        assert_eq!(a.artwork.as_deref().map(name_of).as_deref(), Some("cover.jpg"));
        assert_eq!(a.extras.iter().map(|p| name_of(p)).collect::<Vec<_>>(), ["rip.log"]);
        assert_eq!(rel_to(&a.base, &a.files[0]), "Artist/Album A/01 One.mp3");
        // Payloads round-trip as the Electron build stored them.
        let v = serde_json::to_value(a).unwrap();
        assert!(v.get("files").is_some() && v.get("zip").is_none());
        assert_ne!(loose_key(&a.files), loose_key(&plans.iter().find(|p| p.files.len() == 1).unwrap().files));
    }
}
