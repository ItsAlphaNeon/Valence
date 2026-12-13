//! Port of tests/unit/meta-services.test.ts: LRCLIB lyrics and AcoustID, against scripted and
//! recorded responses, plus fpcalc on generated audio.

mod common;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use common::{FixtureTransport, FnTransport, fixtures, json};
use serde_json::json;
use valence_core::model::{SourceKind, TrackTags};
use valence_metadata::acoustid::{lookup_acoustid, run_fpcalc};
use valence_metadata::http::{HttpDeps, HttpRequest, HttpResponse};
use valence_metadata::lyrics::{LrclibRecord, fetch_lyrics, lyrics_from_record, pick_search_result};
use valence_metadata::musicbrainz::VA_ID;
use valence_metadata::*;

const UA: &str = "Valence/0.1 ( https://github.com/valence-music-app )";
const SYNCED: &str = "[00:01.00] line one\r\n[00:04.50] line two";

fn rec(id: i64, duration: f64, plain: Option<&str>, synced: Option<&str>) -> LrclibRecord {
    LrclibRecord {
        id: Some(id),
        duration: Some(duration),
        plain_lyrics: plain.map(Into::into),
        synced_lyrics: synced.map(Into::into),
        ..Default::default()
    }
}

#[test]
fn normalises_records() {
    let r = LrclibRecord { synced_lyrics: Some(SYNCED.into()), plain_lyrics: Some("line one\r\nline two".into()), ..Default::default() };
    assert_eq!(
        lyrics_from_record(Some(&r)),
        Some(LyricsResult { synced: Some("[00:01.00] line one\n[00:04.50] line two".into()), plain: Some("line one\nline two".into()) })
    );
    let r = LrclibRecord { synced_lyrics: Some("  ".into()), plain_lyrics: Some("x".into()), ..Default::default() };
    assert_eq!(lyrics_from_record(Some(&r)), Some(LyricsResult { synced: None, plain: Some("x".into()) }));
    assert_eq!(lyrics_from_record(Some(&LrclibRecord { instrumental: Some(true), ..Default::default() })), None);
    assert_eq!(lyrics_from_record(None), None);
}

#[test]
fn search_fallback_takes_the_closest_duration() {
    let rs = vec![
        rec(1, 223.0, Some("far"), None),
        rec(2, 218.6, Some("plain"), None),
        rec(3, 219.4, Some("s"), Some("[00:00.00] s")),
        rec(4, 219.0, None, None),
    ];
    assert_eq!(pick_search_result(&rs, 219.0).and_then(|r| r.id), Some(3));
    assert!(pick_search_result(&rs, 230.0).is_none());
    let rs = vec![rec(5, 221.0, Some("p"), None), rec(6, 217.0, None, Some("[00:00.00] s"))];
    assert_eq!(pick_search_result(&rs, 219.0).and_then(|r| r.id), Some(6));
}

fn deps(t: Arc<dyn Transport>) -> HttpDeps {
    HttpDeps { transport: t, cache: Some(Arc::new(MemoryCache::new())) }
}

#[test]
fn get_hit_404_fallback_and_instrumental() {
    let q = LyricsQuery { artist: "Ärtist".into(), title: "Song & Dance".into(), album: Some("LP".into()), duration_ms: 200_400 };
    let lim = RateLimiter::unlimited();
    let mode = |m: &'static str| {
        Arc::new(FnTransport::new(move |req: &HttpRequest| {
            if req.url.contains("/api/get?") {
                return match m {
                    "hit" => json(json!({ "id": 9, "trackName": "T", "duration": 200, "syncedLyrics": SYNCED, "plainLyrics": "a" }), 200),
                    "instrumental" => json(json!({ "id": 10, "instrumental": true, "plainLyrics": null, "syncedLyrics": null }), 200),
                    _ => json(json!({ "code": 404, "name": "TrackNotFound" }), 404),
                };
            }
            json(json!([{ "id": 11, "duration": 260, "plainLyrics": "wrong" }, { "id": 12, "duration": 201, "plainLyrics": "right" }]), 200)
        }))
    };
    let t = mode("hit");
    let r = fetch_lyrics(&deps(t.clone()), &lim, UA, &q).unwrap().unwrap();
    assert!(r.synced.unwrap().contains("line two"));
    assert_eq!(
        t.seen.lock()[0].url,
        "https://lrclib.net/api/get?artist_name=%C3%84rtist&track_name=Song+%26+Dance&album_name=LP&duration=200"
    );
    let t = mode("miss");
    assert_eq!(fetch_lyrics(&deps(t.clone()), &lim, UA, &q).unwrap(), Some(LyricsResult { synced: None, plain: Some("right".into()) }));
    assert_eq!(t.seen.lock().last().unwrap().url, "https://lrclib.net/api/search?track_name=Song+%26+Dance&artist_name=%C3%84rtist");
    let t = mode("instrumental");
    assert_eq!(fetch_lyrics(&deps(t.clone()), &lim, UA, &q).unwrap(), None);
    assert_eq!(t.seen.lock().len(), 1);
}

