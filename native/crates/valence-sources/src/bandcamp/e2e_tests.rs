//! The `bandcamp` acquirer end to end over a fake network: album page, redownload page,
//! statdownload, a zip of real ffmpeg-made FLACs, unzip, probe and track matching. Skipped when
//! ffmpeg isn't installed.

use std::path::Path;
use std::sync::Arc;

use serde_json::json;
use valence_core::media::ffmpeg::{FfmpegOptions, args, ffmpeg_or_throw};
use valence_import::source::{AcquireContext, CancelToken};

use super::acquirer::{BandcampAcquirer, BandcampPayload};
use super::client::{BandcampClient, RateGate};
use super::ipc::TralbumType;
use super::testdata::{download_page_html, fixture, make_zip, stat_jsonp};
use crate::clock::manual::ManualClock;
use crate::http::fake::{FakeHttp, html, with_headers};

const FILE: &str = "https://popplers5.bandcamp.com/download/album?enc=flac&id=1001&sig=abc&sitem_id=9001";

fn flac(dir: &Path, name: &str, freq: u32) -> Vec<u8> {
    let out = dir.join(name);
    let list = ["-y", "-f", "lavfi", "-i", &format!("sine=frequency={freq}:duration=1"), "-c:a", "flac", &out.to_string_lossy()]
        .map(str::to_string);
    ffmpeg_or_throw(&args(&list.iter().map(String::as_str).collect::<Vec<_>>()), &FfmpegOptions::default()).expect("ffmpeg");
    std::fs::read(out).unwrap()
}

#[test]
fn acquires_a_purchase_from_a_zip() {
    if valence_core::platform::binaries::ffmpeg_path().is_none() {
        return;
    }
    let src = tempfile::tempdir().unwrap();
    let a = flac(src.path(), "a.flac", 440);
    let b = flac(src.path(), "b.flac", 550);
    let c = flac(src.path(), "c.flac", 660);
    let zip = make_zip(&[
        ("Synth Artist - Synthetic Album - 01 Opening & Intro.flac", &a),
        ("Synth Artist - Synthetic Album - 02 Café Noir.flac", &b),
        ("Synth Artist - Synthetic Album - 03 Closing Theme.flac", &c),
        ("cover.jpg", b"jpeg"),
    ]);
    let page = download_page_html(&[
        json!({ "sale_id": 9001, "item_id": 1001, "item_type": "a", "download_type": "a", "tralbum_id": 1001, "title": "Synthetic Album", "artist": "Synth Artist", "art_id": 111, "downloads": { "flac": { "url": FILE } } }),
    ]);
    let http = FakeHttp::one(move |c| {
        let host = c.url.host_str().unwrap_or("");
        Some(match (host, c.path()) {
            ("synthlabel.bandcamp.com", _) => html(200, &fixture("album-page.html")),
            ("bandcamp.com", "/download") => html(200, &page),
            (_, "/statdownload/album") => with_headers(200, &[], stat_jsonp(&json!({ "result": "ok" }))),
            (_, "/download/album") if c.header("range").is_some() => with_headers(206, &[("content-type", "application/zip")], "P"),
            (_, "/download/album") => {
                with_headers(200, &[("content-type", "application/zip"), ("content-length", &zip.len().to_string())], zip.clone())
            }
            _ => return None,
        })
    });
    let clock = ManualClock::new(1_700_000_000_000);
    let client = Arc::new(BandcampClient::new(http, Arc::new(RateGate::standard(clock.clone())), clock.clone(), None, None));
    let acq = BandcampAcquirer { client, clock, refresh_redownload_url: None, poll_base_ms: 5000, max_wait_ms: 600_000 };
    let staging = tempfile::tempdir().unwrap();
    let ctx = AcquireContext { staging_dir: staging.path().to_path_buf(), progress: Arc::new(|_| {}), cancel: CancelToken::new() };
    let rel = acq
        .run(
            &BandcampPayload {
                item_key: "a9001".into(),
                sale_item_type: "a".into(),
                sale_item_id: 9001,
                redownload_url: "https://bandcamp.com/download?sitem_id=9001".into(),
                item_url: Some("https://synthlabel.bandcamp.com/album/synthetic-album".into()),
                tralbum_id: Some(1001),
                tralbum_type: Some(TralbumType::Album),
            },
            &ctx,
        )
        .unwrap();
    assert_eq!(rel.release_keys, vec!["bc:album:1001", "upc:0123456789012"]);
    assert_eq!(rel.title, "Bandcamp · Synth Artist — Synthetic Album");
    assert_eq!(rel.album_tags.label.as_deref(), Some("Synth Label"));
    let got: Vec<(Option<u32>, Option<String>, Option<String>)> =
        rel.tracks.iter().map(|t| (t.tags.tracknumber, t.tags.bandcamp_track_id.clone(), t.tags.artist.clone())).collect();
    assert_eq!(
        got,
        vec![
            (Some(1), Some("7001".into()), Some("Synth Artist".into())),
            (Some(2), Some("7002".into()), Some("Guest Singer".into())),
            (Some(3), Some("7003".into()), Some("Synth Artist".into())),
        ]
    );
    assert!(rel.tracks.iter().all(|t| t.file.exists() && t.tags.source_quality.as_deref().is_some_and(|q| q.starts_with("lossless:"))));
    assert_eq!(rel.artwork.unwrap().url.as_deref(), Some("https://f4.bcbits.com/img/a111_0.jpg"));
    assert_eq!(rel.extras.len(), 1);
    assert_eq!(rel.raw["purchase"]["key"], "a9001");
}
