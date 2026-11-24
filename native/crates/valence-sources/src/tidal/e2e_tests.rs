//! End-to-end acquire over a fake network serving real ffmpeg-made audio: BTS FLAC, a DASH FLAC
//! stream, BTS AAC, and a DRM track that must be skipped. Skipped when ffmpeg isn't installed.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use parking_lot::Mutex;
use serde_json::Value;
use valence_core::media::ffmpeg::{FfmpegOptions, args, ffmpeg_or_throw, pcm_md5};
use valence_import::source::{AcquireContext, AcquirePhase, AcquireProgress, CancelToken, SourceError, SourceErrorKind};

use super::acquirer::{TidalAcquirer, TidalJob};
use super::api::TidalApi;
use super::client::{AuthProvider, TidalClient, TidalClientDeps};
use super::config::TidalConfig;
use super::pacing::{Pacer, PacerOptions};
use super::testdata::fixture;
use crate::clock::manual::ManualClock;
use crate::context::fake::FakeLibrary;
use crate::http::fake::{Call, FakeHttp, json, with_headers};

const ORIGIN: &str = "http://media.test";

struct A;
impl AuthProvider for A {
    fn access_token(&self) -> Result<String, SourceError> {
        Ok("local-token".into())
    }
    fn refresh(&self, _: Option<&str>) -> Result<String, SourceError> {
        Ok("local-token".into())
    }
    fn session(&self) -> Option<(String, String)> {
        Some(("42".into(), "US".into()))
    }
}

