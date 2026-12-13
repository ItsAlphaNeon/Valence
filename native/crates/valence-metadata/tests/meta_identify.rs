//! Port of tests/integration/meta-identify.test.ts: the identify flow over recorded MusicBrainz
//! responses (tests/fixtures/meta/mb), fully offline.

mod common;

use std::collections::HashSet;
use std::sync::Arc;

use common::{FixtureTransport, fixtures};
use valence_core::model::{SourceKind, TrackTags};
use valence_metadata::musicbrainz::MbRelease;
use valence_metadata::{
    IdentifyInput, IdentifyTrackInput, LimiterSet, MatchStatus, MemoryCache, MetadataConfig, MetadataService, ReleaseSearch,
};

const HT_DIGITAL: &str = "69b7b91a-43fc-483f-b8cf-22cdc8f69079";
const HT_DELUXE: &str = "1c495250-80a0-482a-b34d-5f93f5459e19";

fn setup() -> (Arc<FixtureTransport>, MetadataService) {
    let fx = Arc::new(FixtureTransport::new(fixtures("mb")));
    let svc = MetadataService::with_parts(
        MetadataConfig { app_version: "0.1".into(), ..Default::default() },
        fx.clone(),
        Some(Arc::new(MemoryCache::new())),
        LimiterSet::unlimited(),
    );
    (fx, svc)
}

fn release(svc: &MetadataService, id: &str) -> MbRelease {
    svc.musicbrainz().release(id, None).unwrap().unwrap_or_else(|| panic!("release {id} not recorded"))
}

fn s(x: &str) -> Option<String> {
    Some(x.into())
}

/// An input from a release's own track list (durations jittered by +0.8 s).
fn input_from(r: &MbRelease, album_tags: TrackTags) -> IdentifyInput {
    let mut tracks = Vec::new();
    for m in r.media.as_deref().unwrap_or(&[]) {
        for t in m.tracks.as_deref().unwrap_or(&[]) {
            let i = tracks.len();
            tracks.push(IdentifyTrackInput {
                index: i,
                duration_ms: (t.length.unwrap_or(200_000.0) + 800.0) as u64,
                tags: TrackTags {
                    title: t.title.clone(),
                    artist: s("Linkin Park"),
                    tracknumber: t.position,
                    discnumber: m.position,
                    ..Default::default()
                },
                ..Default::default()
            });
        }
    }
    IdentifyInput { source: SourceKind::Import, album_tags, tracks }
}

fn real(rows: &[(u32, &str, &str, &str, u64)], album_tags: TrackTags) -> IdentifyInput {
    IdentifyInput {
        source: SourceKind::Import,
        album_tags,
        tracks: rows
            .iter()
            .enumerate()
            .map(|(i, (no, title, artist, isrc, dur))| IdentifyTrackInput {
                index: i,
                duration_ms: dur * 1000,
                tags: TrackTags { title: s(title), artist: s(artist), tracknumber: Some(*no), isrc: s(isrc), ..Default::default() },
                ..Default::default()
            })
            .collect(),
    }
}

#[test]
fn picks_a_matching_12_track_edition_among_many() {
    let (_fx, svc) = setup();
    let r = release(&svc, HT_DIGITAL);
    let res = svc
        .identify(
            &input_from(&r, TrackTags { album: s("Hybrid Theory"), albumartist: s("Linkin Park"), date: s("2000"), ..Default::default() }),
            None,
        )
        .unwrap();
    assert_eq!(res.status, MatchStatus::Auto);
    let rel = res.release.clone().unwrap();
    assert_eq!((rel.title.as_str(), rel.track_count, rel.status.as_deref()), ("Hybrid Theory", 12, Some("Official")));
    assert!(res.candidates.len() > 2);
    assert_eq!(
        res.track_tags.iter().map(|t| t.as_ref().and_then(|t| t.tracknumber)).collect::<Vec<_>>(),
        (1..=12).map(Some).collect::<Vec<_>>()
    );
    let t0 = res.track_tags[0].clone().unwrap();
    assert_eq!(
        (t0.title.as_deref(), t0.artist.as_deref(), t0.totaltracks, t0.discnumber),
        (Some("Papercut"), Some("Linkin Park"), Some(12), Some(1))
    );
    let a = &res.album_tags;
    assert_eq!(
        (
            a.album.as_deref(),
            a.albumartist.as_deref(),
            a.originaldate.as_deref(),
            a.releasestatus.as_deref(),
            a.releasetype.as_deref(),
            a.genre.as_deref()
        ),
        (Some("Hybrid Theory"), Some("Linkin Park"), Some("2000-05-07"), Some("official"), Some("album"), Some("Nu Metal"))
    );
    assert_eq!(res.cover_art_urls[0], format!("https://coverartarchive.org/release/{}/front", rel.release_id));
    assert!(res.cover_art_urls[1].ends_with("release-group/b5b4bb4b-8ba5-3acf-88cb-4cae2699d8da/front"), "{}", res.cover_art_urls[1]);
}

