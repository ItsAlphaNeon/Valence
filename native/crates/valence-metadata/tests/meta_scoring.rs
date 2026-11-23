//! Port of tests/unit/meta-scoring.test.ts: release scoring, singleton release choice, the
//! identify flow against a fake MusicBrainz client, and mapping.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};

use parking_lot::Mutex;
use valence_core::model::{SourceKind, TrackTags};
use valence_metadata::http::{Cancel, Result};
use valence_metadata::identify::{IdentifyDeps, Origin, identify_release, singleton_tier};
use valence_metadata::mapping::{
    album_tags_from_release, cover_art_urls, flatten_release, format_summary, release_type_label, track_tags_from_release,
};
use valence_metadata::musicbrainz::*;
use valence_metadata::scoring::{MatchStatus, Query, Scored, THRESHOLDS, build_query, classify, classify_parts, score_release, track_sim};
use valence_metadata::util::album_sim;
use valence_metadata::{IdentifyInput, IdentifyTrackInput};

static SEQ: AtomicUsize = AtomicUsize::new(0);
fn uid(p: char) -> String {
    format!("{}-0000-4000-8000-{:012}", p.to_string().repeat(8), SEQ.fetch_add(1, Ordering::SeqCst) + 1)
}

fn credit(name: &str, id: &str) -> Vec<MbArtistCredit> {
    let sort: Vec<&str> = name.split(' ').rev().collect();
    vec![MbArtistCredit {
        name: name.into(),
        joinphrase: None,
        artist: MbArtist { id: id.into(), name: name.into(), sort_name: Some(sort.join(", ")) },
    }]
}
fn artist() -> Vec<MbArtistCredit> {
    credit("Neon Coast", "aaaaaaaa-0000-4000-8000-000000000001")
}
fn va() -> Vec<MbArtistCredit> {
    vec![MbArtistCredit {
        name: "Various Artists".into(),
        joinphrase: None,
        artist: MbArtist { id: VA_ID.into(), name: "Various Artists".into(), sort_name: Some("Various Artists".into()) },
    }]
}

const BASE: [(&str, u64); 10] = [
    ("Night Drive", 215),
    ("Glass Hours", 187),
    ("Tidewater", 243),
    ("Static Bloom", 201),
    ("Low Orbit", 230),
    ("Paper Lanterns", 176),
    ("Afterglow Avenue", 262),
    ("Second Sun", 198),
    ("Quiet Machines", 254),
    ("Harbor Lights", 309),
];
const BONUS: [(&str, u64); 4] =
    [("Night Drive (Acoustic)", 221), ("Tidewater (Remix)", 288), ("Glass Hours (Demo)", 180), ("Unreleased Coda", 145)];

static REC_IDS: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);
fn rec_id(title: &str) -> String {
    let mut g = REC_IDS.lock();
    g.get_or_insert_with(HashMap::new).entry(title.to_string()).or_insert_with(|| uid('c')).clone()
}

#[derive(Clone)]
struct RelOpts {
    title: String,
    discs: Vec<Vec<(String, u64)>>,
    ac: Vec<MbArtistCredit>,
    track_artist: Option<fn(&str) -> Vec<MbArtistCredit>>,
    status: String,
    date: String,
    country: String,
    format: String,
    kind: String,
    secondary: Vec<String>,
    rg: String,
}

impl RelOpts {
    fn new(discs: Vec<Vec<(&str, u64)>>) -> Self {
        Self {
            title: "Night Drive".into(),
            discs: discs.into_iter().map(|d| d.into_iter().map(|(t, s)| (t.to_string(), s)).collect()).collect(),
            ac: artist(),
            track_artist: None,
            status: "Official".into(),
            date: "2020-03-06".into(),
            country: "XW".into(),
            format: "Digital Media".into(),
            kind: "Album".into(),
            secondary: Vec::new(),
            rg: "dddddddd-0000-4000-8000-000000000001".into(),
        }
    }
}

