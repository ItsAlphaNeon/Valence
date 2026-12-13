//! The `youtube` acquirer: one SiIvaGunner upload → best audio stream (Opus or AAC, kept as-is) →
//! SourceRelease in its season album. The track number is provisional; the service renumbers the
//! season by upload time once the import is done.

use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use valence_core::model::{SourceKind, TrackTags};
use valence_import::source::{
    AcquireContext, AcquirePhase, AcquireProgress, AcquireResult, Acquirer, SourceArtwork, SourceError, SourceErrorKind, SourceRelease,
    SourceTrack,
};

use super::ipc::SeasonDef;
use super::metadata::{SIIVAGUNNER_CHANNEL_ID, YtInfo, game_from_title, parse_description, uploaded_at};
use super::seasons::{season_album, season_for};
use super::ytdlp::{RunOptions, YtDlpRunner, download_fraction, yt_dlp_error};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct YoutubePayload {
    pub video_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

pub type SeasonsFn = Arc<dyn Fn() -> Vec<SeasonDef> + Send + Sync>;
/// Cover image file for a season (the user's, or a generated placeholder written to the dir).
pub type CoverFn = Arc<dyn Fn(&SeasonDef, &Path) -> Result<PathBuf, String> + Send + Sync>;
/// Provisional position in the season album: tracks already there that went up earlier, plus one.
pub type PositionFn = Arc<dyn Fn(&str, &str) -> (u32, u32) + Send + Sync>;
pub type SkipFn = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;
pub type AfterDoneFn = Arc<dyn Fn(&str) + Send + Sync>;

pub struct YoutubeAcquirer {
    pub ytdlp: Arc<dyn YtDlpRunner>,
    pub seasons: SeasonsFn,
    pub cover_for: CoverFn,
    pub position_for: PositionFn,
    /// Why a queued video needs no download any more (already here, or arriving from another device).
    pub skip_reason: Option<SkipFn>,
    /// Called with the season album after a successful import (to renumber it).
    pub after_done: Option<AfterDoneFn>,
}

static AUDIO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.(opus|m4a|webm|ogg|mp3|aac)$").expect("static regex"));

fn video_id(payload: &Value) -> Result<String, SourceError> {
    payload
        .get("videoId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .ok_or_else(|| SourceError::new(SourceErrorKind::Parse, "YouTube job without a video id"))
}

impl Acquirer for YoutubeAcquirer {
    fn acquire(&self, payload: &Value, ctx: &AcquireContext) -> AcquireResult<SourceRelease> {
        Ok(self.run(&video_id(payload)?, ctx)?)
    }

    fn skip_reason(&self, payload: &Value) -> Option<String> {
        let id = video_id(payload).ok()?;
        self.skip_reason.as_ref().and_then(|f| f(&id))
    }

    fn after_done(&self, _payload: &Value, release: &SourceRelease) {
        if let (Some(f), Some(album)) = (&self.after_done, release.tracks.first().and_then(|t| t.tags.album.as_deref())) {
            f(album);
        }
    }
}

impl YoutubeAcquirer {
    pub fn run(&self, video_id: &str, ctx: &AcquireContext) -> Result<SourceRelease, SourceError> {
        let url = format!(
            "https://www.youtube.com/watch?v={}",
            percent_encoding::utf8_percent_encode(video_id, percent_encoding::NON_ALPHANUMERIC)
        );
        ctx.progress(AcquireProgress::new(AcquirePhase::Resolving).message("Asking YouTube for the best audio stream"));
        let out = ctx.staging_dir.join("%(id)s.%(ext)s").to_string_lossy().into_owned();
        let args: Vec<String> = [
            "-f",
            "bestaudio/best",
            "-x",
            "--no-playlist",
            "--newline",
            "--write-info-json",
            "--no-write-thumbnail",
            "--no-mtime",
            "-o",
            &out,
            &url,
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let on_line = |line: &str| {
            if let Some(f) = download_fraction(line) {
                ctx.progress(
                    AcquireProgress::new(AcquirePhase::Downloading)
                        .fraction(f)
                        .message(format!("Downloading from YouTube · {}%", (f * 100.0).round())),
                );
            }
        };
        let r = self.ytdlp.run(&args, RunOptions { cancel: Some(&ctx.cancel), on_line: Some(&on_line), timeout: None })?;
        if r.code != 0 {
            return Err(yt_dlp_error(&r.stderr, "YouTube download failed"));
        }

        let files: Vec<String> = std::fs::read_dir(&ctx.staging_dir)
            .map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
            .unwrap_or_default();
        let audio = files.iter().find(|f| AUDIO.is_match(f) && f.starts_with(video_id));
        let info_file = files.iter().find(|f| f.ends_with(".info.json"));
        let (Some(audio), Some(info_file)) = (audio, info_file) else {
            return Err(SourceError::new(SourceErrorKind::Parse, "yt-dlp finished but left no audio file"));
        };
        let info: YtInfo = std::fs::read_to_string(ctx.staging_dir.join(info_file))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .ok_or_else(|| SourceError::new(SourceErrorKind::Parse, "yt-dlp wrote an unreadable info file"))?;
        if let Some(ch) = info.channel_id.as_deref().filter(|c| !c.is_empty() && *c != SIIVAGUNNER_CHANNEL_ID) {
            return Err(SourceError::new(
                SourceErrorKind::Unavailable,
                format!("Not a SiIvaGunner upload ({})", info.channel.clone().unwrap_or_else(|| ch.to_string())),
            ));
        }

        let uploaded = uploaded_at(&info).unwrap_or_else(|| chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string());
        let season = season_for(&uploaded, &(self.seasons)());
        let album = season_album(&season.name);
        let desc = parse_description(info.description.as_deref());
        let (track, total) = (self.position_for)(&album, &uploaded);
        let id = if info.id.is_empty() { video_id.to_string() } else { info.id.clone() };
        let tags = TrackTags {
            title: Some(info.title.clone()),
            artist: Some("SiIvaGunner".into()),
            albumartist: Some("SiIvaGunner".into()),
            album: Some(album.clone()),
            date: Some(uploaded.chars().take(10).collect()),
            tracknumber: Some(track),
            totaltracks: Some(total),
            composer: desc.composer.clone(),
            rip_game: game_from_title(&info.title, desc.music.as_deref()),
            rip_platform: desc.platform.clone(),
            comment: Some(info.webpage_url.clone().unwrap_or_else(|| url.clone())),
            hq_rip: Some("YouTube".into()),
            hqr_release: Some(format!("youtube:{}", season.key)),
            youtube_video_id: Some(id),
            youtube_uploaded: Some(uploaded.clone()),
            ..Default::default()
        };
        ctx.progress(AcquireProgress::new(AcquirePhase::Processing).message(format!("Filing into {}", season.name)));
        let cover = (self.cover_for)(&season, &ctx.staging_dir)
            .map_err(|e| SourceError::new(SourceErrorKind::Parse, format!("Season cover: {e}")))?;
        Ok(SourceRelease {
            source: SourceKind::Youtube,
            release_keys: vec![format!("youtube:{video_id}")],
            album_tags: TrackTags::default(),
            tracks: vec![SourceTrack {
                file: ctx.staging_dir.join(audio),
                tags,
                duration_ms: info.duration.map(|d| (d * 1000.0) as u64),
                raw: json!({ "info": { "id": info.id, "title": info.title, "uploaded": uploaded } }),
            }],
            artwork: Some(SourceArtwork { file: Some(cover), url: None, fallback_urls: vec![] }),
            extras: vec![],
            raw: Value::Null,
            title: format!("YouTube · {}", info.title),
            skip_lookups: true,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::youtube::seasons::default_seasons;
    use crate::youtube::testdata::fx;
    use crate::youtube::ytdlp::RunResult;
    use parking_lot::Mutex;
    use valence_import::source::CancelToken;

    struct FakeYt {
        runs: Mutex<Vec<Vec<String>>>,
        info: String,
        name: &'static str,
    }

    impl YtDlpRunner for FakeYt {
        fn run(&self, args: &[String], opts: RunOptions<'_>) -> Result<RunResult, SourceError> {
            self.runs.lock().push(args.to_vec());
            let o = &args[args.iter().position(|a| a == "-o").unwrap() + 1];
            let dir = PathBuf::from(o.replace("%(id)s.%(ext)s", ""));
            std::fs::write(dir.join(format!("{}.opus", self.name)), b"OggS").unwrap();
            std::fs::write(dir.join(format!("{}.info.json", self.name)), &self.info).unwrap();
            if let Some(cb) = opts.on_line {
                cb("[download] 100.0% of 267.51KiB");
            }
            Ok(RunResult { code: 0, ..Default::default() })
        }
        fn current_version(&self) -> Option<String> {
            None
        }
    }

    fn acquirer(yt: Arc<FakeYt>, covers: Arc<Mutex<Vec<String>>>) -> YoutubeAcquirer {
        YoutubeAcquirer {
            ytdlp: yt,
            seasons: Arc::new(default_seasons),
            cover_for: Arc::new(move |s, dir| {
                covers.lock().push(s.key.clone());
                Ok(dir.join("cover.jpg"))
            }),
            position_for: Arc::new(|album, _| if album == "SiIvaGunner: Season X" { (4, 9) } else { (1, 1) }),
            skip_reason: None,
            after_done: None,
        }
    }

    #[test]
    fn files_into_the_season_album_with_rip_tags() {
        let yt = Arc::new(FakeYt { runs: Mutex::new(vec![]), info: fx("video-info.json"), name: "hj5YJf94QdQ" });
        let covers: Arc<Mutex<Vec<String>>> = Arc::default();
        let dir = tempfile::tempdir().unwrap();
        let ctx = AcquireContext { staging_dir: dir.path().to_path_buf(), progress: Arc::new(|_| {}), cancel: CancelToken::new() };
        let rel = acquirer(yt.clone(), covers.clone()).run("hj5YJf94QdQ", &ctx).unwrap();
        let args = &yt.runs.lock()[0];
        for a in ["-f", "bestaudio/best", "-x", "--no-playlist", "https://www.youtube.com/watch?v=hj5YJf94QdQ"] {
            assert!(args.iter().any(|x| x == a), "{a}");
        }
        assert_eq!(*covers.lock(), vec!["sx"]);
        assert_eq!(rel.source, SourceKind::Youtube);
        assert_eq!(rel.release_keys, vec!["youtube:hj5YJf94QdQ"]);
        assert!(rel.skip_lookups);
        let t = &rel.tracks[0].tags;
        let info: YtInfo = serde_json::from_str(&fx("video-info.json")).unwrap();
        assert_eq!(t.title.as_deref(), Some(info.title.as_str()));
        assert_eq!(
            (t.artist.as_deref(), t.albumartist.as_deref(), t.album.as_deref()),
            (Some("SiIvaGunner"), Some("SiIvaGunner"), Some("SiIvaGunner: Season X"))
        );
        assert_eq!((t.date.as_deref(), t.tracknumber, t.totaltracks), (Some("2026-11-03"), Some(4), Some(9)));
        assert_eq!(t.composer.as_deref(), Some("Noriyuki Iwadare"));
        assert_eq!(t.rip_game.as_deref(), Some("Phoenix Wright: Ace Attorney - Dual Destinies"));
        assert_eq!(t.rip_platform.as_deref(), Some("Nintendo 3DS"));
        assert_eq!(t.hq_rip.as_deref(), Some("YouTube"));
        assert_eq!(t.youtube_video_id.as_deref(), Some("hj5YJf94QdQ"));
        assert_eq!(t.youtube_uploaded.as_deref(), Some("2026-11-03T16:00:39.000Z"));
    }

    #[test]
    fn refuses_other_channels() {
        let mut info: Value = serde_json::from_str(&fx("video-info.json")).unwrap();
        info["id"] = "x1".into();
        info["channel_id"] = "UCsomeoneelse".into();
        info["channel"] = "Someone".into();
        let yt = Arc::new(FakeYt { runs: Mutex::new(vec![]), info: info.to_string(), name: "x1" });
        let dir = tempfile::tempdir().unwrap();
        let ctx = AcquireContext { staging_dir: dir.path().to_path_buf(), progress: Arc::new(|_| {}), cancel: CancelToken::new() };
        assert_eq!(acquirer(yt, Arc::default()).run("x1", &ctx).unwrap_err().kind, SourceErrorKind::Unavailable);
    }
}
