//! Import-queue acquirer for TIDAL jobs: resolves the album, downloads the wanted tracks one at a
//! time with pacing, and returns a SourceRelease. Unavailable/DRM tracks are skipped (noted in
//! `raw.skipped`) unless nothing at all could be fetched.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use valence_import::source::{
    AcquireContext, AcquirePhase, AcquireProgress, AcquireResult, Acquirer, SourceError, SourceErrorKind, SourceRelease,
};

use super::api::TidalApi;
use super::downloader::{DownloadOptions, DownloadPhase, download_stream};
use super::manifest::decode_manifest;
use super::mapper::{AcquiredTrack, AudioFacts, SkippedTrack, map_release, source_quality, to_badge_query_track};
use super::pacing::{Pacer, WaitReason};
use super::types::{TidalAlbum, TidalPlaybackInfo, TidalTrack};
use crate::context::LibraryHandle;
use crate::http::Http;

/// Queue payload (JSON; survives restarts).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum TidalJob {
    Album {
        id: String,
        #[serde(default, rename = "onlyMissing")]
        only_missing: bool,
    },
    Track {
        id: String,
    },
}

pub fn parse_job(payload: &Value) -> Result<TidalJob, SourceError> {
    let id = match payload.get("id") {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    };
    if id.is_empty() {
        return Err(SourceError::new(SourceErrorKind::Parse, "TIDAL job without id"));
    }
    match payload.get("kind").and_then(Value::as_str) {
        Some("album") => Ok(TidalJob::Album { id, only_missing: payload.get("onlyMissing").and_then(Value::as_bool).unwrap_or(false) }),
        Some("track") => Ok(TidalJob::Track { id }),
        other => Err(SourceError::new(SourceErrorKind::Parse, format!("Unknown TIDAL job kind: {}", other.unwrap_or("undefined")))),
    }
}

pub struct TidalAcquirer {
    pub api: Arc<TidalApi>,
    /// Media transport (CDN URLs need no auth).
    pub http: Http,
    pub pacer: Arc<Pacer>,
    pub library: LibraryHandle,
    pub quality: String,
}

impl Acquirer for TidalAcquirer {
    fn acquire(&self, payload: &Value, ctx: &AcquireContext) -> AcquireResult<SourceRelease> {
        Ok(self.run(&parse_job(payload)?, ctx)?)
    }
}

fn label(t: &TidalTrack) -> String {
    if t.track_number != 0 { format!("{}. {}", t.track_number, t.title) } else { t.title.clone() }
}

fn fatal(e: &SourceError) -> bool {
    matches!(e.kind, SourceErrorKind::Auth | SourceErrorKind::Abuse | SourceErrorKind::Cancelled)
}