fn rel(o: RelOpts) -> MbRelease {
    MbRelease {
        id: uid('b'),
        title: o.title,
        status: Some(o.status),
        date: Some(o.date),
        country: Some(o.country),
        artist_credit: Some(o.ac.clone()),
        release_group: Some(MbReleaseGroup {
            id: o.rg,
            primary_type: Some(o.kind),
            secondary_types: Some(o.secondary),
            first_release_date: Some("2020-03-06".into()),
            genres: Some(vec![
                MbTag { name: "synthwave".into(), count: Some(4.0) },
                MbTag { name: "electronic".into(), count: Some(2.0) },
                MbTag { name: "retro".into(), count: Some(9.0) },
            ]),
            ..Default::default()
        }),
        label_info: Some(vec![MbLabelInfo {
            catalog_number: Some("NC001".into()),
            label: Some(MbLabel { id: None, name: Some("Coastline Records".into()) }),
        }]),
        media: Some(
            o.discs
                .iter()
                .enumerate()
                .map(|(d, tracks)| MbMedium {
                    position: Some(d as u32 + 1),
                    format: Some(o.format.clone()),
                    track_count: Some(tracks.len() as u32),
                    tracks: Some(
                        tracks
                            .iter()
                            .enumerate()
                            .map(|(i, (title, sec))| {
                                let isrc: String =
                                    title.chars().filter(|c| c.is_alphanumeric() || *c == '_').take(3).collect::<String>().to_uppercase();
                                MbTrack {
                                    id: uid('e'),
                                    position: Some(i as u32 + 1),
                                    number: Some((i + 1).to_string()),
                                    title: Some(title.clone()),
                                    length: Some(*sec as f64 * 1000.0),
                                    artist_credit: Some(o.track_artist.map_or(o.ac.clone(), |f| f(title))),
                                    recording: Some(MbTrackRecording {
                                        id: rec_id(title),
                                        title: Some(title.clone()),
                                        length: Some(*sec as f64 * 1000.0),
                                        isrcs: Some(vec![format!("QZ{isrc}2000001")]),
                                        artist_credit: None,
                                    }),
                                }
                            })
                            .collect(),
                    ),
                    ..Default::default()
                })
                .collect(),
        ),
        ..Default::default()
    }
}

fn s(x: &str) -> Option<String> {
    Some(x.into())
}

fn input(rows: &[(&str, u64)], album_tags: TrackTags, jitter: u64, artist: &str) -> IdentifyInput {
    IdentifyInput {
        source: SourceKind::Import,
        album_tags,
        tracks: rows
            .iter()
            .enumerate()
            .map(|(i, (title, sec))| IdentifyTrackInput {
                index: i,
                duration_ms: sec * 1000 + jitter,
                tags: TrackTags { title: s(title), artist: s(artist), tracknumber: Some(i as u32 + 1), ..Default::default() },
                ..Default::default()
            })
            .collect(),
    }
}

fn q_of(inp: &IdentifyInput) -> Query {
    let tracks: Vec<(usize, TrackTags, f64)> = inp.tracks.iter().map(|t| (t.index, t.tags.clone(), t.duration_ms as f64)).collect();
    build_query(inp.source, &inp.album_tags, &tracks)
}

fn best(q: &Query, rs: &[&MbRelease]) -> Vec<Scored> {
    let mut v: Vec<Scored> = rs.iter().map(|r| score_release(q, r)).collect();
    v.sort_by(|a, b| b.s.partial_cmp(&a.s).unwrap());
    v
}

fn album_tags(album: &str, aa: &str) -> TrackTags {
    TrackTags { album: s(album), albumartist: s(aa), ..Default::default() }
}

fn base() -> Vec<(&'static str, u64)> {
    BASE.to_vec()
}