#[test]
fn overloaded_get_retries_then_falls_back_to_search() {
    let t = Arc::new(FnTransport::new(|req: &HttpRequest| {
        if req.url.contains("/get?") {
            HttpResponse { status: 503, headers: vec![("Retry-After".into(), "0.02".into())], body: "busy".into() }
        } else {
            json(json!([{ "duration": 100, "plainLyrics": "ok" }]), 200)
        }
    }));
    let lim = RateLimiter::unlimited();
    let q = LyricsQuery { artist: "a".into(), title: "t".into(), album: None, duration_ms: 100_000 };
    let r = fetch_lyrics(&HttpDeps { transport: t.clone(), cache: None }, &lim, UA, &q).unwrap();
    assert_eq!(r, Some(LyricsResult { synced: None, plain: Some("ok".into()) }));
    assert_eq!(t.seen.lock().iter().filter(|r| r.url.contains("/get?")).count(), 4);
}

#[test]
fn replays_recorded_lrclib_responses() {
    let fx = Arc::new(FixtureTransport::new(fixtures("lrclib")));
    let svc = MetadataService::with_parts(
        MetadataConfig { app_version: "0.1".into(), ..Default::default() },
        fx.clone(),
        None,
        LimiterSet::unlimited(),
    );
    let exact = svc
        .lyrics(&LyricsQuery {
            artist: "Porter Robinson".into(),
            title: "Get Your Wish".into(),
            album: Some("Nurture".into()),
            duration_ms: 219_000,
        })
        .unwrap();
    let synced = exact.synced.unwrap();
    assert!(synced.starts_with('[') && synced.as_bytes()[3] == b':', "{synced}");
    assert!(exact.plain.is_some());
    let fallback = svc
        .lyrics(&LyricsQuery {
            artist: "Porter Robinson".into(),
            title: "Get Your Wish".into(),
            album: Some("Porter Robinson - Singles".into()),
            duration_ms: 219_500,
        })
        .unwrap();
    assert!(fallback.synced.or(fallback.plain).is_some());
    assert_eq!(
        svc.lyrics(&LyricsQuery { artist: "Zzyzx Nobody".into(), title: "Qqq Nonexistent Song".into(), album: None, duration_ms: 100_000 }),
        None
    );
    assert_eq!(*fx.misses.lock(), Vec::<String>::new());
}

// ---------- AcoustID (synthetic: no API key exists for recording) ----------

const REC: &str = "cccccccc-1111-4000-8000-000000000001";
const ALBUM: &str = "bbbbbbbb-1111-4000-8000-000000000001";
const COMP: &str = "bbbbbbbb-1111-4000-8000-000000000002";
const TITLES: [&str; 3] = ["Night Drive", "Glass Hours", "Tidewater"];

fn rec_for(i: usize) -> String {
    if i == 1 { REC.into() } else { format!("cccccccc-1111-4000-8000-00000000009{i}") }
}

fn artist() -> serde_json::Value {
    json!([{ "name": "Neon Coast", "artist": { "id": "aaaaaaaa-1111-4000-8000-000000000001", "name": "Neon Coast", "sort-name": "Neon Coast" } }])
}

fn lookup_body(score: f64, i: usize) -> serde_json::Value {
    json!({
        "status": "ok",
        "results": [
            {
                "id": "acoustid-1", "score": score,
                "recordings": [
                    {
                        "id": rec_for(i), "title": TITLES[i], "duration": 187,
                        "artists": [{ "id": "aaaaaaaa-1111-4000-8000-000000000001", "name": "Neon Coast" }],
                        "releasegroups": [
                            { "id": "dddddddd-1111-4000-8000-000000000001", "type": "Album", "title": "Night Drive",
                              "releases": [{ "id": ALBUM, "title": "Night Drive", "country": "XW", "date": { "year": 2020, "month": 3, "day": 6 }, "track_count": 3 }] },
                            { "id": "dddddddd-1111-4000-8000-000000000002", "type": "Album", "secondarytypes": ["Compilation"], "title": "Synthwave Summer",
                              "releases": [{ "id": COMP, "title": "Synthwave Summer", "date": { "year": 2019 }, "track_count": 20 }] }
                        ]
                    },
                    { "id": "cccccccc-1111-4000-8000-000000000002", "title": "Too Long Edit", "duration": 240 }
                ]
            },
            { "id": "acoustid-2", "score": 0.41, "recordings": [{ "id": "cccccccc-1111-4000-8000-000000000003", "title": "Weak", "duration": 187 }] }
        ]
    })
}

