//! Live checks against the real services (counterpart of tests/integration/meta-live.test.ts).
//! Ignored by default: `cargo test -p valence-metadata --test meta_live -- --ignored`.
//! Read-only; responses cache into a temp dir; MusicBrainz is rate-limited to 1 req / 1.1 s.

use valence_core::model::{SourceKind, TrackTags};
use valence_metadata::{IdentifyInput, IdentifyTrackInput, LyricsQuery, MatchStatus, MetadataConfig, MetadataService, ReleaseSearch};

fn service() -> (tempfile::TempDir, MetadataService) {
    let dir = tempfile::tempdir().unwrap();
    let svc = MetadataService::new(MetadataConfig { cache_dir: Some(dir.path().join("mb-cache")), ..Default::default() });
    (dir, svc)
}

#[test]
#[ignore = "talks to lrclib.net"]
fn live_lrclib_lyrics() {
    let (_d, svc) = service();
    let l = svc
        .lyrics(&LyricsQuery {
            artist: "Porter Robinson".into(),
            title: "Get Your Wish".into(),
            album: Some("Nurture".into()),
            duration_ms: 219_000,
        })
        .expect("lyrics");
    assert!(l.synced.or(l.plain).is_some_and(|t| t.len() > 100));
}

#[test]
#[ignore = "talks to musicbrainz.org"]
fn live_musicbrainz_search_and_identify() {
    let (_d, svc) = service();
    let found = svc
        .search_releases(&ReleaseSearch { artist: Some("Linkin Park".into()), album: Some("Hybrid Theory".into()), barcode: None })
        .unwrap();
    assert!(found.iter().any(|c| c.title == "Hybrid Theory"));
    let input = IdentifyInput {
        source: SourceKind::Import,
        album_tags: TrackTags::default(),
        tracks: vec![IdentifyTrackInput {
            index: 0,
            duration_ms: 219_000,
            tags: TrackTags { title: Some("Get Your Wish".into()), artist: Some("Porter Robinson".into()), ..Default::default() },
            ..Default::default()
        }],
    };
    let res = svc.identify(&input, None).unwrap();
    assert_ne!(res.status, MatchStatus::Unmatched);
    assert!(res.release.is_some());
}