#[test]
fn picks_the_standard_edition_among_many() {
    let standard = rel(RelOpts::new(vec![base()]));
    let deluxe = rel(RelOpts {
        title: "Night Drive (Deluxe Edition)".into(),
        date: "2021-05-01".into(),
        ..RelOpts::new(vec![[BASE.to_vec(), BONUS.to_vec()].concat()])
    });
    let japan = rel(RelOpts {
        country: "JP".into(),
        format: "CD".into(),
        date: "2020-04-01".into(),
        ..RelOpts::new(vec![[BASE.to_vec(), vec![("Kyoto Rain", 201)]].concat()])
    });
    let vinyl = rel(RelOpts {
        format: "12\" Vinyl".into(),
        country: "GB".into(),
        date: "2020-06-01".into(),
        ..RelOpts::new(vec![BASE[..5].to_vec(), BASE[5..].to_vec()])
    });
    let bootleg = rel(RelOpts { status: "Bootleg".into(), country: "RU".into(), format: "CD-R".into(), ..RelOpts::new(vec![base()]) });
    let q = q_of(&input(&BASE, TrackTags { date: s("2020"), ..album_tags("Night Drive", "Neon Coast") }, 900, "Neon Coast"));
    let ranked = best(&q, &[&deluxe, &japan, &vinyl, &bootleg, &standard]);
    assert_eq!(ranked[0].release, standard);
    assert!(ranked[0].s > ranked[1].s);
    assert_eq!(ranked[0].parts.count, 1.0);
    assert_eq!(ranked[0].assignment.iter().map(|a| a.unwrap().j).collect::<Vec<_>>(), (0..10).collect::<Vec<_>>());
    assert_eq!(classify(&ranked[0]), MatchStatus::Auto);

    // the deluxe edition for a deluxe track list; bonus versions match the right recordings
    let qd = q_of(&input(&[BASE.to_vec(), BONUS.to_vec()].concat(), album_tags("Night Drive (Deluxe)", "Neon Coast"), 900, "Neon Coast"));
    let top = &best(&qd, &[&standard, &japan, &deluxe, &vinyl])[0];
    assert_eq!(top.release, deluxe);
    assert_eq!(classify(top), MatchStatus::Auto);
    assert_eq!(top.flat[top.assignment[10].unwrap().j].title, "Night Drive (Acoustic)");
    assert_eq!(top.flat[top.assignment[0].unwrap().j].title, "Night Drive");

    // multi-disc positions
    let mut rows = input(&BASE, album_tags("Night Drive", "Neon Coast"), 900, "Neon Coast");
    for (i, t) in rows.tracks.iter_mut().enumerate() {
        t.tags.discnumber = Some(if i < 5 { 1 } else { 2 });
        t.tags.tracknumber = Some((i % 5) as u32 + 1);
    }
    let sv = score_release(&q_of(&rows), &vinyl);
    assert_eq!(sv.assignment.iter().map(|a| sv.flat[a.unwrap().j].disc).collect::<Vec<_>>(), vec![1, 1, 1, 1, 1, 2, 2, 2, 2, 2]);
    assert_eq!(sv.flat.iter().map(|f| f.abs).collect::<Vec<_>>(), (1..=10).collect::<Vec<_>>());
}

#[test]
fn honours_media_and_country_tags() {
    let standard = rel(RelOpts::new(vec![base()]));
    let vinyl_flat = rel(RelOpts { format: "12\" Vinyl".into(), country: "GB".into(), ..RelOpts::new(vec![base()]) });
    let q = q_of(&input(
        &BASE,
        TrackTags { media: s("12\" Vinyl"), releasecountry: s("GB"), ..album_tags("Night Drive", "Neon Coast") },
        900,
        "Neon Coast",
    ));
    assert_eq!(best(&q, &[&standard, &vinyl_flat])[0].release, vinyl_flat);
}

#[test]
fn partial_albums_and_count_scores() {
    let standard = rel(RelOpts::new(vec![base()]));
    let deluxe =
        rel(RelOpts { title: "Night Drive (Deluxe Edition)".into(), ..RelOpts::new(vec![[BASE.to_vec(), BONUS.to_vec()].concat()]) });
    let q = q_of(&input(&BASE[..7], album_tags("Night Drive", "Neon Coast"), 900, "Neon Coast"));
    let top = &best(&q, &[&deluxe, &standard])[0];
    assert_eq!(top.release, standard);
    assert_eq!(top.parts.count, 0.7);
    let with_total = score_release(
        &q_of(&input(&BASE[..7], TrackTags { totaltracks: Some(10), ..album_tags("Night Drive", "Neon Coast") }, 900, "Neon Coast")),
        &standard,
    );
    assert_eq!(with_total.parts.count, 1.0);
}

