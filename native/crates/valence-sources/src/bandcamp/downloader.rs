//! Bandcamp FLAC download: redownload page → statdownload (wait while Bandcamp encodes) → stream
//! into staging → unzip (ASCII names, zip-slip guarded) → match audio files to the tracklist.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use unicode_normalization::UnicodeNormalization;
use valence_core::shared::sanitize::{is_ignored_name, match_key, sanitize_component};
use valence_core::tags::{is_audio_path, probe_file};
use valence_import::source::{AcquirePhase, AcquireProgress, CancelToken, SourceError, SourceErrorKind};

use super::client::{BandcampClient, status_error};
use super::mapper::ProbedFile;
use super::parse::{
    BcDigitalItem, BcTrack, DownloadPage, StatOutcome, parse_download_page, parse_stat_response, pick_digital_item, to_stat_url,
};
use crate::clock::SharedClock;
use crate::http::{DOWNLOAD_TIMEOUT, Request, Response, copy_body};

fn err(kind: SourceErrorKind, m: impl Into<String>) -> SourceError {
    SourceError::new(kind, m)
}

// ---------------------------------------------------------------- filenames

fn translit(c: char) -> Option<&'static str> {
    Some(match c {
        'ß' => "ss",
        'æ' => "ae",
        'Æ' => "AE",
        'ø' => "o",
        'Ø' => "O",
        'œ' => "oe",
        'Œ' => "OE",
        'đ' => "d",
        'Đ' => "D",
        'ł' => "l",
        'Ł' => "L",
        'þ' => "th",
        'Þ' => "Th",
        _ => return None,
    })
}

/// Node's `path.extname`: from the last dot, unless the name starts with it.
pub fn js_extname(name: &str) -> &str {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    match base.rfind('.') {
        Some(i) if i > 0 => &base[i..],
        _ => "",
    }
}

/// ASCII-only, filesystem-safe file name (extension kept).
pub fn ascii_name(name: &str) -> String {
    let mut t = String::with_capacity(name.len());
    for c in name.chars() {
        match translit(c) {
            Some(s) => t.push_str(s),
            None => t.push(c),
        }
    }
    let a: String = t
        .nfkd()
        .filter(|c| !('\u{0300}'..='\u{036f}').contains(c))
        .map(|c| match c {
            '‘' | '’' | '`' | '´' => '\'',
            '“' | '”' => '"',
            '\u{2010}'..='\u{2015}' => '-',
            c if (' '..='~').contains(&c) => c,
            _ => '_',
        })
        .collect();
    let raw_ext = js_extname(&a);
    let ext: String = raw_ext.chars().filter(|c| *c == '.' || c.is_ascii_alphanumeric()).take(10).collect();
    let stem_src = if ext.is_empty() { a.as_str() } else { &a[..a.len() - raw_ext.len()] };
    format!("{}{}", sanitize_component(stem_src, 120), ext.to_lowercase())
}

fn unsafe_path(name: &str) -> SourceError {
    err(SourceErrorKind::Parse, format!("Unsafe path in Bandcamp zip: {name}"))
}

static ABSOLUTE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([a-zA-Z]:|/)").expect("static regex"));

/// Relative, ASCII-sanitized path for a zip entry; None for directories/junk; Err on zip-slip.
pub fn safe_entry_path(file_name: &str) -> Result<Option<String>, SourceError> {
    let norm = file_name.replace('\\', "/");
    if norm.ends_with('/') {
        return Ok(None);
    }
    if ABSOLUTE.is_match(&norm) {
        return Err(unsafe_path(file_name));
    }
    let parts: Vec<&str> = norm.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
    if parts.contains(&"..") {
        return Err(unsafe_path(file_name));
    }
    match parts.last() {
        None => return Ok(None),
        Some(last) if parts.contains(&"__MACOSX") || is_ignored_name(last) => return Ok(None),
        _ => {}
    }
    Ok(Some(parts.iter().map(|p| ascii_name(p)).collect::<Vec<_>>().join("/")))
}