fn album_json() -> serde_json::Value {
    let tracks: Vec<serde_json::Value> = TITLES
        .iter()
        .enumerate()
        .map(|(i, t)| json!({ "id": format!("eeeeeeee-1111-4000-8000-00000000000{i}"), "position": i + 1, "number": (i + 1).to_string(), "title": t, "length": 187000, "artist-credit": artist(), "recording": { "id": rec_for(i), "title": t, "length": 187000 } }))
        .collect();
    json!({
        "id": ALBUM, "title": "Night Drive", "status": "Official", "date": "2020-03-06", "country": "XW", "artist-credit": artist(),
        "release-group": { "id": "dddddddd-1111-4000-8000-000000000001", "primary-type": "Album", "first-release-date": "2020-03-06", "genres": [{ "name": "synthwave", "count": 3 }] },
        "media": [{ "position": 1, "format": "Digital Media", "track-count": 3, "tracks": tracks }]
    })
}

fn form_get(body: &str, key: &str) -> Option<String> {
    body.split('&').find_map(|kv| kv.split_once('=').filter(|(k, _)| *k == key).map(|(_, v)| v.replace('+', " ")))
}

fn world(score: f64) -> Arc<FnTransport<impl Fn(&HttpRequest) -> HttpResponse + Send + Sync>> {
    Arc::new(FnTransport::new(move |req: &HttpRequest| {
        if req.url.starts_with("https://api.acoustid.org/") {
            let fp = form_get(req.body.as_deref().unwrap_or(""), "fingerprint").unwrap_or_default();
            let i = fp.strip_prefix("AQAAfp").and_then(|d| d.parse::<usize>().ok()).unwrap_or(1);
            return json(lookup_body(score, i), 200);
        }
        if req.url.contains(&format!("/release/{ALBUM}")) {
            return json(album_json(), 200);
        }
        if req.url.contains(&format!("/release/{COMP}")) {
            let mut a = album_json();
            a["id"] = json!(COMP);
            a["title"] = json!("Synthwave Summer");
            a["artist-credit"] = json!([{ "name": "Various Artists", "artist": { "id": VA_ID, "name": "Various Artists" } }]);
            return json(a, 200);
        }
        json(json!({ "releases": [], "recordings": [] }), 200)
    }))
}

fn service(t: Arc<dyn Transport>, key: Option<&str>) -> MetadataService {
    MetadataService::with_parts(
        MetadataConfig { app_version: "0.1".into(), acoustid_key: key.map(Into::into), ..Default::default() },
        t,
        Some(Arc::new(MemoryCache::new())),
        LimiterSet::unlimited(),
    )
}

#[test]
fn parses_lookups_posts_the_form_and_caches() {
    let t = world(0.93);
    let http = HttpDeps { transport: t.clone(), cache: Some(Arc::new(MemoryCache::new())) };
    let lim = RateLimiter::unlimited();
    let fp = Fingerprint { fingerprint: "AQAAfake".into(), duration: 186.6 };
    let ms = lookup_acoustid(&http, &lim, "k3y", &fp, None).unwrap();
    assert_eq!(ms.len(), 1);
    assert_eq!(
        (ms[0].acoustid.as_str(), ms[0].score, ms[0].recording_id.as_str(), ms[0].title.as_deref(), ms[0].artist.as_deref()),
        ("acoustid-1", 0.93, REC, Some("Glass Hours"), Some("Neon Coast"))
    );
    type Row = (String, Option<String>, Option<String>, Option<Vec<String>>);
    let rels: Vec<Row> = ms[0]
        .releases
        .iter()
        .map(|r| {
            (
                r.id.clone(),
                r.date.clone(),
                r.release_group.as_ref().and_then(|g| g.primary_type.clone()),
                r.release_group.as_ref().and_then(|g| g.secondary_types.clone()),
            )
        })
        .collect();
    assert_eq!(
        rels,
        vec![
            (ALBUM.into(), Some("2020-03-06".into()), Some("Album".into()), None),
            (COMP.into(), Some("2019".into()), Some("Album".into()), Some(vec!["Compilation".into()]))
        ]
    );
    assert_eq!(
        t.seen.lock()[0].body.as_deref(),
        Some("client=k3y&format=json&meta=recordings+releasegroups+releases&duration=187&fingerprint=AQAAfake")
    );
    lookup_acoustid(&http, &lim, "k3y", &fp, None).unwrap();
    assert_eq!(t.seen.lock().len(), 1);
}

