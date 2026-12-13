//! Listening stats, similar tracks, the phone's played lists and rips as their own half of the
//! library (ports of `tests/unit/insights.test.ts`, `played-lists.test.ts`, `rips-library.test.ts`).

mod common;

use std::collections::{HashMap, HashSet};
use std::path::Path;

use chrono::{Local, TimeZone};
use common::{FixtureAlbum, FixtureTrack, insert_album, insert_play, insert_track, track_key};
use rusqlite::{Connection, params};
use valence_core::db::{in_tx, kv_get, migrate, open_db};
use valence_core::library::indexer::{FileStat, Indexer};
use valence_core::library::insights::{SeededRandom, format_label, listening_stats, local_day_key, similar_tracks, stats_range_start};
use valence_core::library::lookup::{BadgeQueryTrack, LibraryLookup};
use valence_core::library::playlists::smart_sql;
use valence_core::library::queries::*;
use valence_core::model::*;
use valence_core::tags::ProbeResult;

const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;

fn now() -> i64 {
    // Local noon, so whole-day offsets stay on the intended calendar day across DST changes.
    Local.with_ymd_and_hms(2026, 6, 15, 12, 0, 0).earliest().expect("date").timestamp_millis()
}

fn like(db: &Connection, kind: &str, key: &str, at: i64) {
    db.execute(
        "INSERT OR REPLACE INTO favorites(kind, item_key, liked, hlc, at) VALUES (?, ?, 1, ?, ?)",
        params![kind, key, format!("{at}-0000-x"), at],
    )
    .expect("like");
}

fn album_key(db: &Connection, id: i64) -> String {
    db.query_row("SELECT album_key FROM albums WHERE id = ?", [id], |r| r.get(0)).expect("key")
}