/// Extracts every file entry into `dest`; returns the written paths.
pub fn extract_zip(zip_path: &Path, dest: &Path, cancel: &CancelToken) -> Result<Vec<PathBuf>, SourceError> {
    let fail = |m: String| err(SourceErrorKind::Parse, format!("Bandcamp zip extraction failed: {m}"));
    let file = File::open(zip_path).map_err(|e| fail(e.to_string()))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| fail(e.to_string()))?;
    // Every name is checked before anything is written.
    let mut plan: Vec<(usize, String)> = Vec::new();
    for i in 0..zip.len() {
        let entry = zip.by_index_raw(i).map_err(|e| fail(e.to_string()))?;
        if entry.encrypted() {
            return Err(err(SourceErrorKind::Parse, "Bandcamp zip is encrypted"));
        }
        if let Some(rel) = safe_entry_path(&entry.name().map_err(|e| fail(e.to_string()))?)? {
            plan.push((i, rel));
        }
    }
    let mut out = Vec::new();
    let mut taken: HashSet<String> = HashSet::new();
    for (i, rel) in plan {
        cancel.check()?;
        let base_rel = rel;
        let mut rel = base_rel.clone();
        // Two names that only differed in non-ASCII characters must not overwrite each other.
        let mut n = 2;
        while !taken.insert(rel.to_lowercase()) {
            let ext = js_extname(&base_rel);
            rel = format!("{} ({n}){ext}", &base_rel[..base_rel.len() - ext.len()]);
            n += 1;
        }
        let target = rel.split('/').fold(dest.to_path_buf(), |p, part| p.join(part));
        if let Some(dir) = target.parent() {
            std::fs::create_dir_all(dir).map_err(|e| fail(e.to_string()))?;
        }
        let mut entry = zip.by_index(i).map_err(|e| fail(e.to_string()))?;
        let mut w = File::create(&target).map_err(|e| fail(e.to_string()))?;
        let mut buf = vec![0u8; 256 * 1024];
        loop {
            cancel.check()?;
            let k = entry.read(&mut buf).map_err(|e| fail(e.to_string()))?;
            if k == 0 {
                break;
            }
            w.write_all(&buf[..k]).map_err(|e| fail(e.to_string()))?;
        }
        out.push(target);
    }
    Ok(out)
}

pub fn read_magic(path: &Path, n: usize) -> std::io::Result<Vec<u8>> {
    let mut f = File::open(path)?;
    let mut buf = vec![0u8; n];
    let mut got = 0;
    while got < n {
        let k = f.read(&mut buf[got..])?;
        if k == 0 {
            break;
        }
        got += k;
    }
    buf.truncate(got);
    Ok(buf)
}

pub fn is_zip_magic(b: &[u8]) -> bool {
    b.len() >= 4 && b[..4] == [0x50, 0x4b, 0x03, 0x04]
}

fn is_flac_magic(b: &[u8]) -> bool {
    b.len() >= 4 && &b[..4] == b"fLaC"
}

static DISP_STAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)filename\*\s*=\s*([^']*)'[^']*'([^;]+)").expect("static regex"));
static DISP_PLAIN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)filename\s*=\s*"([^"]*)"|filename\s*=\s*([^;]+)"#).expect("static regex"));

/// File name from Content-Disposition (RFC 5987 `filename*` preferred).
pub fn disposition_filename(header: Option<&str>) -> Option<String> {
    let h = header?;
    if let Some(m) = DISP_STAR.captures(h) {
        let v = m[2].trim().trim_start_matches('"').trim_end_matches('"');
        if let Ok(s) = percent_encoding::percent_decode_str(v).decode_utf8() {
            return Some(s.into_owned());
        }
    }
    let m = DISP_PLAIN.captures(h)?;
    m.get(1).or(m.get(2)).map(|x| x.as_str().trim().to_string()).filter(|s| !s.is_empty())
}

// ---------------------------------------------------------------- track matching

#[derive(Debug, Clone, Default)]
pub struct AudioCandidate {
    pub file: PathBuf,
    pub tag_track_no: Option<u32>,
    pub tag_title: Option<String>,
}

static FILENAME_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(.+) - (.+) - (\d{2,3}) (.+)\.flac$").expect("static regex"));
static LEADING_NO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{1,3}[\s.\-_]+").expect("static regex"));

fn similarity(a: &str, b: &str) -> f64 {
    let x: Vec<char> = match_key(a).chars().collect();
    let y: Vec<char> = match_key(b).chars().collect();
    if x.is_empty() || y.is_empty() {
        return 0.0;
    }
    if x == y {
        return 1.0;
    }
    let xs: String = x.iter().collect();
    let ys: String = y.iter().collect();
    if xs.contains(&ys) || ys.contains(&xs) {
        return 0.9 * (x.len().min(y.len()) as f64 / x.len().max(y.len()) as f64) + 0.1;
    }
    let grams = |s: &[char]| {
        let mut m: HashMap<(char, char), usize> = HashMap::new();
        for w in s.windows(2) {
            *m.entry((w[0], w[1])).or_default() += 1;
        }
        m
    };
    let gx = grams(&x);
    let gy = grams(&y);
    let common: usize = gx.iter().map(|(g, c)| (*c).min(*gy.get(g).unwrap_or(&0))).sum();
    (2 * common) as f64 / ((x.len() - 1 + (y.len() - 1)).max(1)) as f64
}