#[test]
fn chooses_the_deluxe_edition_when_the_track_list_says_so() {
    let (_fx, svc) = setup();
    let r = release(&svc, HT_DELUXE);
    let res = svc
        .identify(
            &input_from(
                &r,
                TrackTags {
                    album: s("Hybrid Theory (Deluxe Version)"),
                    albumartist: s("Linkin Park"),
                    date: s("2013"),
                    ..Default::default()
                },
            ),
            None,
        )
        .unwrap();
    assert_eq!(res.status, MatchStatus::Auto);
    assert_eq!(res.release.unwrap().release_id, HT_DELUXE);
    assert!(res.track_tags.iter().all(Option::is_some));
}

#[test]
fn uses_mbids_from_the_tags_with_a_single_lookup() {
    let (fx, svc) = setup();
    let r = release(&svc, HT_DIGITAL);
    let before = fx.request_count();
    let res = svc
        .identify(
            &input_from(
                &r,
                TrackTags {
                    album: s("Hybrid Theory"),
                    albumartist: s("Linkin Park"),
                    musicbrainz_albumid: s(HT_DIGITAL),
                    ..Default::default()
                },
            ),
            None,
        )
        .unwrap();
    assert_eq!(res.status, MatchStatus::Auto);
    assert_eq!(res.release.unwrap().release_id, HT_DIGITAL);
    assert!(fx.request_count() - before <= 1);
}

#[test]
fn identifies_by_isrc_intersection() {
    let (_fx, svc) = setup();
    let rows: [(u32, &str, &str, &str, u64); 12] = [
        (1, "Gravity Falls Main Title Theme", "Brad Breeck", "USWD12432505", 148),
        (2, "Let's Rewind", "Brad Breeck", "USWD12432506", 130),
        (3, "Fiddleford Hadron McGucket", "Brad Breeck", "USWD12432507", 138),
        (4, "Let's Do This", "Brad Breeck", "USWD12432508", 172),
        (5, "Stan Wrong Song", "Brad Breeck", "USWD12432509", 124),
        (6, "Takin' Over 2 Nite", "Brad Breeck", "USWD12432510", 131),
        (7, "Gideon's Theme", "Brad Breeck", "USWD12432511", 119),
        (8, "Gideon Rises - End Credits", "Brad Breeck", "USWD12432512", 162),
        (9, "Weirdmageddon Pt.1B - Outro", "Brad Breeck", "USWD12432513", 230),
        (10, "Weirdmageddon Pt. 1A", "Brad Breeck", "USWD12432514", 183),
        (11, "Weirdmageddon Pt. 4 - End Credits", "Brad Breeck", "USWD12432515", 168),
        (12, "Saying Goodbye to Gravity Falls", "Brad Breeck", "USWD12432516", 183),
    ];
    let res = svc
        .identify(
            &real(
                &rows,
                TrackTags { album: s("Lofi: Gravity Falls"), albumartist: s("Brad Breeck"), date: s("2024"), ..Default::default() },
            ),
            None,
        )
        .unwrap();
    assert_eq!(res.status, MatchStatus::Auto);
    let title = res.release.clone().unwrap().title;
    assert!(title == "Lofi: Gravity Falls" || title == "Lofi Gravity Falls", "{title}");
    assert!(res.track_tags.iter().all(|t| t.as_ref().is_some_and(|t| t.musicbrainz_recordingid.is_some())));
    let t2 = res.track_tags[2].clone().unwrap();
    assert_eq!(
        (t2.title.as_deref(), t2.isrc.as_deref(), t2.tracknumber),
        (Some("Fiddleford Hadron McGucket"), Some("USWD12432507"), Some(3))
    );
}