#[test]
fn listening_stats_summarize_a_range() {
    let db = open_db(Path::new(":memory:")).expect("db");
    let now = now();
    let al = |title: &str, artist: &str, genre: Option<&str>, year: Option<i64>, added: i64, hq: &str| {
        insert_album(&db, &FixtureAlbum { title, artist, genre, year, added_at: Some(added), hq_rip: hq, ..Default::default() })
    };
    let alpha = al("Alpha", "Artist A", Some("Rock"), Some(2000), 1, "");
    let beta = al("Beta", "Artist B", Some("Rock"), Some(2001), 2, "");
    let gamma = al("Gamma", "Artist C", Some("Jazz"), Some(1960), 3, "");
    let comp = al("Comp", "Various Artists", None, None, 4, "");
    let old = al("Old", "Artist F", None, None, 5, "");
    let never = al("Never", "Artist G", None, None, 6, "");
    let rip = al("Rips", "SiIvaGunner", None, None, 7, "SiIvaGunner");
    let flac = |rel, title, artist, album_id| FixtureTrack {
        rel,
        title,
        artist: Some(artist),
        album_id: Some(album_id),
        genre: Some("Rock"),
        codec: Some("flac"),
        lossless: true,
        bit_depth: Some(16),
        sample_rate: Some(44100),
        ..Default::default()
    };
    let a1 = insert_track(&db, &flac("A/Alpha/1.flac", "A One", "Artist A", alpha));
    insert_track(&db, &flac("A/Alpha/2.flac", "A Two", "Artist A", alpha));
    let b1 = insert_track(
        &db,
        &FixtureTrack {
            codec: Some("flac"),
            lossless: true,
            bit_depth: Some(24),
            sample_rate: Some(96000),
            genre: None,
            ..flac("B/Beta/1.flac", "B One", "Artist B", beta)
        },
    );
    let c1 = insert_track(
        &db,
        &FixtureTrack {
            rel: "C/Gamma/1.mp3",
            title: "C One",
            artist: Some("Artist C"),
            album_id: Some(gamma),
            valence_id: Some("v-c1"),
            ..Default::default()
        },
    );
    let d1 = insert_track(
        &db,
        &FixtureTrack {
            rel: "VA/Comp/1.mp3",
            title: "D One",
            artist: Some("Artist D feat. Someone"),
            album_artist: Some("Various Artists"),
            album_id: Some(comp),
            compilation: true,
            ..Default::default()
        },
    );
    let f1 = insert_track(
        &db,
        &FixtureTrack { rel: "F/Old/1.mp3", title: "F One", artist: Some("Artist F"), album_id: Some(old), ..Default::default() },
    );
    insert_track(
        &db,
        &FixtureTrack { rel: "G/Never/1.mp3", title: "G One", artist: Some("Artist G"), album_id: Some(never), ..Default::default() },
    );
    let rip_t = insert_track(
        &db,
        &FixtureTrack {
            rel: "Rips/1.opus",
            title: "Rip",
            artist: Some("SiIvaGunner"),
            album_id: Some(rip),
            hq_rip: "SiIvaGunner",
            codec: Some("opus"),
            bitrate: Some(160_000),
            ..Default::default()
        },
    );
    for i in 0..5 {
        insert_play(&db, &track_key(&db, a1), now - (1 + i * 20) * HOUR, 200_000, false, "fixture");
    }
    for i in 0..3 {
        insert_play(&db, &track_key(&db, b1), now - (2 + i * 20) * HOUR, 100_000, false, "fixture");
    }
    insert_play(&db, &track_key(&db, b1), now - 3 * HOUR, 5_000, true, "fixture");
    insert_play(&db, &track_key(&db, c1), now - 20 * DAY, 180_000, false, "fixture");
    insert_play(&db, &track_key(&db, d1), now - 2 * DAY, 180_000, false, "fixture");
    insert_play(&db, &track_key(&db, d1), now - 2 * DAY - HOUR, 180_000, false, "fixture");
    insert_play(&db, &track_key(&db, f1), now - 100 * DAY, 180_000, false, "fixture");
    insert_play(&db, &track_key(&db, f1), now - 101 * DAY, 180_000, false, "fixture");
    for i in 0..4 {
        insert_play(&db, &track_key(&db, rip_t), now - DAY - i * HOUR, 180_000, false, "fixture");
    }
    insert_play(&db, "v-gone", now - DAY, 180_000, false, "fixture");
    like(&db, "t", "v-c1", now - DAY);
    like(&db, "a", &album_key(&db, gamma), now - DAY);

    let lib = library_stats(&db, Path::new("/music"), false).expect("stats");
    let s = listening_stats(&db, StatsRange::Days7, lib.clone(), now).expect("listening");
    assert_eq!((s.plays, s.skips, s.distinct_tracks), (15, 1, 5));
    assert_eq!(s.library, lib);
    assert_eq!(s.ms, 5 * 200_000 + 3 * 100_000 + 5_000 + 2 * 180_000 + 4 * 180_000 + 180_000);
    assert_eq!(s.by_day.len(), 7);
    assert_eq!(s.by_day[6].day, local_day_key(now));
    assert_eq!(s.by_day[0].day, local_day_key(now - 6 * DAY));
    assert_eq!(s.by_day.iter().map(|d| d.plays).sum::<u32>(), 15);
    assert_eq!(s.by_hour.len(), 24);
    assert_eq!(s.by_hour.iter().sum::<u32>(), 15);
    assert_eq!(s.by_weekday.iter().sum::<u32>(), 15);
    use chrono::Timelike;
    let hour = Local.timestamp_millis_opt(now - HOUR).earliest().expect("t").hour() as usize;
    assert!(s.by_hour[hour] > 0);
    assert_eq!(s.top_tracks.iter().map(|t| t.track.id).collect::<Vec<_>>(), vec![a1, rip_t, b1, d1]);
    assert_eq!((s.top_tracks[1].plays, s.top_tracks[1].track.hq_rip.as_str()), (4, "SiIvaGunner"));
    assert_eq!(s.top_albums.iter().map(|a| (a.album.id, a.plays)).collect::<Vec<_>>(), vec![(alpha, 5), (rip, 4), (beta, 3), (comp, 2)]);
    assert_eq!(s.top_artists.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), vec!["Artist A", "SiIvaGunner", "Artist B", "Artist D"]);
    assert_eq!(s.distinct_artists, 4);
    assert_eq!(s.first_play, Some(now - 20 * HOUR * 4 - HOUR));
    assert_eq!(
        s.formats,
        vec![
            FormatCount { label: "MP3 320".into(), tracks: 4 },
            FormatCount { label: "FLAC".into(), tracks: 2 },
            FormatCount { label: "FLAC 24/96".into(), tracks: 1 }
        ]
    );
    let month = listening_stats(&db, StatsRange::Days30, lib.clone(), now).expect("month");
    assert_eq!((month.by_day.len(), month.plays), (30, 16));
    let all = listening_stats(&db, StatsRange::All, lib.clone(), now).expect("all");
    assert_eq!(all.plays, 18);
    assert_eq!(all.first_play, Some(now - 101 * DAY));
    assert_eq!(all.by_day[0].day, local_day_key(now - 101 * DAY));
    assert_eq!(all.by_day.len(), 102);
    assert_eq!(listening_stats(&db, StatsRange::Year, lib, now).expect("year").by_day.len(), 102);
    assert_eq!(
        stats_range_start(StatsRange::Days7, now),
        Local.with_ymd_and_hms(2026, 6, 9, 0, 0, 0).earliest().expect("d").timestamp_millis()
    );
    assert_eq!(format_label(Some("alac"), true, 24, 44100, 0), "ALAC 24/44.1");
    assert_eq!(format_label(Some("mp3"), false, 0, 44100, 318_000), "MP3 320");
}