fn base_name(p: &Path) -> String {
    p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Assigns audio files to tracklist entries: embedded TRACKNUMBER first, then Bandcamp's
/// "Artist - Album - NN Title.flac" file name, then title similarity.
pub fn match_tracks(files: &[AudioCandidate], tracks: &[BcTrack]) -> HashMap<PathBuf, BcTrack> {
    let mut out: HashMap<PathBuf, BcTrack> = HashMap::new();
    let mut taken: HashSet<i64> = HashSet::new();
    let mut by_num: HashMap<u32, Option<&BcTrack>> = HashMap::new();
    for t in tracks {
        let dup = by_num.contains_key(&t.track_num);
        by_num.insert(t.track_num, if dup { None } else { Some(t) });
    }
    let assign = |f: &AudioCandidate, t: Option<&BcTrack>, out: &mut HashMap<PathBuf, BcTrack>, taken: &mut HashSet<i64>| {
        if let Some(t) = t
            && !taken.contains(&t.track_id)
            && !out.contains_key(&f.file)
        {
            out.insert(f.file.clone(), t.clone());
            taken.insert(t.track_id);
        }
    };
    // A single-track release needs no evidence.
    if files.len() == 1 && tracks.len() == 1 {
        assign(&files[0], Some(&tracks[0]), &mut out, &mut taken);
        return out;
    }
    for f in files {
        if let Some(n) = f.tag_track_no.filter(|n| *n != 0) {
            assign(f, by_num.get(&n).copied().flatten(), &mut out, &mut taken);
        }
    }
    for f in files {
        if let Some(m) = FILENAME_RE.captures(&base_name(&f.file)) {
            let n: u32 = m[3].parse().unwrap_or(0);
            assign(f, by_num.get(&n).copied().flatten(), &mut out, &mut taken);
        }
    }
    let mut pairs: Vec<(usize, usize, f64)> = Vec::new();
    for (fi, f) in files.iter().enumerate() {
        if out.contains_key(&f.file) {
            continue;
        }
        let bn = base_name(&f.file);
        let stem = f.file.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let mut titles: Vec<String> = Vec::new();
        titles.extend(f.tag_title.clone().filter(|t| !t.is_empty()));
        if let Some(m) = FILENAME_RE.captures(&bn) {
            titles.push(m[4].to_string());
        }
        let stripped = LEADING_NO.replace(&stem, "").into_owned();
        if !stripped.is_empty() {
            titles.push(stripped);
        }
        for (ti, t) in tracks.iter().enumerate() {
            if taken.contains(&t.track_id) {
                continue;
            }
            let s = titles.iter().map(|x| similarity(x, &t.title)).fold(f64::NEG_INFINITY, f64::max);
            if s >= 0.5 {
                pairs.push((fi, ti, s));
            }
        }
    }
    pairs.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
    for (fi, ti, _) in pairs {
        assign(&files[fi], Some(&tracks[ti]), &mut out, &mut taken);
    }
    out
}

pub fn probe_and_match(files: &[PathBuf], tracks: &[BcTrack]) -> Result<Vec<ProbedFile>, SourceError> {
    let mut probed = Vec::new();
    for f in files {
        let p = probe_file(f, false).map_err(|e| err(SourceErrorKind::Parse, format!("Could not read {}: {e}", base_name(f))))?;
        probed.push((f.clone(), p));
    }
    let cands: Vec<AudioCandidate> = probed
        .iter()
        .map(|(f, p)| AudioCandidate { file: f.clone(), tag_track_no: p.tags.tracknumber, tag_title: p.tags.title.clone() })
        .collect();
    let mut matched = match_tracks(&cands, tracks);
    Ok(probed.into_iter().map(|(file, probe)| ProbedFile { track: matched.remove(&file), file, probe }).collect())
}

// ---------------------------------------------------------------- download flow

pub type RefreshUrl<'a> = &'a (dyn Fn() -> Option<String> + Sync);

pub struct DownloadOptions<'a> {
    pub client: &'a BandcampClient,
    pub redownload_url: String,
    pub sale_item_id: Option<i64>,
    pub tralbum_id: Option<i64>,
    /// Folder for the .part file and the extracted release (created if missing).
    pub staging_dir: &'a Path,
    pub cancel: &'a CancelToken,
    pub progress: &'a (dyn Fn(AcquireProgress) + Sync),
    pub clock: SharedClock,
    /// First encoding/retry wait; doubles each time. Default 5 s.
    pub poll_base_ms: u64,
    /// Longest single wait. Default 2 min.
    pub poll_max_ms: u64,
    /// Total time to wait for Bandcamp to prepare the file. Default 10 min.
    pub max_wait_ms: u64,
    /// Fetches a fresh link from the collection when the redownload page is gone.
    pub refresh_redownload_url: Option<RefreshUrl<'a>>,
}

impl<'a> DownloadOptions<'a> {
    pub fn new(
        client: &'a BandcampClient,
        redownload_url: String,
        staging_dir: &'a Path,
        cancel: &'a CancelToken,
        progress: &'a (dyn Fn(AcquireProgress) + Sync),
        clock: SharedClock,
    ) -> Self {
        DownloadOptions {
            client,
            redownload_url,
            sale_item_id: None,
            tralbum_id: None,
            staging_dir,
            cancel,
            progress,
            clock,
            poll_base_ms: 5000,
            poll_max_ms: 120_000,
            max_wait_ms: 10 * 60_000,
            refresh_redownload_url: None,
        }
    }
}

#[derive(Debug)]
pub struct DownloadResult {
    pub digital: BcDigitalItem,
    pub dir: PathBuf,
    pub audio: Vec<PathBuf>,
    pub extras: Vec<PathBuf>,
}

enum Fail {
    Source(SourceError),
    Expired(String),
}

