//! Favorites (port of `tests/unit/favorites.test.ts`): per-device logs merged last-writer-wins by
//! HLC, liked flags on rows and queries, the smart-playlist rule, and album paging.

mod common;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use common::{FixtureAlbum, FixtureTrack, insert_album, insert_track, track_key};
use parking_lot::Mutex;
use rusqlite::Connection;
use valence_core::db::open_db;
use valence_core::library::playlists::smart_sql;
use valence_core::library::queries::*;
use valence_core::model::*;
use valence_core::sync::device_log::DeviceLog;
use valence_core::sync::favorites::{FavoriteCode, FavoritesLog, artist_favorite_key};
use valence_core::sync::hlc::HlcClock;

struct Device {
    db: Connection,
    favs: FavoritesLog,
    t: Arc<AtomicU64>,
}

fn device(root: &Path, id: &str, start: u64) -> Device {
    let db = open_db(Path::new(":memory:")).expect("db");
    let t = Arc::new(AtomicU64::new(start));
    let t2 = t.clone();
    let clock = Arc::new(Mutex::new(HlcClock::with_now(id, Arc::new(move || t2.load(Ordering::SeqCst)))));
    let favs = FavoritesLog::new(&db, DeviceLog::new(root, id, clock.clone()), clock).expect("favs");
    Device { db, favs, t }
}

fn liked(db: &Connection, kind: &str, key: &str) -> Option<i64> {
    db.query_row("SELECT liked FROM favorites WHERE kind = ? AND item_key = ?", [kind, key], |r| r.get(0)).ok()
}