#[test]
fn count_mismatch_and_wrong_track_lists_never_auto() {
    let q = q_of(&input(&BASE, album_tags("Night Drive", "Neon Coast"), 900, "Neon Coast"));
    let short = rel(RelOpts::new(vec![BASE[..6].to_vec()]));
    let sc = score_release(&q, &short);
    assert_eq!(sc.parts.count, 0.3);
    assert_eq!(sc.assignment.iter().filter(|a| a.is_some()).count(), 6);
    assert_ne!(classify(&sc), MatchStatus::Auto);
    let other = rel(RelOpts::new(vec![vec![
        ("Alpha", 100),
        ("Beta", 400),
        ("Gamma", 90),
        ("Delta", 500),
        ("Epsilon", 60),
        ("Zeta", 300),
        ("Eta", 120),
        ("Theta", 330),
        ("Iota", 80),
        ("Kappa", 420),
    ]]));
    let so = score_release(&q, &other);
    assert!(so.s_tracks < THRESHOLDS.auto_tracks);
    assert_ne!(classify(&so), MatchStatus::Auto);
}

#[test]
fn one_track_more_than_7s_off_is_review() {
    let standard = rel(RelOpts::new(vec![base()]));
    let rows: Vec<(&str, u64)> = BASE.iter().enumerate().map(|(i, (t, d))| (*t, if i == 3 { d + 12 } else { *d })).collect();
    let sc = score_release(&q_of(&input(&rows, album_tags("Night Drive", "Neon Coast"), 0, "Neon Coast")), &standard);
    assert_eq!(sc.max_delta_ms, 12_000.0);
    assert!(sc.s > THRESHOLDS.auto);
    assert_eq!(classify(&sc), MatchStatus::Review);
}

#[test]
fn album_beats_a_va_compilation_unless_tags_say_compilation() {
    let standard = rel(RelOpts::new(vec![base()]));
    let comp = rel(RelOpts {
        title: "Synthwave Summer 2020".into(),
        ac: va(),
        track_artist: Some(|_| artist()),
        secondary: vec!["Compilation".into()],
        rg: "dddddddd-0000-4000-8000-000000000002".into(),
        ..RelOpts::new(vec![base()])
    });
    let q = q_of(&input(&BASE, album_tags("Night Drive", "Neon Coast"), 900, "Neon Coast"));
    assert_eq!(best(&q, &[&comp, &standard])[0].release, standard);
    let qc = q_of(&input(&BASE, album_tags("Synthwave Summer 2020", "Various Artists"), 900, "Neon Coast"));
    assert!(qc.compilation);
    let top = &best(&qc, &[&standard, &comp])[0];
    assert_eq!(top.release, comp);
    assert_eq!(top.parts.albumartist, 1.0);
}

#[test]
fn isrc_or_recording_id_lifts_track_similarity() {
    let standard = rel(RelOpts::new(vec![base()]));
    let ft = flatten_release(&standard)[2].clone();
    let mut q = q_of(&input(&[("x", 100)], TrackTags::default(), 0, "Neon Coast"));
    q.tracks[0].tags = TrackTags { title: s("Completely Different"), isrc: Some(ft.isrcs[0].to_lowercase()), ..Default::default() };
    q.tracks[0].duration_ms = 100_000.0;
    assert!(track_sim(&q.tracks[0], &ft) >= 0.95);
    q.tracks[0].tags.isrc = None;
    assert!(track_sim(&q.tracks[0], &ft) < 0.5);
}

#[test]
fn classify_thresholds() {
    let ok = (0.82, 0.75, 0.8, 7000.0);
    assert_eq!(classify_parts(ok.0, ok.1, ok.2, ok.3), MatchStatus::Auto);
    assert_eq!(classify_parts(0.819, ok.1, ok.2, ok.3), MatchStatus::Review);
    assert_eq!(classify_parts(ok.0, 0.74, ok.2, ok.3), MatchStatus::Review);
    assert_eq!(classify_parts(ok.0, ok.1, 0.79, ok.3), MatchStatus::Review);
    assert_eq!(classify_parts(ok.0, ok.1, ok.2, 7001.0), MatchStatus::Review);
    assert_eq!(classify_parts(0.6, ok.1, ok.2, ok.3), MatchStatus::Review);
    assert_eq!(classify_parts(0.599, ok.1, ok.2, ok.3), MatchStatus::Unmatched);
}