impl From<SourceError> for Fail {
    fn from(e: SourceError) -> Self {
        Fail::Source(e)
    }
}

struct Backoff {
    attempt: u32,
    waited: u64,
}

impl Backoff {
    fn wait(&mut self, o: &DownloadOptions<'_>, message: &str) -> Result<(), SourceError> {
        let exp = o.poll_base_ms.saturating_mul(1u64 << self.attempt.min(30));
        let delay = exp.min(o.poll_max_ms).min(o.max_wait_ms.saturating_sub(self.waited));
        if delay == 0 {
            return Err(SourceError {
                message: "Bandcamp is still preparing this download; try again later".into(),
                kind: SourceErrorKind::Network,
                retry_after_ms: Some(5 * 60_000),
            });
        }
        self.attempt += 1;
        self.waited += delay;
        (o.progress)(
            AcquireProgress::new(AcquirePhase::Waiting).message(format!("{message} (retrying in {} s)", (delay as f64 / 1000.0).round())),
        );
        o.clock.sleep(delay, o.cancel)
    }
}

fn is_html(res: &Response) -> bool {
    res.header("content-type").is_some_and(|c| c.trim_start().to_lowercase().starts_with("text/html"))
}

fn is_dead_link(s: u16) -> bool {
    matches!(s, 403 | 404 | 410)
}

fn load_download_page(o: &DownloadOptions<'_>, url: &str) -> Result<Option<DownloadPage>, SourceError> {
    let (text, _) = o.client.text(url, o.cancel)?;
    Ok(parse_download_page(&text))
}

fn resolve_flac(o: &DownloadOptions<'_>) -> Result<(BcDigitalItem, String), SourceError> {
    let mut page = match load_download_page(o, &o.redownload_url) {
        Ok(p) => p,
        Err(e) if e.kind == SourceErrorKind::Unavailable && o.refresh_redownload_url.is_some() => None,
        Err(e) => return Err(e),
    };
    if page.as_ref().is_none_or(|p| p.items.is_empty())
        && let Some(refresh) = o.refresh_redownload_url
        && let Some(fresh) = refresh().filter(|f| *f != o.redownload_url)
    {
        page = load_download_page(o, &fresh)?;
    }
    let page = page.ok_or_else(|| err(SourceErrorKind::Auth, "Bandcamp download page has no data (logged out?)"))?;
    if page.email_reauth {
        return Err(err(
            SourceErrorKind::Auth,
            "Bandcamp wants you to re-confirm your email before downloading (open the download page in a browser)",
        ));
    }
    let digital = pick_digital_item(&page, o.sale_item_id, o.tralbum_id)
        .ok_or_else(|| err(SourceErrorKind::Unavailable, "No downloadable item on the Bandcamp download page"))?;
    let Some(url) = digital.flac_url.clone() else {
        let formats: Vec<&str> = digital.downloads.keys().map(String::as_str).collect();
        if formats.is_empty() && page.fan_verified == Some(false) {
            return Err(err(SourceErrorKind::Auth, "Bandcamp account email is not verified"));
        }
        return Err(err(
            SourceErrorKind::Unavailable,
            if digital.preorder {
                "Pre-order: not downloadable yet".to_string()
            } else if formats.is_empty() {
                "No FLAC download offered".to_string()
            } else {
                format!("No FLAC download offered (formats: {})", formats.join(", "))
            },
        ));
    };
    Ok((digital, url))
}

/// Polls statdownload + a 1-byte probe until the file is ready, then opens the full GET.
fn open_ready_download(o: &DownloadOptions<'_>, start_url: &str, backoff: &mut Backoff) -> Result<Response, Fail> {
    let mut url = start_url.to_string();
    loop {
        o.cancel.check()?;
        if let Some(stat_url) = to_stat_url(&url, o.clock.random()) {
            let res = o.client.request(Request::get(stat_url), o.cancel)?;
            let stat = if res.ok() { res.text().ok().and_then(|t| parse_stat_response(&t)) } else { None };
            if let Some(s) = &stat
                && s.result != StatOutcome::Ok
                && let Some(retry) = &s.retry_url
            {
                url = retry.clone();
                backoff.wait(o, "Bandcamp is preparing the download")?;
                continue;
            }
            if let Some(s) = &stat {
                if s.result == StatOutcome::Err {
                    return Err(Fail::Expired(s.error_type.clone().unwrap_or_else(|| "stat error".into())));
                }
                if let Some(d) = &s.download_url {
                    url = d.clone();
                }
            }
        }
        let probe = o.client.request(Request::get(&url).header("Range", "bytes=0-0"), o.cancel)?;
        let (pstatus, phtml, pok) = (probe.status, is_html(&probe), probe.ok());
        drop(probe);
        if pstatus >= 500 {
            backoff.wait(o, "Bandcamp is encoding the FLAC files")?;
            continue;
        }
        if is_dead_link(pstatus) || (pok && phtml) {
            return Err(Fail::Expired(format!("probe {pstatus}")));
        }
        if !pok {
            return Err(status_error(pstatus, "Bandcamp file probe").into());
        }
        let res = o.client.request(Request::get(&url).timeout(DOWNLOAD_TIMEOUT), o.cancel)?;
        if res.status >= 500 {
            drop(res);
            backoff.wait(o, "Bandcamp is encoding the FLAC files")?;
            continue;
        }
        if is_dead_link(res.status) || (res.ok() && is_html(&res)) {
            return Err(Fail::Expired(format!("GET {}", res.status)));
        }
        if !res.ok() {
            return Err(status_error(res.status, "Bandcamp file download").into());
        }
        return Ok(res);
    }
}