fn keys(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn favorites_sync_between_devices() {
    let sb = tempfile::tempdir().expect("tmp");
    let root = sb.path().join("Music");
    let a = device(&root, "deva0000000000", 1_000_000);
    let b = device(&root, "devb0000000000", 1_000_000);

    // One event per change; re-liking changes nothing and logs nothing.
    assert_eq!(a.favs.set(&a.db, FavoriteCode::Track, &keys(&["v-1", "v-1", ""]), true, None).expect("set"), 1);
    assert_eq!(a.favs.set(&a.db, FavoriteCode::Track, &keys(&["v-1"]), true, None).expect("set"), 0);
    let file = root.join(".valence/devices/deva0000000000/favorites.jsonl");
    let lines: Vec<serde_json::Value> =
        std::fs::read_to_string(&file).expect("log").trim().lines().map(|l| serde_json::from_str(l).expect("json")).collect();
    assert_eq!(lines.len(), 1);
    assert_eq!((lines[0]["kind"].as_str(), lines[0]["k"].as_str(), lines[0]["on"].as_i64()), (Some("t"), Some("v-1"), Some(1)));
    assert!(lines[0]["hlc"].is_string());
    // Key order matches JSON.stringify({ hlc, kind, k, on }).
    let raw = std::fs::read_to_string(&file).expect("log");
    assert!(raw.starts_with("{\"hlc\":\"") && raw.contains("\",\"kind\":\"t\",\"k\":\"v-1\",\"on\":1}"), "{raw}");

    // Ingest and converge last-writer-wins.
    assert_eq!(b.favs.ingest(&b.db, &root).expect("ingest"), 1);
    assert_eq!(liked(&b.db, "t", "v-1"), Some(1));
    assert_eq!(b.favs.ingest(&b.db, &root).expect("ingest"), 0);
    assert_eq!(a.favs.ingest(&a.db, &root).expect("ingest"), 0);
    b.t.fetch_add(10_000, Ordering::SeqCst);
    b.favs.set(&b.db, FavoriteCode::Track, &keys(&["v-1"]), false, None).expect("set");
    assert_eq!(a.favs.ingest(&a.db, &root).expect("ingest"), 1);
    assert_eq!(liked(&a.db, "t", "v-1"), Some(0));

    // Concurrent toggles: the later HLC wins on both devices.
    a.t.fetch_add(50_000, Ordering::SeqCst);
    b.t.fetch_add(20_000, Ordering::SeqCst);
    a.favs.set(&a.db, FavoriteCode::Album, &keys(&["album-x"]), true, None).expect("set");
    b.favs.set(&b.db, FavoriteCode::Album, &keys(&["album-x"]), true, None).expect("set");
    b.favs.set(&b.db, FavoriteCode::Album, &keys(&["album-x"]), false, None).expect("set");
    a.favs.ingest(&a.db, &root).expect("ingest");
    b.favs.ingest(&b.db, &root).expect("ingest");
    assert_eq!(liked(&a.db, "a", "album-x"), Some(1));
    assert_eq!(liked(&b.db, "a", "album-x"), Some(1));

    // A toggle after seeing everything sorts last, even with a clock far behind.
    b.t.store(5, Ordering::SeqCst);
    b.favs.set(&b.db, FavoriteCode::Album, &keys(&["album-x"]), false, None).expect("set");
    a.favs.ingest(&a.db, &root).expect("ingest");
    assert_eq!(liked(&a.db, "a", "album-x"), Some(0));
    assert_eq!(liked(&b.db, "a", "album-x"), Some(0));
    let c = device(&root, "devc0000000000", 1);
    c.favs.ingest(&c.db, &root).expect("ingest");
    c.favs.set(&c.db, FavoriteCode::Album, &keys(&["album-x"]), true, None).expect("set");
    a.favs.ingest(&a.db, &root).expect("ingest");
    assert_eq!(liked(&a.db, "a", "album-x"), Some(1));

    // A like follows a renamed path-keyed track, keeping when it was liked, on every device.
    a.t.fetch_add(1000, Ordering::SeqCst);
    a.favs.set(&a.db, FavoriteCode::Track, &keys(&["path:Old/Song.mp3"]), true, None).expect("set");
    let at = FavoritesLog::get(&a.db, FavoriteCode::Track, "path:Old/Song.mp3").expect("get").expect("row").at;
    b.favs.ingest(&b.db, &root).expect("ingest");
    a.t.fetch_add(1000, Ordering::SeqCst);
    assert!(a.favs.move_key(&a.db, FavoriteCode::Track, "path:Old/Song.mp3", "path:New/Song.mp3").expect("move"));
    let moved = FavoritesLog::get(&a.db, FavoriteCode::Track, "path:New/Song.mp3").expect("get").expect("row");
    assert!(moved.liked && moved.at == at);
    assert!(!FavoritesLog::get(&a.db, FavoriteCode::Track, "path:Old/Song.mp3").expect("get").expect("row").liked);
    b.favs.ingest(&b.db, &root).expect("ingest");
    let on_b = FavoritesLog::get(&b.db, FavoriteCode::Track, "path:New/Song.mp3").expect("get").expect("row");
    assert!(on_b.liked && on_b.at == at);
    assert!(!a.favs.move_key(&a.db, FavoriteCode::Track, "path:Nope.mp3", "path:Other.mp3").expect("move"));
    assert_eq!(artist_favorite_key("  Beyoncé "), artist_favorite_key("BEYONCÉ"));
}

fn album_key(db: &Connection, id: i64) -> String {
    db.query_row("SELECT album_key FROM albums WHERE id = ?", [id], |r| r.get(0)).expect("album key")
}

#[test]
fn liked_rows_queries_rules_and_paging() {
    let sb = tempfile::tempdir().expect("tmp");
    let root = sb.path().join("Music");
    let dev = device(&root, "dev10000000000", 2_000_000_000_000);
    let db = &dev.db;
    let favs = &dev.favs;
    let album = |title: &str, artist: &str, year: Option<i64>, added: i64, hq: &str| {
        insert_album(db, &FixtureAlbum { title, artist, year, added_at: Some(added), hq_rip: hq, ..Default::default() })
    };
    let disc = album("Discovery", "Daft Punk", Some(2001), 10, "");
    let home = album("Homework", "Daft Punk", Some(1997), 20, "");
    let ram = album("Random Access Memories", "Daft Punk", Some(2013), 30, "");
    let rip = album("Rip Album", "SiIvaGunner", None, 40, "SiIvaGunner");
    for i in 0..25 {
        album(&format!("Filler {i:02}"), &format!("Zed {i}"), None, 100 + i, "");
    }
    let tr = |rel: &str, title: &str, alb: &str, album_id: i64, vid: Option<&str>, no: Option<i64>, hq: &str, artist: &str| {
        insert_track(
            db,
            &FixtureTrack {
                rel,
                title,
                artist: Some(artist),
                album: Some(alb),
                album_id: Some(album_id),
                valence_id: vid,
                track_no: no,
                hq_rip: hq,
                ..Default::default()
            },
        )
    };
    let omt = tr("Daft Punk/Discovery/One More Time.mp3", "One More Time", "Discovery", disc, Some("v-omt"), Some(1), "", "Daft Punk");
    let aero = tr("Daft Punk/Discovery/Aerodynamic.mp3", "Aerodynamic", "Discovery", disc, None, Some(2), "", "Daft Punk");
    let da = tr("Daft Punk/Homework/Da Funk.mp3", "Da Funk", "Homework", home, None, None, "", "Daft Punk");
    let gl = tr("Daft Punk/RAM/Get Lucky.mp3", "Get Lucky", "Random Access Memories", ram, None, None, "", "Daft Punk");
    let rip_t = tr("SiIvaGunner/Rip/Rip.mp3", "Rip", "Rip Album", rip, None, None, "SiIvaGunner", "SiIvaGunner");
    let fillers: Vec<(i64, String, String)> = db
        .prepare("SELECT id, title, album_artist FROM albums WHERE title LIKE 'Filler%'")
        .expect("stmt")
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .expect("q")
        .collect::<Result<_, _>>()
        .expect("rows");
    for (id, title, artist) in &fillers {
        tr(&format!("Fill/{id}.mp3"), &format!("Fill {id}"), title, *id, None, None, "", artist);
    }
    insert_track(
        db,
        &FixtureTrack { rel: "Beyoncé/Lemonade/Formation.mp3", title: "Formation", artist: Some("Beyoncé"), ..Default::default() },
    );

    // Liked tracks, most recently liked first.
    let tick = || dev.t.fetch_add(1000, Ordering::SeqCst) + 1000;
    tick();
    favs.set(db, FavoriteCode::Track, &[track_key(db, aero)], true, None).expect("set");
    tick();
    favs.set(db, FavoriteCode::Track, &[track_key(db, omt), track_key(db, rip_t)], true, None).expect("set");
    let now = tick();
    favs.set(db, FavoriteCode::Track, &[track_key(db, gl)], true, None).expect("set");
    let a = track_by_id(db, aero).expect("q").expect("row");
    assert!(a.liked && a.liked_at == Some(now as i64 - 2000));
    let d = track_by_id(db, da).expect("q").expect("row");
    assert!(!d.liked && d.liked_at.is_none());
    let q = query_tracks(db, &TrackQuery { liked: Some(true), ..Default::default() }).expect("q");
    assert_eq!(q.total, 4);
    assert_eq!(q.rows[0].id, gl);
    assert_eq!(q.rows.last().map(|r| r.id), Some(aero));
    assert!(q.rows.iter().any(|r| r.id == rip_t));
    assert_eq!(
        query_tracks(db, &TrackQuery { liked: Some(true), collection: Some(LibraryCollection::Main), ..Default::default() })
            .expect("q")
            .total,
        3
    );
    let sorted = query_tracks(
        db,
        &TrackQuery { liked: Some(true), sort: Some(TrackSort { key: TrackSortKey::Title, dir: SortDir::Asc }), ..Default::default() },
    )
    .expect("q");
    assert_eq!(sorted.rows[0].title, "Aerodynamic");
    let by_liked =
        query_tracks(db, &TrackQuery { sort: Some(TrackSort { key: TrackSortKey::LikedAt, dir: SortDir::Desc }), ..Default::default() })
            .expect("q");
    assert_eq!(by_liked.rows[0].id, gl);
    favs.set(db, FavoriteCode::Track, &[track_key(db, gl)], false, None).expect("set");
    assert_eq!(query_tracks(db, &TrackQuery { liked: Some(true), ..Default::default() }).expect("q").total, 3);

    // Albums and artists.
    tick();
    favs.set(db, FavoriteCode::Album, &[album_key(db, home)], true, None).expect("set");
    tick();
    favs.set(db, FavoriteCode::Album, &[album_key(db, disc)], true, None).expect("set");
    let artists: Vec<String> = ["daft punk", "BEYONCÉ", "Not In Library"].iter().map(|n| artist_favorite_key(n)).collect();
    favs.set(db, FavoriteCode::Artist, &artists, true, None).expect("set");
    let liked_albums = query_albums(db, &AlbumQuery { liked: Some(true), ..Default::default() }).expect("q");
    assert_eq!(liked_albums.iter().map(|a| a.id).collect::<Vec<_>>(), vec![disc, home]);
    assert!(liked_albums.iter().all(|a| a.liked));
    assert!(!query_albums(db, &AlbumQuery::default()).expect("q").iter().find(|a| a.id == ram).expect("ram").liked);
    assert_eq!(
        query_albums(db, &AlbumQuery { liked: Some(true), sort: Some(AlbumSort::Year), ..Default::default() })
            .expect("q")
            .iter()
            .map(|a| a.id)
            .collect::<Vec<_>>(),
        vec![disc, home]
    );
    let all_artists = query_artists(db, &ArtistQuery::default()).expect("q");
    assert!(all_artists.iter().find(|a| a.name == "Daft Punk").expect("dp").liked);
    assert!(all_artists.iter().find(|a| a.name == "Beyoncé").expect("b").liked);
    assert!(!all_artists.iter().find(|a| a.name.starts_with("Zed")).expect("z").liked);
    let mut liked_names: Vec<String> =
        query_artists(db, &ArtistQuery { liked: Some(true), ..Default::default() }).expect("q").into_iter().map(|a| a.name).collect();
    liked_names.sort();
    assert_eq!(liked_names, vec!["Beyoncé".to_string(), "Daft Punk".to_string()]);
    let fc = |c| favorite_counts(db, c).expect("counts");
    assert_eq!(fc(LibraryCollection::All), FavoriteCounts { tracks: 3, albums: 2, artists: 2 });
    assert_eq!(fc(LibraryCollection::Main), FavoriteCounts { tracks: 2, albums: 2, artists: 2 });
    assert_eq!(fc(LibraryCollection::Rips), FavoriteCounts { tracks: 1, albums: 0, artists: 0 });
    favs.set(db, FavoriteCode::Album, &[album_key(db, rip)], true, None).expect("set");
    favs.set(db, FavoriteCode::Artist, &[artist_favorite_key("SiIvaGunner")], true, None).expect("set");
    assert_eq!(fc(LibraryCollection::Rips), FavoriteCounts { tracks: 1, albums: 1, artists: 1 });
    assert_eq!(fc(LibraryCollection::All), FavoriteCounts { tracks: 3, albums: 3, artists: 3 });
    assert_eq!(
        query_albums(db, &AlbumQuery { liked: Some(true), collection: Some(LibraryCollection::Rips), ..Default::default() })
            .expect("q")
            .iter()
            .map(|a| a.id)
            .collect::<Vec<_>>(),
        vec![rip]
    );
    favs.set(db, FavoriteCode::Album, &[album_key(db, rip)], false, None).expect("set");
    favs.set(db, FavoriteCode::Artist, &[artist_favorite_key("SiIvaGunner")], false, None).expect("set");

    // The liked smart rule (rips stay out unless a rule asks for them).
    let run = |value: bool, op: SmartOp| -> Vec<String> {
        let rules = SmartRules {
            match_: SmartMatch::All,
            rules: vec![SmartRule { field: SmartField::Liked, op, value: serde_json::Value::Bool(value), value2: None }],
            sort: Some(SmartSort::LikedAt),
            limit: None,
        };
        let (sql, params) = smart_sql(&rules, 0);
        let mut stmt = db.prepare(&sql).expect("stmt");
        stmt.query_map(rusqlite::params_from_iter(params.iter()), |r| r.get(0)).expect("q").collect::<Result<_, _>>().expect("rows")
    };
    assert_eq!(
        run(true, SmartOp::Is),
        vec!["Daft Punk/Discovery/One More Time.mp3".to_string(), "Daft Punk/Discovery/Aerodynamic.mp3".to_string()]
    );
    assert!(!run(false, SmartOp::Is).contains(&"Daft Punk/Discovery/Aerodynamic.mp3".to_string()));
    assert!(run(false, SmartOp::Is).contains(&"Daft Punk/Homework/Da Funk.mp3".to_string()));
    let (mut x, mut y) = (run(true, SmartOp::IsNot), run(false, SmartOp::Is));
    x.sort();
    y.sort();
    assert_eq!(x, y);

    // Album pages with stable totals.
    let all = query_albums(db, &AlbumQuery::default()).expect("q");
    assert_eq!(all.len(), 28);
    let mut seen = Vec::new();
    for offset in (0..40).step_by(10) {
        let page = query_albums_page(db, &AlbumQuery { offset: Some(offset), limit: Some(10), ..Default::default() }).expect("page");
        assert_eq!(page.total, 28);
        seen.extend(page.rows.iter().map(|a| a.id));
    }
    assert_eq!(seen, all.iter().map(|a| a.id).collect::<Vec<_>>());
    assert_eq!(
        query_albums_page(db, &AlbumQuery { offset: Some(100), limit: Some(10), ..Default::default() }).expect("page"),
        AlbumsPage { rows: vec![], total: 28 }
    );
    let lp = query_albums_page(db, &AlbumQuery { liked: Some(true), limit: Some(1), ..Default::default() }).expect("page");
    assert_eq!((lp.total, lp.rows[0].id), (2, disc));
    assert_eq!(
        query_albums_page(db, &AlbumQuery { collection: Some(LibraryCollection::Rips), ..Default::default() }).expect("page").total,
        1
    );
    assert_eq!(
        query_albums_page(
            db,
            &AlbumQuery { search: Some("filler".into()), limit: Some(5), sort: Some(AlbumSort::Title), ..Default::default() }
        )
        .expect("page")
        .total,
        25
    );
    insert_album(db, &FixtureAlbum { title: "Empty", artist: "Nobody", ..Default::default() });
    assert_eq!(query_albums_page(db, &AlbumQuery { limit: Some(1), ..Default::default() }).expect("page").total, 28);
}