fn singles() -> (MbRelease, MbRelease, MbRelease, MbRelease, MbRelease) {
    let album = rel(RelOpts::new(vec![base()]));
    let single =
        rel(RelOpts { title: "Glass Hours".into(), kind: "Single".into(), date: "2019-11-01".into(), ..RelOpts::new(vec![vec![BASE[1]]]) });
    let comp = rel(RelOpts {
        title: "Synthwave Summer 2020".into(),
        ac: va(),
        secondary: vec!["Compilation".into()],
        date: "2019-12-01".into(),
        ..RelOpts::new(vec![vec![BASE[3], BASE[1]]])
    });
    let live = rel(RelOpts {
        title: "Night Drive Live".into(),
        secondary: vec!["Live".into()],
        date: "2019-10-01".into(),
        ..RelOpts::new(vec![base()])
    });
    let promo =
        rel(RelOpts { kind: "Single".into(), status: "Promotion".into(), date: "2019-09-01".into(), ..RelOpts::new(vec![vec![BASE[1]]]) });
    (album, single, comp, live, promo)
}

fn single_q(tags: TrackTags) -> Query {
    let t = TrackTags { title: s("Glass Hours"), artist: s("Neon Coast"), ..Default::default() };
    let merged = TrackTags { album: tags.album.or(t.album.clone()), albumartist: tags.albumartist, ..t };
    build_query(SourceKind::Import, &TrackTags::default(), &[(0, merged, 187_000.0)])
}

fn order(q: &Query) -> Vec<String> {
    let (album, single, comp, live, promo) = singles();
    let mut v: Vec<(String, u32)> = [comp, live, promo, single, album]
        .iter()
        .map(|r| {
            (
                format!("{}{}", r.title, if r.status.as_deref() == Some("Promotion") { " (promo)" } else { "" }),
                singleton_tier(r, q, &rec_id("Glass Hours"), None),
            )
        })
        .collect();
    v.sort_by_key(|x| x.1);
    v.into_iter().map(|x| x.0).collect()
}

#[test]
fn singleton_prefers_the_official_album() {
    assert_eq!(
        order(&single_q(TrackTags::default())),
        vec!["Night Drive", "Glass Hours", "Night Drive Live", "Night Drive (promo)", "Synthwave Summer 2020"]
    );
}

#[test]
fn singleton_uses_the_tagged_album_first() {
    assert_eq!(order(&single_q(TrackTags { album: s("Glass Hours"), ..Default::default() }))[0], "Glass Hours");
    assert_eq!(
        order(&single_q(TrackTags { album: s("Synthwave Summer 2020"), albumartist: s("Various Artists"), ..Default::default() }))[0],
        "Synthwave Summer 2020"
    );
}

#[test]
fn store_sources_need_the_tagged_album_to_match_by_position() {
    let (album, ..) = singles();
    let mk = |tn: u32| {
        build_query(
            SourceKind::Tidal,
            &TrackTags::default(),
            &[(
                0,
                TrackTags {
                    title: s("Glass Hours"),
                    artist: s("Neon Coast"),
                    album: s("Night Drive"),
                    tracknumber: Some(tn),
                    ..Default::default()
                },
                187_000.0,
            )],
        )
    };
    let rec = rec_id("Glass Hours");
    assert!(singleton_tier(&album, &mk(7), &rec, Some(Origin::Text)) > 0);
    assert_eq!(singleton_tier(&album, &mk(2), &rec, Some(Origin::Text)), 0);
    assert_eq!(singleton_tier(&album, &mk(7), &rec, Some(Origin::Isrc)), 0);
}

// ---------- identify flow with a fake MusicBrainz client ----------

struct FakeMb {
    releases: HashMap<String, MbRelease>,
    album: MbRelease,
    single: MbRelease,
    calls: Mutex<Vec<String>>,
}

fn summary(r: &MbRelease) -> MbRelease {
    let mut s = r.clone();
    for m in s.media.iter_mut().flatten() {
        m.track = m.tracks.take();
    }
    s.score = Some(100.0);
    s
}