fn tagless(n: usize, prefix: &str, duration_ms: u64) -> IdentifyInput {
    IdentifyInput {
        source: SourceKind::Import,
        album_tags: TrackTags::default(),
        tracks: (0..n)
            .map(|i| IdentifyTrackInput {
                index: i,
                duration_ms,
                fingerprint: Some(Fingerprint {
                    fingerprint: if n == 1 { "AQAAfake".into() } else { format!("{prefix}{i}") },
                    duration: 187.0,
                }),
                ..Default::default()
            })
            .collect(),
    }
}

#[test]
fn identifies_a_tagless_singleton_by_fingerprint() {
    let t = world(0.93);
    let res = service(t.clone(), Some("k3y")).identify(&tagless(1, "", 187_300), None).unwrap();
    assert_eq!(res.status, MatchStatus::Auto);
    assert_eq!(res.release.unwrap().release_id, ALBUM);
    let tr = res.track_tags[0].clone().unwrap();
    assert_eq!((tr.title.as_deref(), tr.tracknumber, tr.musicbrainz_recordingid.as_deref()), (Some("Glass Hours"), Some(2), Some(REC)));
    assert!(t.seen.lock().iter().any(|r| r.url.contains("acoustid")));
}

#[test]
fn a_weak_singleton_match_is_only_proposed_for_review() {
    let res = service(world(0.82), Some("k3y")).identify(&tagless(1, "", 187_000), None).unwrap();
    assert_eq!(res.status, MatchStatus::Review);
}

#[test]
fn tagless_album_found_by_fingerprints() {
    let res = service(world(0.93), Some("k3y")).identify(&tagless(3, "AQAAfp", 187_000), None).unwrap();
    assert_eq!(res.release.clone().unwrap().release_id, ALBUM);
    assert_eq!(res.status, MatchStatus::Auto);
    assert_eq!(
        res.track_tags.iter().map(|t| t.as_ref().and_then(|t| t.title.clone())).collect::<Vec<_>>(),
        TITLES.iter().map(|t| Some(t.to_string())).collect::<Vec<_>>()
    );
}

#[test]
fn without_a_key_acoustid_is_never_called() {
    let t = world(0.93);
    let svc = service(t.clone(), Some("  "));
    // fpcalc must not run either: point it at something that would fail loudly if it did
    svc.set_fpcalc(Some("Z:/definitely/not/fpcalc.exe".into()));
    let input = IdentifyInput {
        source: SourceKind::Import,
        album_tags: TrackTags::default(),
        tracks: vec![IdentifyTrackInput { index: 0, duration_ms: 187_000, file: Some("x.mp3".into()), ..Default::default() }],
    };
    let res = svc.identify(&input, None).unwrap();
    assert_eq!(res.status, MatchStatus::Unmatched);
    assert!(!t.seen.lock().iter().any(|r| r.url.contains("acoustid")));
}

#[test]
fn fpcalc_fingerprints_generated_audio() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let ext = if cfg!(windows) { ".exe" } else { "" };
    let platform = if cfg!(windows) {
        "win32-x64"
    } else if cfg!(target_os = "macos") {
        "darwin-arm64"
    } else {
        "linux-x64"
    };
    let fpcalc = root.join("resources/bin").join(platform).join(format!("fpcalc{ext}"));
    let ffmpeg = root.join("node_modules/ffmpeg-static").join(format!("ffmpeg{ext}"));
    if !fpcalc.exists() || !ffmpeg.exists() {
        eprintln!("fpcalc or ffmpeg missing; skipping");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("noise.wav");
    let out = std::process::Command::new(&ffmpeg)
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "anoisesrc=color=pink:seed=7:amplitude=0.3:r=44100:d=20",
            "-ac",
            "2",
        ])
        .arg(&wav)
        .output()
        .unwrap();
    assert!(out.status.success());
    let fp = run_fpcalc(&fpcalc, &wav, Duration::from_secs(60)).expect("fingerprint");
    assert!(fp.fingerprint.starts_with("AQA"), "{}", fp.fingerprint);
    assert!(fp.duration > 10.0);
    assert!(run_fpcalc(&fpcalc, &dir.path().join("does-not-exist.mp3"), Duration::from_secs(10)).is_none());
}
