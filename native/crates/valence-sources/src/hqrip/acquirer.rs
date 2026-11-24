//! The `hqrip` acquirer: one rip album (highquality.rip or SGFR) = one Google Drive folder → staged
//! files → SourceRelease. The files are already tagged (title, ripper, album, cover); Valence adds
//! the rip marker, the Drive ids and, only where a file lacks them, the album and album artist.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use valence_core::model::{SourceKind, TrackTags};
use valence_core::tags::probe_file;
use valence_import::source::{
    AcquireContext, AcquirePhase, AcquireProgress, AcquireResult, Acquirer, SourceArtwork, SourceError, SourceErrorKind, SourceRelease,
    SourceTrack,
};

use super::drive::{DriveClient, DriveFile};
use super::ipc::HqrCollection;
use super::parse::{COVER_RE, DriveFileKind, drive_file_kind};
use crate::bandcamp::downloader::js_extname;

/// Import-queue job payload (JSON; survives restarts).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HqripPayload {
    pub release_id: String,
    pub collection: HqrCollection,
    pub title: String,
    pub folder_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_number: Option<String>,
}

pub type ListedFn = Arc<dyn Fn(&str, u32, Option<String>) + Send + Sync>;

pub struct HqripAcquirer {
    pub drive: Arc<DriveClient>,
    /// Called once the folder is listed: (release id, track count, cover file id).
    pub on_listed: Option<ListedFn>,
    /// Files downloaded at once within one album.
    pub parallel: usize,
}

fn safe_name(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || (c as u32) < 0x20 { '_' } else { c })
        .collect();
    let chars: Vec<char> = s.chars().collect();
    chars[chars.len().saturating_sub(120)..].iter().collect()
}

fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    // `localeCompare(…, { numeric: true })`: digit runs compare by value, the rest case-insensitively.
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, _) => return std::cmp::Ordering::Less,
            (_, None) => return std::cmp::Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let mut na = String::new();
                while let Some(c) = x.peek().copied().filter(char::is_ascii_digit) {
                    na.push(c);
                    x.next();
                }
                let mut nb = String::new();
                while let Some(d) = y.peek().copied().filter(char::is_ascii_digit) {
                    nb.push(d);
                    y.next();
                }
                let (ta, tb) = (na.trim_start_matches('0'), nb.trim_start_matches('0'));
                let o = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                if o != std::cmp::Ordering::Equal {
                    return o;
                }
            }
            (Some(c), Some(d)) => {
                let o = c.to_lowercase().cmp(d.to_lowercase());
                if o != std::cmp::Ordering::Equal {
                    return o;
                }
                x.next();
                y.next();
            }
        }
    }
}

impl Acquirer for HqripAcquirer {
    fn acquire(&self, payload: &Value, ctx: &AcquireContext) -> AcquireResult<SourceRelease> {
        let p: HqripPayload =
            serde_json::from_value(payload.clone()).map_err(|e| SourceError::new(SourceErrorKind::Parse, format!("Bad rip job: {e}")))?;
        Ok(self.run(&p, ctx)?)
    }
}