fn write_body(res: Response, part: &Path, o: &DownloadOptions<'_>) -> Result<u64, SourceError> {
    let total = res.content_length();
    let encoded = res.header("content-encoding").is_some();
    let mut f = File::create(part).map_err(|e| err(SourceErrorKind::Network, format!("Bandcamp download: could not write: {e}")))?;
    let mut last = 0u64;
    let received = copy_body(
        res,
        &mut f,
        o.cancel,
        |got, total| {
            let now = crate::clock::now_ms();
            if now.saturating_sub(last) > 250 {
                last = now;
                let mb = |b: u64| format!("{:.1}", b as f64 / 1_048_576.0);
                let mut p = AcquireProgress::new(AcquirePhase::Downloading).message(if total > 0 {
                    format!("{} / {} MB", mb(got), mb(total))
                } else {
                    format!("{} MB", mb(got))
                });
                if total > 0 {
                    p = p.fraction(got as f64 / total as f64);
                }
                (o.progress)(p);
            }
        },
        "Bandcamp download",
    )?;
    f.flush().map_err(|e| err(SourceErrorKind::Network, format!("Bandcamp download: could not write: {e}")))?;
    if total > 0 && received < total && !encoded {
        return Err(err(SourceErrorKind::Network, format!("Bandcamp download truncated ({received} of {total} bytes)")));
    }
    (o.progress)(AcquireProgress::new(AcquirePhase::Downloading).fraction(1.0));
    Ok(received)
}