struct Similar {
    db: Connection,
    ids: HashMap<String, Vec<i64>>,
}

fn similar_fixture() -> Similar {
    let db = open_db(Path::new(":memory:")).expect("db");
    let mut ids: HashMap<String, Vec<i64>> = HashMap::new();
    let mut add = |artist: &str, genre: &str, n: usize, year: i64| {
        let album = insert_album(
            &db,
            &FixtureAlbum { title: &format!("{artist} LP"), artist, genre: Some(genre), year: Some(year), ..Default::default() },
        );
        let list: Vec<i64> = (0..n)
            .map(|i| {
                insert_track(
                    &db,
                    &FixtureTrack {
                        rel: &format!("{artist}/{i}.mp3"),
                        title: &format!("{artist} song {i}"),
                        artist: Some(artist),
                        album_id: Some(album),
                        genre: Some(genre),
                        year: Some(year),
                        ..Default::default()
                    },
                )
            })
            .collect();
        ids.insert(artist.to_string(), list);
    };
    add("Seedy", "Shoegaze", 20, 1991);
    for a in ["Alt One", "Alt Two", "Alt Three", "Alt Four"] {
        add(a, "Shoegaze", 4, 1992);
    }
    for i in 0..30 {
        add(&format!("Elsewhere {i}"), "Polka", 3, 1970);
    }
    let comp = insert_album(&db, &FixtureAlbum { title: "Best Of", artist: "Seedy", ..Default::default() });
    let dupe = insert_track(
        &db,
        &FixtureTrack {
            rel: "Seedy/best/0.mp3",
            title: "Seedy Song 0",
            artist: Some("Seedy"),
            album_id: Some(comp),
            genre: Some("Shoegaze"),
            ..Default::default()
        },
    );
    ids.insert("dupe".into(), vec![dupe]);
    let rip = insert_album(&db, &FixtureAlbum { title: "Rip", artist: "Seedy", hq_rip: "SiIvaGunner", ..Default::default() });
    let rip_t = insert_track(
        &db,
        &FixtureTrack {
            rel: "Seedy/rip.mp3",
            title: "Seedy rip",
            artist: Some("Seedy"),
            album_id: Some(rip),
            genre: Some("Shoegaze"),
            hq_rip: "SiIvaGunner",
            ..Default::default()
        },
    );
    ids.insert("rip".into(), vec![rip_t]);
    Similar { db, ids }
}