impl MbApi for FakeMb {
    fn release(&self, id: &str, _: Option<&Cancel>) -> Result<Option<MbRelease>> {
        self.calls.lock().push(format!("release {id}"));
        Ok(self.releases.get(id).cloned())
    }
    fn recording(&self, _: &str, _: Option<&Cancel>) -> Result<Option<MbRecording>> {
        Ok(None)
    }
    fn releases_by_barcode(&self, _: &str, _: Option<&Cancel>) -> Result<Vec<MbRelease>> {
        Ok(Vec::new())
    }
    fn recordings_by_isrc(&self, _: &str, _: Option<&Cancel>) -> Result<Vec<MbRecording>> {
        Ok(Vec::new())
    }
    fn search_releases(&self, album: &str, _: Option<&str>, _: u32, _: Option<usize>, _: Option<&Cancel>) -> Result<Vec<MbRelease>> {
        self.calls.lock().push(format!("search {album}"));
        Ok(if album_sim(Some(album), Some("Night Drive"), None) > 0.9 { vec![summary(&self.album)] } else { Vec::new() })
    }
    fn search_recordings(&self, title: &str, _: Option<&str>, _: u32, _: Option<&Cancel>) -> Result<Vec<MbRecording>> {
        self.calls.lock().push(format!("rec {title}"));
        Ok(vec![MbRecording {
            id: rec_id("Glass Hours"),
            title: "Glass Hours".into(),
            length: Some(187_000.0),
            score: Some(100.0),
            artist_credit: Some(artist()),
            releases: Some(vec![summary(&self.single), summary(&self.album)]),
            ..Default::default()
        }])
    }
}

fn fake() -> FakeMb {
    let album = rel(RelOpts::new(vec![base()]));
    let single =
        rel(RelOpts { title: "Glass Hours".into(), kind: "Single".into(), date: "2019-11-01".into(), ..RelOpts::new(vec![vec![BASE[1]]]) });
    let releases = [album.clone(), single.clone()].into_iter().map(|r| (r.id.clone(), r)).collect();
    FakeMb { releases, album, single, calls: Mutex::new(Vec::new()) }
}

fn run(mb: &FakeMb, inp: &IdentifyInput) -> valence_metadata::IdentifyResult {
    let fp = |_: &std::path::Path| None;
    let deps = IdentifyDeps { mb, acoustid: None, fingerprint: &fp };
    identify_release(&deps, inp, None).unwrap()
}

#[test]
fn fake_mb_album_auto_in_input_order() {
    let mb = fake();
    let mut inp = input(&BASE, album_tags("Night Drive", "Neon Coast"), 900, "Neon Coast");
    inp.tracks.reverse();
    let res = run(&mb, &inp);
    assert_eq!(res.status, MatchStatus::Auto);
    let a = &res.album_tags;
    assert_eq!(
        (
            a.album.as_deref(),
            a.albumartist.as_deref(),
            a.genre.as_deref(),
            a.releasetype.as_deref(),
            a.label.as_deref(),
            a.catalognumber.as_deref(),
            a.totaldiscs
        ),
        (Some("Night Drive"), Some("Neon Coast"), Some("Synthwave"), Some("album"), Some("Coastline Records"), Some("NC001"), Some(1))
    );
    let t0 = res.track_tags[0].clone().unwrap();
    assert_eq!((t0.title.as_deref(), t0.tracknumber, t0.totaltracks), (Some("Night Drive"), Some(1), Some(10)));
    let t9 = res.track_tags[9].clone().unwrap();
    assert_eq!((t9.title.as_deref(), t9.tracknumber), (Some("Harbor Lights"), Some(10)));
    assert_eq!(res.cover_art_urls.len(), 2);
}

#[test]
fn fake_mb_singleton_picks_the_album_over_the_earlier_single() {
    let mb = fake();
    let inp = IdentifyInput {
        source: SourceKind::Import,
        album_tags: TrackTags::default(),
        tracks: vec![IdentifyTrackInput {
            index: 0,
            duration_ms: 188_000,
            tags: TrackTags { title: s("Glass Hours"), artist: s("Neon Coast"), ..Default::default() },
            ..Default::default()
        }],
    };
    let res = run(&mb, &inp);
    assert_eq!(res.status, MatchStatus::Auto);
    assert_eq!(res.release.unwrap().release_id, mb.album.id);
    let t = res.track_tags[0].clone().unwrap();
    assert_eq!((t.title.as_deref(), t.tracknumber, t.totaltracks), (Some("Glass Hours"), Some(2), Some(10)));
}