/// Downloads the FLAC release for one purchase into `staging_dir/bandcamp-<id>/`.
pub fn download_release(o: &DownloadOptions<'_>) -> Result<DownloadResult, SourceError> {
    let mut backoff = Backoff { attempt: 0, waited: 0 };
    (o.progress)(AcquireProgress::new(AcquirePhase::Resolving).message("Opening Bandcamp download page"));
    let mut resolved = resolve_flac(o)?;
    let mut refetched = false;
    let res = loop {
        match open_ready_download(o, &resolved.1, &mut backoff) {
            Ok(r) => break r,
            Err(Fail::Source(e)) => return Err(e),
            Err(Fail::Expired(m)) => {
                if refetched {
                    return Err(err(SourceErrorKind::Unavailable, format!("Bandcamp download link expired ({m})")));
                }
                refetched = true;
                (o.progress)(AcquireProgress::new(AcquirePhase::Resolving).message("Download link expired; refreshing"));
                resolved = resolve_flac(o)?;
            }
        }
    };

    let digital = resolved.0;
    let id = digital.tralbum_id.unwrap_or(digital.item_id);
    let io = |e: std::io::Error| err(SourceErrorKind::Parse, format!("Bandcamp download: {e}"));
    std::fs::create_dir_all(o.staging_dir).map_err(io)?;
    let part = o.staging_dir.join(format!("bandcamp-{id}.part"));
    let dir = o.staging_dir.join(format!("bandcamp-{id}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(io)?;
    let disposition = res.header("content-disposition").map(str::to_string);
    let result = (|| -> Result<DownloadResult, SourceError> {
        write_body(res, &part, o)?;
        (o.progress)(AcquireProgress::new(AcquirePhase::Processing).message("Unpacking"));
        let magic = read_magic(&part, 4).map_err(io)?;
        let files = if is_zip_magic(&magic) {
            extract_zip(&part, &dir, o.cancel)?
        } else {
            let mut name = ascii_name(
                &disposition_filename(disposition.as_deref()).unwrap_or_else(|| format!("{} - {}.flac", digital.artist, digital.title)),
            );
            if is_flac_magic(&magic) && !js_extname(&name).eq_ignore_ascii_case(".flac") {
                name.push_str(".flac");
            }
            let target = dir.join(name);
            std::fs::rename(&part, &target).map_err(io)?;
            vec![target]
        };
        let path_str = |p: &PathBuf| p.to_string_lossy().into_owned();
        let mut audio: Vec<PathBuf> = files.iter().filter(|f| is_audio_path(&path_str(f))).cloned().collect();
        let mut extras: Vec<PathBuf> = files.iter().filter(|f| !is_audio_path(&path_str(f))).cloned().collect();
        audio.sort();
        extras.sort();
        if audio.is_empty() {
            return Err(err(SourceErrorKind::Parse, "Bandcamp download contained no audio files"));
        }
        Ok(DownloadResult { digital: digital.clone(), dir: dir.clone(), audio, extras })
    })();
    let _ = std::fs::remove_file(&part);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bandcamp::client::RateGate;
    use crate::bandcamp::testdata::{download_page_html, make_zip, stat_jsonp};
    use crate::clock::Clock;
    use crate::clock::manual::ManualClock;
    use crate::http::fake::{Call, FakeHttp, with_headers};
    use parking_lot::Mutex;
    use serde_json::json;
    use std::sync::Arc;

    #[test]
    fn ascii_file_names() {
        assert_eq!(ascii_name("Sigur Rós - Ágætis byrjun - 01 Intro.flac"), "Sigur Ros - Agaetis byrjun - 01 Intro.flac");
        assert_eq!(ascii_name("Straße “Quoted”: Part 1?.FLAC"), "Strasse 'Quoted' - Part 1.flac");
        assert_eq!(ascii_name("日本語.pdf"), "___.pdf");
        assert_eq!(ascii_name("con.txt"), "_con.txt");
    }

    #[test]
    fn content_disposition() {
        assert_eq!(
            disposition_filename(Some(r#"attachment; filename="Artist - Track.flac"; filename*=UTF-8''Artist%20-%20Tr%C3%A4ck.flac"#))
                .as_deref(),
            Some("Artist - Träck.flac")
        );
        assert_eq!(disposition_filename(Some(r#"attachment; filename="Plain.flac""#)).as_deref(), Some("Plain.flac"));
        assert_eq!(disposition_filename(None), None);
    }

    #[test]
    fn zip_entry_names() {
        assert_eq!(safe_entry_path("a/b.flac").unwrap().as_deref(), Some("a/b.flac"));
        assert_eq!(safe_entry_path("dir/").unwrap(), None);
        assert_eq!(safe_entry_path("__MACOSX/._x.flac").unwrap(), None);
        assert_eq!(safe_entry_path(".DS_Store").unwrap(), None);
        for bad in ["../evil.flac", "a/../../evil.flac", "..\\evil.flac", "/etc/passwd", "C:/x.flac"] {
            assert!(safe_entry_path(bad).unwrap_err().message.contains("Unsafe"), "{bad}");
        }
    }

    #[test]
    fn zip_handling() {
        let dir = tempfile::tempdir().unwrap();
        let zip = dir.path().join("magic.zip");
        let flac = dir.path().join("magic.flac");
        std::fs::write(&zip, make_zip(&[("a.txt", b"x")])).unwrap();
        std::fs::write(&flac, [b"fLaC".as_slice(), &[0u8; 10]].concat()).unwrap();
        assert!(is_zip_magic(&read_magic(&zip, 4).unwrap()));
        assert!(!is_zip_magic(&read_magic(&flac, 4).unwrap()));

        let rel = dir.path().join("release.zip");
        std::fs::write(
            &rel,
            make_zip(&[
                ("Bjørk - Début - 01 Human Behaviour.flac", b"one"),
                ("Bjørk - Début - 02 Crying.flac", b"two"),
                ("cover.jpg", b"img"),
                ("extras/", b""),
                ("extras/Booklet – Ünïcode.pdf", b"%PDF-1.4"),
                ("__MACOSX/._cover.jpg", b"junk"),
            ]),
        )
        .unwrap();
        let dest = dir.path().join("out");
        let files = extract_zip(&rel, &dest, &CancelToken::new()).unwrap();
        let mut names: Vec<String> = files.iter().map(|f| f.strip_prefix(&dest).unwrap().to_string_lossy().replace('\\', "/")).collect();
        names.sort();
        assert_eq!(
            names,
            vec!["Bjork - Debut - 01 Human Behaviour.flac", "Bjork - Debut - 02 Crying.flac", "cover.jpg", "extras/Booklet - Unicode.pdf"]
        );
        assert_eq!(std::fs::read_to_string(dest.join("Bjork - Debut - 02 Crying.flac")).unwrap(), "two");

        let evil = dir.path().join("evil.zip");
        std::fs::write(&evil, make_zip(&[("ok.flac", b"fine"), ("../evil.txt", b"pwned")])).unwrap();
        let e = extract_zip(&evil, &dir.path().join("evil-out"), &CancelToken::new()).unwrap_err();
        assert_eq!(e.kind, SourceErrorKind::Parse);
        assert!(e.message.contains("Unsafe path"));
        assert!(!dir.path().join("evil.txt").exists());
        assert!(!dir.path().join("evil-out").join("ok.flac").exists());

        let corrupt = dir.path().join("corrupt.zip");
        std::fs::write(&corrupt, [b"PK\x03\x04".as_slice(), &[0u8; 40]].concat()).unwrap();
        assert_eq!(extract_zip(&corrupt, &dir.path().join("c-out"), &CancelToken::new()).unwrap_err().kind, SourceErrorKind::Parse);
    }

    fn tracks() -> Vec<BcTrack> {
        vec![
            BcTrack { track_id: 1, track_num: 1, title: "Opening & \"Intro\"".into(), artist: None, duration_ms: 0 },
            BcTrack { track_id: 2, track_num: 2, title: "Café Noir".into(), artist: None, duration_ms: 0 },
            BcTrack { track_id: 3, track_num: 3, title: "Closing Theme".into(), artist: None, duration_ms: 0 },
        ]
    }

    fn ids(m: &HashMap<PathBuf, BcTrack>) -> HashMap<String, i64> {
        m.iter().map(|(f, t)| (base_name(f), t.track_id)).collect()
    }

    fn cand(file: &str, no: Option<u32>, title: Option<&str>) -> AudioCandidate {
        AudioCandidate { file: file.into(), tag_track_no: no, tag_title: title.map(str::to_string) }
    }

    fn map(pairs: &[(&str, i64)]) -> HashMap<String, i64> {
        pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect()
    }

    #[test]
    fn track_matching() {
        let t = tracks();
        let m =
            match_tracks(&[cand("/s/A - B - 03 Opening.flac", Some(1), None), cand("/s/A - B - 01 Closing Theme.flac", Some(3), None)], &t);
        assert_eq!(ids(&m), map(&[("A - B - 03 Opening.flac", 1), ("A - B - 01 Closing Theme.flac", 3)]));
        let m = match_tracks(
            &[
                cand("/s/Artist - Album - 02 Cafe Noir.flac", None, None),
                cand("/s/closing.flac", None, Some("Closing Theme (Remastered)")),
                cand("/s/x.flac", None, Some("Opening & Intro")),
            ],
            &t,
        );
        assert_eq!(ids(&m), map(&[("Artist - Album - 02 Cafe Noir.flac", 2), ("closing.flac", 3), ("x.flac", 1)]));
        let m = match_tracks(
            &[
                cand("/s/a.flac", Some(2), None),
                cand("/s/b.flac", Some(2), None),
                cand("/s/zzz.flac", None, Some("Totally Different Song")),
            ],
            &t,
        );
        assert_eq!(ids(&m), map(&[("a.flac", 2)]));
        assert_eq!(ids(&match_tracks(&[cand("/s/whatever.flac", None, None)], &t[..1])), map(&[("whatever.flac", 1)]));
    }

    // ---- encoding backoff over a fake network ----

    const FILE: &str = "https://popplers5.bandcamp.com/download/album?enc=flac&id=1001&sig=abc&sitem_id=9001";

    struct Net {
        at: Arc<Mutex<HashMap<String, Vec<u64>>>>,
        http: Arc<FakeHttp>,
    }

    fn net(clock: Arc<ManualClock>, file_statuses: Vec<u16>, stat_bodies: Vec<String>) -> Net {
        let page = download_page_html(&[
            json!({ "sale_id": 9001, "item_id": 1001, "item_type": "a", "download_type": "a", "tralbum_id": 1001, "title": "T", "artist": "A", "downloads": { "flac": { "url": FILE } } }),
        ]);
        let at: Arc<Mutex<HashMap<String, Vec<u64>>>> = Arc::default();
        let at2 = at.clone();
        let hits = Mutex::new((0usize, 0usize));
        let http = FakeHttp::one(move |c: &Call| {
            at2.lock().entry(c.path().to_string()).or_default().push(clock.now_ms());
            if c.path() == "/download" && c.url.host_str() == Some("bandcamp.com") {
                return Some(with_headers(200, &[("content-type", "text/html")], page.clone()));
            }
            if c.path() == "/statdownload/album" {
                let mut h = hits.lock();
                let body = stat_bodies.get(h.1).cloned().unwrap_or_else(|| stat_jsonp(&json!({ "result": "ok" })));
                h.1 += 1;
                return Some(with_headers(200, &[], body));
            }
            if c.path() == "/download/album" {
                let mut h = hits.lock();
                let status = file_statuses[h.0.min(file_statuses.len() - 1)];
                h.0 += 1;
                if status != 200 {
                    return Some(with_headers(status, &[], "encoding"));
                }
                let range = c.header("range").is_some();
                let body: Vec<u8> = if range { b"f".to_vec() } else { [b"fLaC".as_slice(), &[0u8; 64]].concat() };
                return Some(with_headers(
                    if range { 206 } else { 200 },
                    &[("content-type", "audio/flac"), ("content-disposition", r#"attachment; filename="A - T.flac""#)],
                    body,
                ));
            }
            None
        });
        Net { at, http }
    }

    fn client(http: Arc<FakeHttp>, clock: Arc<ManualClock>) -> BandcampClient {
        BandcampClient::new(http, Arc::new(RateGate::standard(clock.clone())), clock, None, None)
    }

    #[test]
    fn waits_5_10_20_seconds_reporting_waiting() {
        let clock = ManualClock::new(1_000_000);
        let t0 = clock.now_ms();
        let retry = FILE.replace("sig=abc", "sig=retry");
        let n = net(
            clock.clone(),
            vec![503, 503, 200],
            vec![stat_jsonp(&json!({ "result": "err", "retry_url": retry, "errortype": "NotReady" }))],
        );
        let c = client(n.http.clone(), clock.clone());
        let dir = tempfile::tempdir().unwrap();
        let events = Mutex::new(Vec::new());
        let progress = |p: AcquireProgress| events.lock().push(p);
        let cancel = CancelToken::new();
        let mut o =
            DownloadOptions::new(&c, "https://bandcamp.com/download?sitem_id=9001".into(), dir.path(), &cancel, &progress, clock.clone());
        o.sale_item_id = Some(9001);
        let res = download_release(&o).unwrap();
        let rel = |xs: &[u64]| xs.iter().map(|x| ((x - t0) as f64 / 1000.0).round() as u64).collect::<Vec<_>>();
        let at = n.at.lock();
        assert_eq!(rel(&at["/statdownload/album"]), vec![0, 5, 15, 35]);
        assert_eq!(rel(&at["/download/album"]), vec![5, 15, 35, 35]);
        let waits: Vec<String> =
            events.lock().iter().filter(|e| e.phase == AcquirePhase::Waiting).map(|e| e.message.clone().unwrap()).collect();
        assert_eq!(
            waits,
            vec![
                "Bandcamp is preparing the download (retrying in 5 s)",
                "Bandcamp is encoding the FLAC files (retrying in 10 s)",
                "Bandcamp is encoding the FLAC files (retrying in 20 s)",
            ]
        );
        assert_eq!(res.audio.iter().map(|f| base_name(f)).collect::<Vec<_>>(), vec!["A - T.flac"]);
        assert!(std::fs::read_dir(dir.path()).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().ends_with(".part")));
    }

    #[test]
    fn gives_up_after_about_ten_minutes() {
        let clock = ManualClock::new(1_000_000);
        let t0 = clock.now_ms();
        let n = net(clock.clone(), vec![503], vec![]);
        let c = client(n.http.clone(), clock.clone());
        let dir = tempfile::tempdir().unwrap();
        let waits = Mutex::new(Vec::new());
        let progress = |p: AcquireProgress| {
            if p.phase == AcquirePhase::Waiting {
                waits.lock().push(p.message.unwrap());
            }
        };
        let cancel = CancelToken::new();
        let o =
            DownloadOptions::new(&c, "https://bandcamp.com/download?sitem_id=9001".into(), dir.path(), &cancel, &progress, clock.clone());
        let e = download_release(&o).unwrap_err();
        assert_eq!(e.kind, SourceErrorKind::Network);
        assert!(e.message.contains("still preparing"));
        let secs: Vec<u64> =
            waits.lock().iter().map(|m| Regex::new(r"in (\d+) s").unwrap().captures(m).unwrap()[1].parse().unwrap()).collect();
        assert_eq!(secs, vec![5, 10, 20, 40, 80, 120, 120, 120, 85]);
        let elapsed = clock.now_ms() - t0;
        assert!((600_000..605_000).contains(&elapsed));
    }

    #[test]
    fn stops_waiting_when_cancelled() {
        let clock = ManualClock::new(1_000_000);
        let n = net(clock.clone(), vec![503], vec![]);
        let c = client(n.http.clone(), clock.clone());
        let dir = tempfile::tempdir().unwrap();
        let cancel = CancelToken::new();
        let cc = cancel.clone();
        let progress = move |p: AcquireProgress| {
            if p.phase == AcquirePhase::Waiting {
                cc.cancel();
            }
        };
        let o =
            DownloadOptions::new(&c, "https://bandcamp.com/download?sitem_id=9001".into(), dir.path(), &cancel, &progress, clock.clone());
        assert_eq!(download_release(&o).unwrap_err().kind, SourceErrorKind::Cancelled);
    }

    #[test]
    fn reports_missing_flac_and_email_reauth() {
        let clock = ManualClock::new(1_000_000);
        let dir = tempfile::tempdir().unwrap();
        let cancel = CancelToken::new();
        let progress = |_: AcquireProgress| {};
        let no_flac = download_page_html(&[
            json!({ "sale_id": 9001, "item_id": 1001, "downloads": { "mp3-320": { "url": FILE.replace("flac", "mp3-320") } } }),
        ]);
        let http = FakeHttp::one(move |_| Some(with_headers(200, &[("content-type", "text/html")], no_flac.clone())));
        let c = client(http, clock.clone());
        let e = download_release(&DownloadOptions::new(
            &c,
            "https://bandcamp.com/download?x".into(),
            dir.path(),
            &cancel,
            &progress,
            clock.clone(),
        ))
        .unwrap_err();
        assert_eq!(e.kind, SourceErrorKind::Unavailable);
        assert!(e.message.contains("mp3-320"));

        // A reauth page shows the block and offers no downloads at all.
        let reauth =
            download_page_html(&[json!({ "sale_id": 9001, "item_id": 1001, "downloads": {} })]).replace(r#"style="display:none""#, "");
        let http = FakeHttp::one(move |_| Some(with_headers(200, &[("content-type", "text/html")], reauth.clone())));
        let c = client(http, clock.clone());
        let e =
            download_release(&DownloadOptions::new(&c, "https://bandcamp.com/download?x".into(), dir.path(), &cancel, &progress, clock))
                .unwrap_err();
        assert_eq!(e.kind, SourceErrorKind::Auth);
        assert!(e.message.contains("re-confirm"));
    }
}