#[test]
fn similar_tracks_pick_related_spread_and_never_repeat() {
    let f = similar_fixture();
    let ids = &f.ids;
    let seeds = vec![ids["Seedy"][0], ids["Seedy"][1]];
    let exclude: Vec<i64> = ids["Seedy"][2..6].to_vec();
    let out = similar_tracks(&f.db, &seeds, &exclude, 12, &mut SeededRandom::from_u32(1), now()).expect("similar");
    assert_eq!(out.len(), 12);
    assert_eq!(out.iter().collect::<HashSet<_>>().len(), 12);
    for id in seeds.iter().chain(&exclude).chain(&ids["dupe"]).chain(&ids["rip"]) {
        assert!(!out.contains(id));
    }
    let related: HashSet<i64> = ["Seedy", "Alt One", "Alt Two", "Alt Three", "Alt Four"].iter().flat_map(|a| ids[*a].clone()).collect();
    assert!(out.iter().filter(|id| related.contains(id)).count() >= 10);
    assert!(out.iter().filter(|id| ids["Seedy"].contains(id)).count() >= 3);

    // Artists are spread out: no artist twice within three picks.
    let artist_of: HashMap<i64, &String> = ids.iter().flat_map(|(a, list)| list.iter().map(move |id| (*id, a))).collect();
    for seed in 1..=5 {
        let out = similar_tracks(&f.db, &[ids["Seedy"][0]], &[], 15, &mut SeededRandom::from_u32(seed), now()).expect("similar");
        let names: Vec<&String> = out.iter().map(|id| artist_of[id]).collect();
        for w in names.windows(3) {
            assert_eq!(w.iter().collect::<HashSet<_>>().len(), 3, "{names:?}");
        }
    }

    // Edge cases.
    assert!(similar_tracks(&f.db, &[ids["Seedy"][0]], &[], 0, &mut SeededRandom::from_u32(1), now()).expect("s").is_empty());
    assert!(similar_tracks(&f.db, &[ids["Seedy"][0]], &[], 1000, &mut SeededRandom::from_u32(1), now()).expect("s").len() <= 200);
    assert_eq!(similar_tracks(&f.db, &[], &[], 5, &mut SeededRandom::from_u32(1), now()).expect("s").len(), 5);
    assert_eq!(similar_tracks(&f.db, &[999_999], &[], 5, &mut SeededRandom::from_u32(1), now()).expect("s").len(), 5);
}