#[test]
fn fake_mb_unmatched_and_review() {
    let mb = fake();
    let none = run(&mb, &input(&[("Nope", 100), ("Nada", 120)], album_tags("Unknown Thing", "Nobody"), 900, "Neon Coast"));
    assert_eq!(none.status, MatchStatus::Unmatched);
    assert_eq!(none.track_tags, vec![None, None]);
    assert_eq!(none.album_tags, TrackTags::default());
    let rv = run(&mb, &input(&BASE[..6], album_tags("Night Drive", "Neon Coast"), 9000, "Neon Coast"));
    assert_eq!(rv.status, MatchStatus::Review);
    assert_eq!(rv.album_tags.album.as_deref(), Some("Night Drive"));
    assert!(rv.track_tags.iter().all(Option::is_some));
}

#[test]
fn maps_a_va_compilation_and_multi_disc_formats() {
    let r = rel(RelOpts {
        title: "Synthwave Summer 2020".into(),
        ac: va(),
        track_artist: Some(|t| {
            if t == "Night Drive" {
                credit("Neon Coast", "aaaaaaaa-9999-4000-8000-000000000001")
            } else {
                credit("Other Artist", "aaaaaaaa-9999-4000-8000-000000000002")
            }
        }),
        format: "CD".into(),
        secondary: vec!["Compilation".into()],
        ..RelOpts::new(vec![BASE[..3].to_vec(), BASE[3..5].to_vec()])
    });
    let tags = album_tags_from_release(&r, None);
    assert_eq!(
        (
            tags.compilation,
            tags.albumartist.as_deref(),
            tags.releasetype.as_deref(),
            tags.releasestatus.as_deref(),
            tags.media.as_deref(),
            tags.totaldiscs,
            tags.genre.as_deref(),
            tags.originaldate.as_deref()
        ),
        (
            Some(true),
            Some("Various Artists"),
            Some("album; compilation"),
            Some("official"),
            Some("CD"),
            Some(2),
            Some("Synthwave"),
            Some("2020-03-06")
        )
    );
    assert_eq!(tags.musicbrainz_albumartistid, Some(vec![VA_ID.to_string()]));
    assert_eq!(format_summary(&r).as_deref(), Some("2×CD"));
    assert_eq!(release_type_label(&r).as_deref(), Some("Album + Compilation"));
    let ft = flatten_release(&r);
    assert_eq!(
        ft.iter().map(|f| format!("{}.{}/{}", f.disc, f.position, f.medium_count)).collect::<Vec<_>>(),
        vec!["1.1/3", "1.2/3", "1.3/3", "2.1/2", "2.2/2"]
    );
    let t0 = track_tags_from_release(&ft[0], None, tags.media.as_deref());
    assert_eq!(
        (t0.title.as_deref(), t0.artist.as_deref(), t0.discnumber, t0.tracknumber, t0.totaltracks),
        (Some("Night Drive"), Some("Neon Coast"), Some(1), Some(1), Some(3))
    );
    assert_eq!(track_tags_from_release(&ft[1], None, None).artist.as_deref(), Some("Other Artist"));
}

#[test]
fn keeps_the_input_isrc_when_the_recording_has_several() {
    let mut r = rel(RelOpts::new(vec![BASE[..1].to_vec()]));
    r.media.as_mut().unwrap()[0].tracks.as_mut().unwrap()[0].recording.as_mut().unwrap().isrcs =
        Some(vec!["AAA000000001".into(), "BBB000000002".into()]);
    let ft = flatten_release(&r).remove(0);
    assert_eq!(track_tags_from_release(&ft, Some("bbb000000002"), None).isrc.as_deref(), Some("BBB000000002"));
    assert_eq!(track_tags_from_release(&ft, Some("ZZZ"), None).isrc.as_deref(), Some("AAA000000001"));
}

#[test]
fn cover_art_release_then_release_group() {
    let r = rel(RelOpts::new(vec![base()]));
    assert_eq!(
        cover_art_urls(&r),
        vec![
            format!("https://coverartarchive.org/release/{}/front", r.id),
            "https://coverartarchive.org/release-group/dddddddd-0000-4000-8000-000000000001/front".to_string()
        ]
    );
    let no_front = MbRelease { cover_art_archive: Some(MbCoverArtArchive { front: Some(false), artwork: None }), ..r };
    assert_eq!(cover_art_urls(&no_front).len(), 1);
}