#[test]
fn identifies_a_partial_deluxe_album_by_barcode() {
    let (_fx, svc) = setup();
    let rows: [(u32, &str, &str, &str, u64); 12] = [
        (2, "Curtain Call", "Fox Stevenson", "GB2LD2510063", 208),
        (3, "Give Me Some Space", "Fox Stevenson", "GB2LD2510125", 258),
        (4, "Exile Is A Habit (Original Acoustic Demo)", "Fox Stevenson", "GB2LD2520659", 227),
        (4, "Exile Is A Habit", "Fox Stevenson", "GB2LD2510088", 261),
        (5, "Memories (Original Acoustic Demo)", "Fox Stevenson", "GB2LD2520660", 196),
        (5, "Road To Nothing", "Fox Stevenson", "GB2LD2510126", 209),
        (6, "One Horse Town (Original Acoustic Demo)", "Fox Stevenson", "GB2LD2520661", 192),
        (8, "Interlude Canyon", "Fox Stevenson", "GB2LD2510128", 141),
        (9, "One Horse Town", "Fox Stevenson", "GB2LD2510129", 275),
        (10, "Memories", "Fox Stevenson", "GB2LD2510120", 251),
        (13, "Movin' On", "Fox Stevenson", "GB2LD2510132", 277),
        (14, "Sunk Cost Fallacy", "Fox Stevenson", "GB2LD2510133", 379),
    ];
    let res = svc
        .identify(
            &real(
                &rows,
                TrackTags {
                    album: s("Sunk Cost Fallacy Deluxe"),
                    albumartist: s("Fox Stevenson"),
                    date: s("2026"),
                    barcode: s("5055199581583"),
                    ..Default::default()
                },
            ),
            None,
        )
        .unwrap();
    assert_eq!(res.status, MatchStatus::Auto);
    let rel = res.release.clone().unwrap();
    assert_eq!((rel.title.as_str(), rel.track_count), ("Sunk Cost Fallacy Deluxe", 20));
    assert_eq!(res.album_tags.barcode.as_deref(), Some("5055199581583"));
    // MB style guidelines lowercase the version suffix
    assert_eq!(res.track_tags[2].as_ref().unwrap().title.as_deref(), Some("Exile Is A Habit (original acoustic demo)"));
    assert_eq!(res.track_tags[3].as_ref().unwrap().title.as_deref(), Some("Exile Is A Habit"));
    let ids: HashSet<Option<String>> = res.track_tags.iter().map(|t| t.as_ref().and_then(|t| t.musicbrainz_trackid.clone())).collect();
    assert_eq!(ids.len(), 12);
}

#[test]
fn singleton_prefers_the_official_album() {
    let (_fx, svc) = setup();
    let input = IdentifyInput {
        source: SourceKind::Import,
        album_tags: TrackTags::default(),
        tracks: vec![IdentifyTrackInput {
            index: 0,
            duration_ms: 219_000,
            tags: TrackTags {
                title: s("Get Your Wish"),
                artist: s("Porter Robinson"),
                album: s("Porter Robinson - Singles"),
                albumartist: s("Porter Robinson"),
                tracknumber: Some(1),
                date: s("2020-01-29"),
                ..Default::default()
            },
            ..Default::default()
        }],
    };
    let res = svc.identify(&input, None).unwrap();
    assert_eq!(res.status, MatchStatus::Auto);
    let rel = res.release.clone().unwrap();
    assert_eq!((rel.title.as_str(), rel.kind.as_deref()), ("Nurture", Some("Album")));
    assert_eq!(
        (res.album_tags.album.as_deref(), res.album_tags.albumartist.as_deref(), res.album_tags.releasetype.as_deref()),
        (Some("Nurture"), Some("Porter Robinson"), Some("album"))
    );
    let t = res.track_tags[0].clone().unwrap();
    assert_eq!((t.title.as_deref(), t.artist.as_deref()), (Some("Get Your Wish"), Some("Porter Robinson")));
}