#[test]
fn similar_tracks_are_fast_on_a_50k_library() {
    let big = open_db(Path::new(":memory:")).expect("db");
    in_tx(&big, || {
        for a in 0..2000 {
            let artist = format!("Artist {a}");
            let genre = format!("Genre {}", a % 40);
            let year = 1960 + (a % 60);
            let album = insert_album(
                &big,
                &FixtureAlbum {
                    title: &format!("Album {a}"),
                    artist: &artist,
                    genre: Some(&genre),
                    year: Some(year),
                    ..Default::default()
                },
            );
            for i in 0..25 {
                insert_track(
                    &big,
                    &FixtureTrack {
                        rel: &format!("{a}/{i}.mp3"),
                        title: &format!("Song {a}-{i}"),
                        artist: Some(&artist),
                        album_id: Some(album),
                        genre: Some(&genre),
                        year: Some(year),
                        ..Default::default()
                    },
                );
            }
        }
        for i in 0..2000 {
            insert_play(&big, &format!("path:{}/{}.mp3", i % 2000, i % 25), now() - i64::from(i) * HOUR, 180_000, false, "fixture");
        }
        for i in 0..500 {
            like(&big, "t", &format!("path:{}/{}.mp3", (i * 7) % 2000, i % 25), now() - DAY);
        }
        Ok(())
    })
    .expect("fixture");
    let seeds = [1, 2, 3, 26, 27];
    similar_tracks(&big, &seeds, &[], 20, &mut SeededRandom::from_u32(9), now()).expect("warm");
    let mut times = Vec::new();
    for i in 0..5 {
        let t0 = std::time::Instant::now();
        let out = similar_tracks(&big, &seeds, &[4, 5], 20, &mut SeededRandom::from_u32(i), now()).expect("similar");
        times.push(t0.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(out.len(), 20);
    }
    times.sort_by(|a, b| a.partial_cmp(b).expect("ord"));
    eprintln!("similar_tracks on 50k tracks: median {:.1} ms", times[2]);
    // The target is < 50 ms in release; debug builds of the test are slower.
    assert!(times[2] < 1500.0, "{times:?}");
}

fn probe(tags: TrackTags) -> ProbeResult {
    ProbeResult {
        tags,
        format: AudioFormat {
            container: "mpeg".into(),
            codec: "mp3".into(),
            lossless: false,
            bitrate: 320_000,
            sample_rate: 44100,
            bit_depth: 0,
            channels: 2,
            duration_ms: 180_000,
        },
        picture: None,
        tag_types: vec![],
    }
}

fn upsert(db: &Connection, ix: &mut Indexer, rel: &str, tags: TrackTags) {
    ix.upsert(db, rel, &FileStat { size: 1, mtime_ms: 1 }, &probe(tags), None, None).expect("upsert");
}

fn t(title: &str, artist: &str, albumartist: &str, album: &str) -> TrackTags {
    TrackTags {
        title: Some(title.into()),
        artist: Some(artist.into()),
        albumartist: Some(albumartist.into()),
        album: Some(album.into()),
        ..Default::default()
    }
}

#[test]
fn built_in_played_lists_and_history() {
    let db = open_db(Path::new(":memory:")).expect("db");
    let mut ix = Indexer::new(&db).expect("ix");
    for title in ["Alpha", "Bravo", "Charlie", "Delta"] {
        upsert(&db, &mut ix, &format!("Band/Album/{title}.mp3"), t(title, "Band", "Band", "Album"));
    }
    upsert(
        &db,
        &mut ix,
        "High Quality Rips/Volume 1/Echo.mp3",
        TrackTags { hq_rip: Some("SiIvaGunner".into()), ..t("Echo", "ripper", "SiIvaGunner", "Volume 1") },
    );
    ix.flush_albums(&db).expect("flush");
    let mut n = 0;
    let mut add = |key: &str, at: i64, skipped: i64, device: &str| {
        db.execute(
            "INSERT INTO plays (device_id, hlc, track_key, played_at, ms, completed, skipped) VALUES (?, ?, ?, ?, 60000, 1, ?)",
            params![device, format!("h{n}"), key, at, skipped],
        )
        .expect("play");
        n += 1;
    };
    add("path:Band/Album/Alpha.mp3", 1000, 0, "pc");
    add("path:Band/Album/Alpha.mp3", 2000, 0, "pc");
    add("path:Band/Album/Alpha.mp3", 3000, 0, "phone");
    add("path:Band/Album/Bravo.mp3", 5000, 0, "pc");
    add("path:Band/Album/Charlie.mp3", 4000, 1, "pc");
    add("path:High Quality Rips/Volume 1/Echo.mp3", 6000, 0, "pc");
    add("path:Gone/Old song.mp3", 7000, 0, "pc");

    let most = query_tracks(&db, &TrackQuery { played: Some(PlayedFilter::Most), ..Default::default() }).expect("most");
    assert_eq!(most.rows.iter().map(|r| (r.title.as_str(), r.play_count)).collect::<Vec<_>>(), vec![("Alpha", 3), ("Bravo", 1)]);
    assert_eq!(most.total, 2);
    let titles = |q: TrackQuery| query_tracks(&db, &q).expect("q").rows.into_iter().map(|r| r.title).collect::<Vec<_>>();
    assert_eq!(titles(TrackQuery { played: Some(PlayedFilter::Recent), ..Default::default() }), vec!["Bravo", "Alpha"]);
    assert_eq!(
        titles(TrackQuery { played: Some(PlayedFilter::Recent), collection: Some(LibraryCollection::All), ..Default::default() }),
        vec!["Echo", "Bravo", "Alpha"]
    );
    assert_eq!(titles(TrackQuery { played: Some(PlayedFilter::Never), ..Default::default() }), vec!["Charlie", "Delta"]);
    let h = listening_history(&db, 300).expect("history");
    assert_eq!(
        h.iter().map(|e| (e.track.title.as_str(), e.played_at, e.device_id.as_str())).collect::<Vec<_>>(),
        vec![("Echo", 6000, "pc"), ("Bravo", 5000, "pc"), ("Alpha", 3000, "phone"), ("Alpha", 2000, "pc"), ("Alpha", 1000, "pc")]
    );
    assert_eq!(listening_history(&db, 2).expect("history").len(), 2);

    // Recently and most played stop at 100 songs.
    let big = open_db(Path::new(":memory:")).expect("db");
    let mut bix = Indexer::new(&big).expect("ix");
    for i in 0..130 {
        let rel = format!("A/B/Song {i:03}.mp3");
        upsert(&big, &mut bix, &rel, t(&format!("Song {i}"), "A", "A", "B"));
        big.execute(
            "INSERT INTO plays (device_id, hlc, track_key, played_at, ms, completed, skipped) VALUES ('pc', ?, ?, ?, 1, 1, 0)",
            params![format!("h{i}"), format!("path:{rel}"), i],
        )
        .expect("play");
    }
    bix.flush_albums(&big).expect("flush");
    assert_eq!(query_tracks(&big, &TrackQuery { played: Some(PlayedFilter::Recent), ..Default::default() }).expect("q").total, 100);
    assert_eq!(
        query_tracks(&big, &TrackQuery { played: Some(PlayedFilter::Most), offset: Some(90), limit: Some(50), ..Default::default() })
            .expect("q")
            .rows
            .len(),
        10
    );
}

fn rips_library() -> Connection {
    let db = open_db(Path::new(":memory:")).expect("db");
    let mut ix = Indexer::new(&db).expect("ix");
    upsert(
        &db,
        &mut ix,
        "Toby Fox/Undertale (2015)/MEGALOVANIA.mp3",
        TrackTags {
            genre: Some("Soundtrack".into()),
            isrc: Some("USX1".into()),
            date: Some("2015".into()),
            ..t("MEGALOVANIA", "Toby Fox", "Toby Fox", "Undertale")
        },
    );
    upsert(
        &db,
        &mut ix,
        "High Quality Rips/SiIvaGunner: Season 2/MEGALOVANIA.opus",
        TrackTags {
            genre: Some(RIP_GENRE.into()),
            hq_rip: Some("YouTube".into()),
            youtube_video_id: Some("abc123".into()),
            rip_game: Some("UNDERTALE".into()),
            composer: Some("Toby Fox".into()),
            isrc: Some("USX1".into()),
            ..t("MEGALOVANIA", "SiIvaGunner", "SiIvaGunner", "SiIvaGunner: Season 2")
        },
    );
    upsert(
        &db,
        &mut ix,
        "High Quality Rips/Volume 1/Snow halation.mp3",
        TrackTags {
            genre: Some(RIP_GENRE.into()),
            hq_rip: Some("SiIvaGunner".into()),
            gdrive_file_id: Some("drive1".into()),
            hqr_release: Some("hqr:folder1".into()),
            ..t("Snow halation", "ripper", "SiIvaGunner", "Volume 1")
        },
    );
    ix.flush_albums(&db).expect("flush");
    db
}

#[test]
fn rips_stay_out_of_the_main_library() {
    let db = rips_library();
    let rows = |q: TrackQuery| query_tracks(&db, &q).expect("q");
    let main = rows(TrackQuery::default());
    assert_eq!(main.rows.iter().map(|r| r.title.as_str()).collect::<Vec<_>>(), vec!["MEGALOVANIA"]);
    assert_eq!(main.rows[0].hq_rip, "");
    let mut rips: Vec<String> =
        rows(TrackQuery { collection: Some(LibraryCollection::Rips), ..Default::default() }).rows.into_iter().map(|r| r.rel_path).collect();
    rips.sort();
    assert_eq!(rips, vec!["High Quality Rips/SiIvaGunner: Season 2/MEGALOVANIA.opus", "High Quality Rips/Volume 1/Snow halation.mp3"]);
    let yt = rows(TrackQuery { collection: Some(LibraryCollection::Rips), rip_kinds: Some(vec!["YouTube".into()]), ..Default::default() });
    assert_eq!(yt.rows.len(), 1);
    assert_eq!(
        (yt.rows[0].rip_game.as_deref(), yt.rows[0].composer.as_deref(), yt.rows[0].youtube_video_id.as_deref()),
        (Some("UNDERTALE"), Some("Toby Fox"), Some("abc123"))
    );
    assert_eq!(rows(TrackQuery { collection: Some(LibraryCollection::All), ..Default::default() }).total, 3);
    assert_eq!(rows(TrackQuery { search: Some("megalovania".into()), ..Default::default() }).total, 1);

    assert_eq!(rip_games(&db).expect("games"), vec![RipGameRow { name: "UNDERTALE".into(), track_count: 1, art_hash: None }]);
    assert_eq!(
        rows(TrackQuery { rip_game: Some("undertale".into()), ..Default::default() })
            .rows
            .into_iter()
            .map(|r| r.rel_path)
            .collect::<Vec<_>>(),
        vec!["High Quality Rips/SiIvaGunner: Season 2/MEGALOVANIA.opus"]
    );

    let main_s = search_library(&db, "megalovania", LibraryCollection::Main).expect("search");
    assert_eq!(main_s.tracks.iter().map(|t| t.rel_path.as_str()).collect::<Vec<_>>(), vec!["Toby Fox/Undertale (2015)/MEGALOVANIA.mp3"]);
    assert_eq!((main_s.track_total, main_s.games.len()), (1, 0));
    let rips_s = search_library(&db, "megalovania", LibraryCollection::Rips).expect("search");
    assert_eq!(
        rips_s.tracks.iter().map(|t| t.rel_path.as_str()).collect::<Vec<_>>(),
        vec!["High Quality Rips/SiIvaGunner: Season 2/MEGALOVANIA.opus"]
    );
    assert!(rips_s.artists.is_empty() && rips_s.albums.is_empty());
    assert_eq!(search_library(&db, "megalovania", LibraryCollection::All).expect("search").track_total, 2);
    assert_eq!(
        search_library(&db, "under", LibraryCollection::Rips).expect("search").games,
        vec![RipGameRow { name: "UNDERTALE".into(), track_count: 1, art_hash: None }]
    );

    let season = query_albums(
        &db,
        &AlbumQuery { collection: Some(LibraryCollection::Rips), rip_kinds: Some(vec!["YouTube".into()]), ..Default::default() },
    )
    .expect("albums");
    assert_eq!((season.len(), season[0].title.as_str(), season[0].hq_rip.as_str()), (1, "SiIvaGunner: Season 2", "YouTube"));
    assert_eq!(rows(TrackQuery { album_id: Some(season[0].id), ..Default::default() }).total, 1);
    assert_eq!(
        query_albums(&db, &AlbumQuery::default()).expect("a").iter().map(|a| a.title.as_str()).collect::<Vec<_>>(),
        vec!["Undertale"]
    );
    assert_eq!(
        query_artists(&db, &ArtistQuery::default()).expect("a").iter().map(|a| a.name.as_str()).collect::<Vec<_>>(),
        vec!["Toby Fox"]
    );
    assert_eq!(
        query_genres(&db, &GenreQuery::default()).expect("g").iter().map(|g| g.name.as_str()).collect::<Vec<_>>(),
        vec!["Soundtrack"]
    );
    assert_eq!(
        query_genres(&db, &GenreQuery { collection: Some(LibraryCollection::Rips) })
            .expect("g")
            .iter()
            .map(|g| g.name.as_str())
            .collect::<Vec<_>>(),
        vec![RIP_GENRE]
    );
    let st = library_stats(&db, Path::new("/lib"), false).expect("stats");
    assert_eq!((st.tracks, st.albums, st.rip_tracks, st.rip_albums), (1, 1, 2, 2));

    let run = |rules: serde_json::Value| -> Vec<String> {
        let (sql, params) = smart_sql(&serde_json::from_value(rules).expect("rules"), 0);
        let mut stmt = db.prepare(&sql).expect("stmt");
        stmt.query_map(rusqlite::params_from_iter(params.iter()), |r| r.get(0)).expect("q").collect::<Result<_, _>>().expect("rows")
    };
    assert_eq!(
        run(serde_json::json!({ "match": "all", "rules": [{ "field": "title", "op": "contains", "value": "MEGALOVANIA" }] })),
        vec!["Toby Fox/Undertale (2015)/MEGALOVANIA.mp3"]
    );
    assert_eq!(run(serde_json::json!({ "match": "all", "rules": [{ "field": "hqRip", "op": "isNot", "value": "" }] })).len(), 2);
    assert_eq!(
        run(serde_json::json!({ "match": "all", "rules": [{ "field": "hqRip", "op": "is", "value": "SiIvaGunner" }] })),
        vec!["High Quality Rips/Volume 1/Snow halation.mp3"]
    );
}

#[test]
fn badges_never_count_a_rip_and_rip_search_matches_games() {
    let db = rips_library();
    let file = tempfile::NamedTempFile::new().expect("tmp");
    // LibraryLookup works on a Db handle: copy the in-memory fixture into a file database.
    db.execute("VACUUM INTO ?1", [file.path().to_string_lossy()]).expect("vacuum");
    let handle = valence_core::db::Db::open(file.path()).expect("db");
    let lookup = LibraryLookup::new(&handle);
    let q = |title: &str, artist: &str| BadgeQueryTrack {
        title: Some(title.into()),
        artist: Some(artist.into()),
        duration_ms: Some(180_000.0),
        ..Default::default()
    };
    assert_eq!(lookup.resolve(&q("Snow halation", "ripper")).expect("resolve"), None);
    assert_eq!(
        lookup.resolve(&q("MEGALOVANIA", "Toby Fox")).expect("resolve").as_deref(),
        Some("Toby Fox/Undertale (2015)/MEGALOVANIA.mp3")
    );

    let mut ix = Indexer::new(&db).expect("ix");
    upsert(
        &db,
        &mut ix,
        "High Quality Rips/SiIvaGunner: Season 3/Route 1.opus",
        TrackTags {
            genre: Some(RIP_GENRE.into()),
            hq_rip: Some("YouTube".into()),
            youtube_video_id: Some("def456".into()),
            rip_game: Some("Pokémon Red and Blue".into()),
            composer: Some("Junichi Masuda".into()),
            ..t("Route 1 (Beta Mix) - Pokémon Red and Blue", "SiIvaGunner", "SiIvaGunner", "SiIvaGunner: Season 3")
        },
    );
    ix.flush_albums(&db).expect("flush");
    let s = |text: &str, c: LibraryCollection| search_library(&db, text, c).expect("search");
    assert_eq!(
        s("pokemon red", LibraryCollection::Rips).games.iter().map(|g| (g.name.as_str(), g.track_count)).collect::<Vec<_>>(),
        vec![("Pokémon Red and Blue", 1)]
    );
    assert_eq!(
        s("pokemon", LibraryCollection::Rips).tracks.iter().map(|t| t.rip_game.clone()).collect::<Vec<_>>(),
        vec![Some("Pokémon Red and Blue".to_string())]
    );
    assert_eq!(s("BLU", LibraryCollection::Rips).games.len(), 1);
    assert!(s("ed", LibraryCollection::Rips).games.is_empty());
    assert!(s("pokemon", LibraryCollection::Main).games.is_empty());
    assert_eq!(s("pokemon", LibraryCollection::Main).track_total, 0);
    assert!(s("route", LibraryCollection::Rips).albums.is_empty());
    assert_eq!(
        s("season 3", LibraryCollection::Rips).albums.iter().map(|a| a.title.as_str()).collect::<Vec<_>>(),
        vec!["SiIvaGunner: Season 3"]
    );
    assert_eq!(
        s("season", LibraryCollection::Rips).albums.iter().map(|a| a.title.as_str()).collect::<Vec<_>>(),
        vec!["SiIvaGunner: Season 2", "SiIvaGunner: Season 3"]
    );
    assert_eq!(s("season", LibraryCollection::Rips).track_total, 2);
    assert_eq!(s("megalovania", LibraryCollection::Main).albums.iter().map(|a| a.title.as_str()).collect::<Vec<_>>(), vec!["Undertale"]);
}

#[test]
fn unfinished_albums_are_finished_on_next_start() {
    let db = open_db(Path::new(":memory:")).expect("db");
    // Tracks saved, then the app closed before their albums were brought up to date.
    let mut ix = Indexer::new(&db).expect("ix");
    upsert(
        &db,
        &mut ix,
        "High Quality Rips/SGFR Presents - LazyTunes/1.mp3",
        TrackTags {
            genre: Some(RIP_GENRE.into()),
            hq_rip: Some("SGFR".into()),
            date: Some("2026".into()),
            ..t("12345678910abcdefghij", "SGFR", "SiIvaGunner", "SGFR Presents: LazyTunes")
        },
    );
    assert_eq!(
        query_albums(&db, &AlbumQuery::default()).expect("a").iter().map(|a| a.title.as_str()).collect::<Vec<_>>(),
        vec!["SGFR Presents: LazyTunes"]
    );
    Indexer::new(&db).expect("ix");
    assert!(query_albums(&db, &AlbumQuery::default()).expect("a").is_empty());
    let rips = query_albums(&db, &AlbumQuery { collection: Some(LibraryCollection::Rips), ..Default::default() }).expect("a");
    assert_eq!((rips[0].title.as_str(), rips[0].hq_rip.as_str(), rips[0].year), ("SGFR Presents: LazyTunes", "SGFR", Some(2026)));
}

#[test]
fn schema_upgrade_adds_rip_columns_and_requests_a_full_rescan() {
    let db = Connection::open_in_memory().expect("db");
    db.execute_batch(valence_core::db::MIGRATIONS[0]).expect("v1");
    db.pragma_update(None, "user_version", 1).expect("version");
    db.execute("INSERT INTO tracks (rel_path, path_key, size, mtime_ms, added_at, scanned_at) VALUES ('a.mp3', 'a.mp3', 1, 1, 1, 1)", [])
        .expect("insert");
    migrate(&db).expect("migrate");
    assert_eq!(valence_core::db::user_version(&db).expect("v"), valence_core::db::MIGRATIONS.len() as i64);
    let (hq, yt): (String, Option<String>) =
        db.query_row("SELECT hq_rip, youtube_video_id FROM tracks", [], |r| Ok((r.get(0)?, r.get(1)?))).expect("row");
    assert_eq!((hq.as_str(), yt), ("", None));
    assert_eq!(kv_get::<i64>(&db, "library.fullRescanPending"), Some(1));
}