impl HqripAcquirer {
    pub fn run(&self, payload: &HqripPayload, ctx: &AcquireContext) -> Result<SourceRelease, SourceError> {
        ctx.progress(AcquireProgress::new(AcquirePhase::Resolving).message("Listing the Google Drive folder"));
        let (_, files) = self.drive.list_tree(&payload.folder_id, &ctx.cancel, 3)?;
        let mut audio: Vec<&DriveFile> = files.iter().filter(|f| drive_file_kind(&f.entry.name) == DriveFileKind::Audio).collect();
        audio.sort_by(|a, b| natural_cmp(&a.path, &b.path));
        if audio.is_empty() {
            return Err(SourceError::new(SourceErrorKind::Unavailable, "This Google Drive folder has no audio files"));
        }
        let images: Vec<&DriveFile> = files.iter().filter(|f| drive_file_kind(&f.entry.name) == DriveFileKind::Image).collect();
        let cover = images.iter().find(|f| COVER_RE.is_match(&f.path)).copied();
        let extras: Vec<&DriveFile> = files
            .iter()
            .filter(|f| {
                let k = drive_file_kind(&f.entry.name);
                k == DriveFileKind::Extra || (k == DriveFileKind::Image && cover.is_none_or(|c| c.entry.id != f.entry.id))
            })
            .collect();
        if let Some(cb) = &self.on_listed {
            cb(&payload.release_id, audio.len() as u32, cover.map(|c| c.entry.id.clone()));
        }

        // Staged under index names: Drive names can hold characters Windows paths can't.
        let stage = &ctx.staging_dir;
        let mut all: Vec<(&DriveFile, PathBuf)> = audio
            .iter()
            .enumerate()
            .map(|(i, f)| (*f, stage.join(format!("{:03}{}", i + 1, js_extname(&f.entry.name).to_lowercase()))))
            .collect();
        if let Some(c) = cover {
            all.push((c, stage.join(format!("cover{}", js_extname(&c.entry.name).to_lowercase()))));
        }
        all.extend(
            extras.iter().enumerate().map(|(i, f)| (*f, stage.join("extras").join(format!("{:02}-{}", i + 1, safe_name(&f.entry.name))))),
        );

        let total = all.len();
        let done = AtomicUsize::new(0);
        let skipped: Mutex<Vec<usize>> = Mutex::new(Vec::new());
        let failure: Mutex<Option<SourceError>> = Mutex::new(None);
        let next = AtomicUsize::new(0);
        let report = |partial: f64| {
            let d = done.load(Ordering::SeqCst);
            ctx.progress(
                AcquireProgress::new(AcquirePhase::Downloading)
                    .fraction((d as f64 + partial) / total as f64)
                    .message(format!("Downloading {} of {total} from Google Drive", (d + 1).min(total))),
            );
        };
        report(0.0);
        std::thread::scope(|s| {
            for _ in 0..self.parallel.max(1) {
                s.spawn(|| {
                    loop {
                        if failure.lock().is_some() {
                            return;
                        }
                        let i = next.fetch_add(1, Ordering::SeqCst);
                        let Some((f, dest)) = all.get(i) else { return };
                        let r = self.drive.download(&f.entry.id, dest, &ctx.cancel, &mut |got, t| {
                            if t > 0 {
                                report((got as f64 / t as f64).min(0.99));
                            }
                        });
                        if let Err(e) = r {
                            // A missing booklet or picture shouldn't sink the album.
                            let fatal = drive_file_kind(&f.entry.name) == DriveFileKind::Audio
                                || matches!(e.kind, SourceErrorKind::Cancelled | SourceErrorKind::Abuse | SourceErrorKind::RateLimit);
                            if fatal {
                                failure.lock().get_or_insert(e);
                                return;
                            }
                            tracing::warn!("hqrip: skipped {}: {}", f.path, e.message);
                            skipped.lock().push(i);
                        }
                        done.fetch_add(1, Ordering::SeqCst);
                        report(0.0);
                    }
                });
            }
        });
        if let Some(e) = failure.into_inner() {
            return Err(e);
        }
        ctx.check()?;
        let skipped = skipped.into_inner();

        ctx.progress(AcquireProgress::new(AcquirePhase::Processing).message("Reading tags"));
        let first = probe_file(&all[0].1, false).ok();
        let mut album_tags = TrackTags {
            hq_rip: Some(payload.collection.as_str().to_string()),
            hqr_release: Some(payload.release_id.clone()),
            catalognumber: payload.catalog_number.clone(),
            ..Default::default()
        };
        if first.as_ref().and_then(|p| p.tags.album.as_ref()).is_none() {
            album_tags.album = Some(payload.title.clone());
        }
        if first.as_ref().and_then(|p| p.tags.albumartist.as_ref()).is_none() {
            album_tags.albumartist =
                Some(if payload.collection == HqrCollection::Sgfr { "SiIvaGunner Fusion Records" } else { "SiIvaGunner" }.to_string());
        }
        let n_audio = audio.len();
        let cover_dest = cover.map(|_| all[n_audio].1.clone()).filter(|_| !skipped.contains(&n_audio));
        let extras_from = n_audio + usize::from(cover.is_some());
        let tracks = all[..n_audio]
            .iter()
            .map(|(f, dest)| SourceTrack {
                file: dest.clone(),
                tags: TrackTags { gdrive_file_id: Some(f.entry.id.clone()), ..Default::default() },
                duration_ms: None,
                raw: json!({ "driveName": f.path }),
            })
            .collect();
        let short = if payload.collection == HqrCollection::Sgfr { "SGFR" } else { "SiIvaGunner" };
        Ok(SourceRelease {
            source: SourceKind::Hqrip,
            release_keys: vec![payload.release_id.clone()],
            album_tags,
            tracks,
            artwork: cover_dest.map(|f| SourceArtwork { file: Some(f), url: None, fallback_urls: vec![] }),
            extras: all.iter().enumerate().skip(extras_from).filter(|(i, _)| !skipped.contains(i)).map(|(_, (_, d))| d.clone()).collect(),
            raw: json!({ "releaseId": payload.release_id, "folderId": payload.folder_id }),
            title: format!("{short} · {}", payload.title),
            skip_lookups: true,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_order_and_safe_names() {
        let mut v = vec!["10 b.flac", "2 a.flac", "Disc 2/01.flac", "1 c.flac"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, vec!["1 c.flac", "2 a.flac", "10 b.flac", "Disc 2/01.flac"]);
        assert_eq!(safe_name("a:b?.pdf"), "a_b_.pdf");
    }
}