fn ff(list: &[&str]) {
    ffmpeg_or_throw(&args(list), &FfmpegOptions::default()).expect("ffmpeg");
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

struct Env {
    _dir: tempfile::TempDir,
    root: PathBuf,
    src: PathBuf,
    mpd: String,
}

fn setup() -> Option<Env> {
    valence_core::platform::binaries::ffmpeg_path()?;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let src = root.join("src");
    let dash = root.join("dash");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dash).unwrap();
    let sine = |f: u32, secs: u32| format!("sine=frequency={f}:duration={secs}");
    let flac = |f: u32, secs: u32, out: &Path| {
        ff(&["-y", "-f", "lavfi", "-i", &sine(f, secs), "-ac", "2", "-ar", "44100", "-sample_fmt", "s16", "-c:a", "flac", &s(out)]);
    };
    flac(440, 3, &src.join("t1.flac"));
    flac(660, 4, &src.join("t2.flac"));
    ff(&["-y", "-f", "lavfi", "-i", &sine(550, 2), "-ac", "2", "-c:a", "aac", "-b:a", "128k", &s(&src.join("t3.m4a"))]);
    // The dash muxer derives the segment directory by splitting on '/'.
    let mpd_path = s(&dash.join("out.mpd")).replace('\\', "/");
    ff(&[
        "-y",
        "-i",
        &s(&src.join("t2.flac")),
        "-c:a",
        "flac",
        "-f",
        "dash",
        "-use_template",
        "1",
        "-use_timeline",
        "1",
        "-seg_duration",
        "1",
        &mpd_path,
    ]);
    let raw = std::fs::read_to_string(dash.join("out.mpd")).unwrap();
    let re = regex::Regex::new(r#"\b(initialization|media)="([^"]+)""#).unwrap();
    let mpd = re.replace_all(&raw, |c: &regex::Captures| format!(r#"{}="{ORIGIN}/dash/{}""#, &c[1], &c[2])).into_owned();
    Some(Env { _dir: dir, root, src, mpd })
}

fn point_at_server(name: &str) -> Value {
    let mut info = fixture(name);
    let m = String::from_utf8(B64.decode(info["manifest"].as_str().unwrap()).unwrap()).unwrap().replace("__SERVER__", ORIGIN);
    info["manifest"] = B64.encode(m).into();
    info
}

fn server(env: &Env) -> Arc<FakeHttp> {
    let album = fixture("album-multidisc.json");
    let tracks = fixture("album-multidisc-tracks.json");
    let mut dash_info = fixture("playbackinfo-dash.json");
    dash_info["manifest"] = B64.encode(&env.mpd).into();
    let root = env.root.clone();
    FakeHttp::one(move |c: &Call| {
        let p = c.path().to_string();
        let not_found = || json(404, &serde_json::json!({ "status": 404, "subStatus": 2001, "userMessage": "Not found" }));
        if p == "/v1/albums/100" {
            return Some(json(200, &album));
        }
        if p == "/v1/albums/100/tracks" {
            return Some(json(200, &tracks));
        }
        if let Some(rest) = p.strip_prefix("/v1/tracks/") {
            let mut parts = rest.split('/');
            let id = parts.next().unwrap_or("");
            return Some(match parts.next() {
                None => tracks["items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|t| t["id"].as_i64().map(|n| n.to_string()).as_deref() == Some(id))
                    .map(|t| json(200, t))
                    .unwrap_or_else(not_found),
                Some("playbackinfopostpaywall") => match id {
                    "1001" => json(200, &point_at_server("playbackinfo-bts-flac.json")),
                    "1002" => json(200, &dash_info),
                    "1003" => json(200, &point_at_server("playbackinfo-bts-aac.json")),
                    "1004" => json(200, &point_at_server("playbackinfo-bts-drm.json")),
                    _ => not_found(),
                },
                Some("lyrics") if id == "1001" => json(200, &fixture("lyrics.json")),
                _ => not_found(),
            });
        }
        let file = if let Some(n) = p.strip_prefix("/media/") {
            root.join("src").join(n)
        } else if let Some(n) = p.strip_prefix("/dash/") {
            root.join("dash").join(n)
        } else {
            return Some(not_found());
        };
        Some(match std::fs::read(&file) {
            Ok(b) => with_headers(200, &[("content-type", "application/octet-stream"), ("content-length", &b.len().to_string())], b),
            Err(_) => not_found(),
        })
    })
}

fn acquirer(http: Arc<FakeHttp>, in_library: impl Fn(&str) -> bool + Send + Sync + 'static) -> TidalAcquirer {
    let cfg = TidalConfig { api_v1: format!("{ORIGIN}/v1"), api_v2: format!("{ORIGIN}/v2"), ..Default::default() };
    let clock = ManualClock::new(0);
    let client = Arc::new(TidalClient::new(TidalClientDeps {
        cfg,
        auth: Arc::new(A),
        http: http.clone(),
        clock: clock.clone(),
        cache_ttl_ms: 0,
        on_abuse: None,
    }));
    TidalAcquirer {
        api: Arc::new(TidalApi::new(client, Arc::new(|| Some("42".into())))),
        http,
        pacer: Arc::new(Pacer::new(clock, PacerOptions::default())),
        library: Arc::new(FakeLibrary::new(move |q| in_library(q.tidal_track_id.as_deref().unwrap_or("")))),
        quality: "LOSSLESS".into(),
    }
}

type Events = Arc<Mutex<Vec<AcquireProgress>>>;

fn ctx(dir: &Path, events: Events) -> AcquireContext {
    std::fs::create_dir_all(dir).unwrap();
    AcquireContext { staging_dir: dir.to_path_buf(), progress: Arc::new(move |p| events.lock().push(p)), cancel: CancelToken::new() }
}

fn no_src_left(dir: &Path) -> bool {
    std::fs::read_dir(dir).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().contains(".src."))
}

#[test]
fn acquires_an_album_verifies_flac_remuxes_aac_and_skips_drm() {
    let Some(env) = setup() else { return };
    let http = server(&env);
    let events: Events = Arc::default();
    let staging = env.root.join("staging").join("album");
    let rel = acquirer(http.clone(), |_| false)
        .run(&TidalJob::Album { id: "100".into(), only_missing: false }, &ctx(&staging, events.clone()))
        .unwrap();
    assert_eq!(rel.release_keys, vec!["tidal:album:100", "upc:0123456789012"]);
    assert_eq!(rel.tracks.iter().map(|t| t.tags.tidal_track_id.clone().unwrap()).collect::<Vec<_>>(), vec!["1001", "1002", "1003"]);
    let (t1, t2, t3) = (&rel.tracks[0], &rel.tracks[1], &rel.tracks[2]);
    assert!(s(&t1.file).ends_with(".flac") && s(&t2.file).ends_with(".flac") && s(&t3.file).ends_with(".m4a"));
    for t in &rel.tracks {
        assert!(t.file.file_name().unwrap().to_string_lossy().chars().all(|c| ('!'..='~').contains(&c)));
    }
    assert_eq!(pcm_md5(&t1.file).unwrap(), pcm_md5(&env.src.join("t1.flac")).unwrap());
    assert_eq!(pcm_md5(&t2.file).unwrap(), pcm_md5(&env.src.join("t2.flac")).unwrap());
    assert_eq!(pcm_md5(&t3.file).unwrap(), pcm_md5(&env.src.join("t3.m4a")).unwrap());
    assert_eq!(t1.tags.source_quality.as_deref(), Some("lossless:16:44100"));
    assert_eq!((t1.tags.key.as_deref(), t1.tags.totaltracks, t1.tags.totaldiscs), (Some("Am"), Some(3), Some(2)));
    assert!(t1.tags.lyrics.as_deref().unwrap().contains("[00:01.00]"));
    assert_eq!(t2.tags.title.as_deref(), Some("Second Song (Club Mix)"));
    assert_eq!(t2.tags.source_quality.as_deref(), Some("lossless:16:44100"));
    assert!(t3.tags.source_quality.as_deref().unwrap().starts_with("lossy:aac:"));
    let skipped: Vec<(String, String)> = rel.raw["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| (s["id"].as_str().unwrap().into(), s["reason"].as_str().unwrap().into()))
        .collect();
    assert_eq!(skipped, vec![("1004".into(), "drm".into()), ("1005".into(), "unavailable".into())]);
    let calls = http.calls();
    // The DRM track's media was never requested; the non-streamable one never hit playbackinfo.
    assert!(!calls.iter().any(|c| c.path() == "/media/t4.m4a"));
    assert!(!calls.iter().any(|c| c.path() == "/v1/tracks/1005/playbackinfopostpaywall"));
    for c in calls.iter().filter(|c| c.path().starts_with("/v1/")) {
        assert_eq!(c.header("authorization"), Some("Bearer local-token"));
        assert_eq!(c.query("countryCode").as_deref(), Some("US"));
    }
    let ev = events.lock();
    assert_eq!(ev.iter().filter(|e| e.phase == AcquirePhase::Waiting).count(), 3);
    assert_eq!(ev.last().unwrap().phase, AcquirePhase::Done);
    assert!(no_src_left(&staging));
}

#[test]
fn single_track_only_missing_drm_and_cancel() {
    let Some(env) = setup() else { return };
    let http = server(&env);
    let ev: Events = Arc::default();

    let rel = acquirer(http.clone(), |_| false)
        .run(&TidalJob::Track { id: "1002".into() }, &ctx(&env.root.join("st/track"), ev.clone()))
        .unwrap();
    assert_eq!(rel.release_keys, vec!["tidal:album:100", "upc:0123456789012", "tidal:track:1002"]);
    let t = &rel.tracks[0].tags;
    assert_eq!((t.tracknumber, t.discnumber, t.totaltracks, t.totaldiscs), (Some(2), Some(1), Some(3), Some(2)));
    assert_eq!(t.albumartist.as_deref(), Some("Kaos & Ethos"));
    assert!(rel.artwork.unwrap().url.unwrap().ends_with("/origin.jpg"));
    assert_eq!(pcm_md5(&rel.tracks[0].file).unwrap(), pcm_md5(&env.src.join("t2.flac")).unwrap());

    let rel = acquirer(http.clone(), |id| id != "1001" && id != "1005")
        .run(&TidalJob::Album { id: "100".into(), only_missing: true }, &ctx(&env.root.join("st/missing"), ev.clone()))
        .unwrap();
    assert_eq!(rel.tracks.iter().map(|t| t.tags.tidal_track_id.clone().unwrap()).collect::<Vec<_>>(), vec!["1001"]);
    assert_eq!(rel.raw["skipped"].as_array().unwrap().iter().map(|s| s["id"].as_str().unwrap()).collect::<Vec<_>>(), vec!["1005"]);

    let e = acquirer(http.clone(), |_| false)
        .run(&TidalJob::Track { id: "1004".into() }, &ctx(&env.root.join("st/drm"), ev.clone()))
        .unwrap_err();
    assert_eq!(e.kind, SourceErrorKind::Drm);

    let cancel = CancelToken::new();
    let cc = cancel.clone();
    let staging = env.root.join("st/abort");
    std::fs::create_dir_all(&staging).unwrap();
    let c = AcquireContext {
        staging_dir: staging.clone(),
        progress: Arc::new(move |p| {
            if p.phase == AcquirePhase::Downloading && p.track_index == Some(1) {
                cc.cancel();
            }
        }),
        cancel,
    };
    let e = acquirer(http, |_| false).run(&TidalJob::Album { id: "100".into(), only_missing: false }, &c).unwrap_err();
    assert_eq!(e.kind, SourceErrorKind::Cancelled);
    assert!(no_src_left(&staging));
}