impl TidalAcquirer {
    pub fn run(&self, job: &TidalJob, ctx: &AcquireContext) -> Result<SourceRelease, SourceError> {
        let api = &self.api;
        let cancel = &ctx.cancel;
        let (kind, job_id) = match job {
            TidalJob::Album { id, .. } => ("album", id),
            TidalJob::Track { id } => ("track", id),
        };
        ctx.progress(AcquireProgress::new(AcquirePhase::Resolving).message(format!("Resolving TIDAL {kind} {job_id}")));

        let (album, album_tracks, wanted): (TidalAlbum, Vec<TidalTrack>, Vec<TidalTrack>) = match job {
            TidalJob::Album { id, only_missing } => {
                let album = api.album(id, cancel)?;
                let tracks = api.album_tracks(id, cancel)?;
                let mut wanted = tracks.clone();
                if *only_missing && !wanted.is_empty() {
                    let have = self
                        .library
                        .match_tracks(&wanted.iter().map(|t| to_badge_query_track(t, Some((&album).into()))).collect::<Vec<_>>());
                    wanted = wanted.into_iter().zip(have).filter(|(_, h)| !h).map(|(t, _)| t).collect();
                    if wanted.is_empty() {
                        return Err(SourceError::new(SourceErrorKind::Unavailable, "Every track of this album is already in the library"));
                    }
                }
                (album, tracks, wanted)
            }
            TidalJob::Track { id } => {
                let track = api.track(id, cancel)?;
                let album_id = track
                    .album
                    .as_ref()
                    .map(|a| a.id)
                    .filter(|i| *i != 0)
                    .ok_or_else(|| SourceError::new(SourceErrorKind::Parse, format!("TIDAL track {id} has no album")))?
                    .to_string();
                let album = api.album(&album_id, cancel)?;
                // The full listing gives per-disc totals; tolerate its failure.
                let tracks = match api.album_tracks(&album_id, cancel) {
                    Ok(t) => t,
                    Err(e) if fatal(&e) => return Err(e),
                    Err(e) => {
                        tracing::warn!("TIDAL album {album_id} track listing failed: {}", e.message);
                        vec![track.clone()]
                    }
                };
                let w = tracks.iter().find(|t| t.id == track.id).cloned().unwrap_or(track);
                (album, tracks, vec![w])
            }
        };
        if wanted.is_empty() {
            return Err(SourceError::new(SourceErrorKind::Unavailable, format!("TIDAL album {} has no tracks", album.id)));
        }

        let mut acquired = Vec::new();
        let mut skipped: Vec<SkippedTrack> = Vec::new();
        let total = wanted.len();
        for (i, t) in wanted.iter().enumerate() {
            cancel.check()?;
            if !t.streamable() {
                skipped.push(SkippedTrack {
                    id: t.id.to_string(),
                    title: t.title.clone(),
                    reason: "unavailable".into(),
                    message: "Not streamable in this region/account".into(),
                });
                continue;
            }
            let frac = i as f64 / total as f64;
            self.pacer.wait(cancel, |ms, reason| {
                let secs = (ms as f64 / 1000.0).round();
                let msg = if reason == WaitReason::Break { format!("Taking a {secs} s break") } else { format!("Next track in {secs} s") };
                ctx.progress(AcquireProgress::new(AcquirePhase::Waiting).message(msg).track(i, total).fraction(frac));
            })?;
            ctx.progress(AcquireProgress::new(AcquirePhase::Downloading).message(label(t)).track(i, total).fraction(frac));
            let r = self.fetch_track(t, i, total, ctx);
            self.pacer.done();
            match r {
                Ok(a) => acquired.push(a),
                Err(e) if matches!(e.kind, SourceErrorKind::Unavailable | SourceErrorKind::Drm) => {
                    let reason = if e.kind == SourceErrorKind::Drm { "drm" } else { "unavailable" };
                    tracing::warn!("TIDAL track {} skipped ({reason}): {}", t.id, e.message);
                    skipped.push(SkippedTrack { id: t.id.to_string(), title: t.title.clone(), reason: reason.into(), message: e.message });
                }
                Err(e) => return Err(e),
            }
        }

        if acquired.is_empty() {
            let kind = if !skipped.is_empty() && skipped.iter().all(|s| s.reason == "drm") {
                SourceErrorKind::Drm
            } else {
                SourceErrorKind::Unavailable
            };
            let detail: Vec<String> = skipped.iter().map(|s| format!("{}: {}", s.title, s.message)).collect();
            return Err(SourceError::new(kind, format!("No track could be downloaded ({})", detail.join("; "))));
        }
        let mut done = AcquireProgress::new(AcquirePhase::Done).fraction(1.0);
        done.track_count = Some(total);
        if !skipped.is_empty() {
            done = done.message(format!("{} track(s) skipped", skipped.len()));
        }
        ctx.progress(done);
        let track_id = match job {
            TidalJob::Track { id } => Some(id.as_str()),
            _ => None,
        };
        Ok(map_release(&album, &album_tracks, &acquired, &skipped, track_id))
    }

    fn fetch_track(&self, t: &TidalTrack, i: usize, total: usize, ctx: &AcquireContext) -> Result<AcquiredTrack, SourceError> {
        let id = t.id.to_string();
        let info = self.api.playback_info(&id, &self.quality, &ctx.cancel)?;
        let manifest = decode_manifest(&info.manifest_mime_type, &info.manifest)?;
        let lyrics = match self.api.lyrics(&id, &ctx.cancel) {
            Ok(l) => l,
            Err(e) if fatal(&e) => return Err(e),
            Err(_) => None,
        };
        let lbl = label(t);
        let progress = |f: f64, phase: DownloadPhase| {
            let p = if phase == DownloadPhase::Processing { AcquirePhase::Processing } else { AcquirePhase::Downloading };
            ctx.progress(AcquireProgress::new(p).message(lbl.clone()).track(i, total).fraction((i as f64 + f) / total as f64));
        };
        let audio = download_stream(
            &manifest,
            &DownloadOptions {
                dir: &ctx.staging_dir,
                base_name: &format!("t{:03}-{}", i + 1, t.id),
                http: &self.http,
                cancel: &ctx.cancel,
                on_progress: &progress,
                parallel: 4,
                segment_attempts: 3,
            },
        )?;
        let facts = AudioFacts {
            lossless: audio.lossless,
            codec: Some(audio.codec.clone()),
            bit_depth: audio.bit_depth,
            sample_rate: audio.sample_rate,
            bitrate_kbps: audio.bitrate_kbps,
        };
        let quality = source_quality(info.audio_quality.as_deref(), info.bit_depth, info.sample_rate, Some(&facts));
        let playback = TidalPlaybackInfo { manifest: String::new(), ..info };
        Ok(AcquiredTrack { track: t.clone(), file: audio.file, quality, lyrics, playback: Some(playback) })
    }
}