#[test]
fn singleton_picks_a_compilation_only_when_the_tags_name_it() {
    let (_fx, svc) = setup();
    let tags = TrackTags { title: s("Isolation"), artist: s("Hayve; Protostar"), tracknumber: Some(16), ..Default::default() };
    let one = |t: TrackTags| IdentifyInput {
        source: SourceKind::Import,
        album_tags: TrackTags::default(),
        tracks: vec![IdentifyTrackInput { index: 0, duration_ms: 273_000, tags: t, ..Default::default() }],
    };
    let comp = svc
        .identify(
            &one(TrackTags { album: s("Monstercat Uncaged Vol. 8"), albumartist: s("Monstercat"), date: s("2020-01-13"), ..tags.clone() }),
            None,
        )
        .unwrap();
    assert_eq!(comp.status, MatchStatus::Auto);
    assert_eq!(comp.release.unwrap().title, "Monstercat Uncaged, Vol. 8");
    assert_eq!(comp.album_tags.compilation, Some(true));
    let bare = svc.identify(&one(tags), None).unwrap();
    assert_eq!(bare.status, MatchStatus::Auto);
    let rel = bare.release.unwrap();
    assert!(!rel.title.contains("Uncaged"), "{}", rel.title);
    assert!(!rel.kind.unwrap_or_default().contains("Compilation"));
}

#[test]
fn apply_release_maps_a_user_picked_candidate() {
    let (_fx, svc) = setup();
    let r = release(&svc, HT_DIGITAL);
    let res = svc.apply_release(HT_DELUXE, &input_from(&r, TrackTags { album: s("Hybrid Theory"), ..Default::default() })).unwrap();
    assert_eq!(res.status, MatchStatus::Auto);
    assert_eq!(res.release.unwrap().release_id, HT_DELUXE);
    assert_eq!(res.track_tags.iter().filter(|t| t.is_some()).count(), 12);
}

#[test]
fn search_releases_by_barcode_and_text() {
    let (_fx, svc) = setup();
    let by_barcode = svc.search_releases(&ReleaseSearch { barcode: s("5055199581583"), ..Default::default() }).unwrap();
    assert!(!by_barcode.is_empty());
    assert_eq!((by_barcode[0].title.as_str(), by_barcode[0].track_count), ("Sunk Cost Fallacy Deluxe", 20));
    let by_text =
        svc.search_releases(&ReleaseSearch { artist: s("Linkin Park"), album: s("Hybrid Theory"), ..Default::default() }).unwrap();
    assert!(by_text.iter().any(|c| c.release_id == HT_DIGITAL));
}

#[test]
fn unmatched_for_nonsense_and_no_unrecorded_requests() {
    let (fx, svc) = setup();
    let input = IdentifyInput {
        source: SourceKind::Import,
        album_tags: TrackTags { album: s("Qzxv Wqpl Nonexistent"), albumartist: s("Zzyzx Nobody"), ..Default::default() },
        tracks: vec![
            IdentifyTrackInput {
                index: 0,
                duration_ms: 1000,
                tags: TrackTags { title: s("Qqq"), ..Default::default() },
                ..Default::default()
            },
            IdentifyTrackInput {
                index: 1,
                duration_ms: 1000,
                tags: TrackTags { title: s("Www"), ..Default::default() },
                ..Default::default()
            },
        ],
    };
    let res = svc.identify(&input, None).unwrap();
    assert_eq!(res.status, MatchStatus::Unmatched);
    assert_eq!(res.track_tags, vec![None, None]);
    assert_eq!(*fx.misses.lock(), Vec::<String>::new());
}

#[test]
fn every_scenario_replays_without_misses() {
    // Runs the flows above on one transport and checks nothing left the recorded set.
    let (fx, svc) = setup();
    let r = release(&svc, HT_DIGITAL);
    svc.identify(
        &input_from(&r, TrackTags { album: s("Hybrid Theory"), albumartist: s("Linkin Park"), date: s("2000"), ..Default::default() }),
        None,
    )
    .unwrap();
    let d = release(&svc, HT_DELUXE);
    svc.identify(
        &input_from(
            &d,
            TrackTags { album: s("Hybrid Theory (Deluxe Version)"), albumartist: s("Linkin Park"), date: s("2013"), ..Default::default() },
        ),
        None,
    )
    .unwrap();
    assert_eq!(*fx.misses.lock(), Vec::<String>::new(), "requests the Electron recording never made");
}
