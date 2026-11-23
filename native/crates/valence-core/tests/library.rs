//! Scanner, indexer, queries, lookup, playlists and organizer on real files (port of
//! `tests/unit/library.test.ts`).

mod common;

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use common::{GenFormat, gen_audio, have_ffmpeg};
use parking_lot::Mutex;
use unicode_normalization::UnicodeNormalization;
use valence_core::db::Db;
use valence_core::library::indexer::{FileStat, Indexer};
use valence_core::library::lookup::{BadgeQueryAlbum, BadgeQueryTrack, LibraryLookup};
use valence_core::library::organizer::{choose_rel_path, move_within_library, place_file, to_abs};
use valence_core::library::playlists::{PlaylistStore, static_id};
use valence_core::library::queries::*;
use valence_core::library::scanner::{ScanOptions, ScanResult, scan_library, walk_library};
use valence_core::model::*;
use valence_core::shared::path_template::{DEFAULT_TEMPLATE, RIP_TEMPLATE};
use valence_core::tags::{WriteOptions, probe_file, write_tags};

struct Lib {
    _sb: tempfile::TempDir,
    root: PathBuf,
    db: Db,
    ix: Mutex<Indexer>,
}

fn lib() -> Lib {
    let sb = tempfile::tempdir().expect("tmp");
    let root = sb.path().join("Music");
    std::fs::create_dir_all(&root).expect("mkdir");
    let db = Db::open(&sb.path().join("valence.db")).expect("db");
    let ix = Mutex::new(Indexer::new(&db.write()).expect("indexer"));
    Lib { _sb: sb, root, db, ix }
}

impl Lib {
    fn scan(&self, only: Option<Vec<String>>) -> ScanResult {
        let opts = ScanOptions { force: only.is_some(), only, concurrency: 4, stop: None };
        scan_library(&self.root, &self.db, &self.ix, &opts, &|_, _| {}).expect("scan")
    }

    fn mk(&self, rel: &str, tags: TrackTags, fmt: GenFormat) {
        let abs = to_abs(&self.root, rel);
        gen_audio(&abs, fmt, 2.0, 440, &[]);
        write_tags(&abs, &tags, &WriteOptions::default()).expect("tags");
    }

    fn paths(&self) -> Vec<String> {
        let conn = self.db.read();
        let mut stmt = conn.prepare("SELECT rel_path FROM tracks ORDER BY id").expect("stmt");
        stmt.query_map([], |r| r.get(0)).expect("q").collect::<Result<_, _>>().expect("rows")
    }
}

fn s(v: &str) -> Option<String> {
    Some(v.to_string())
}

#[test]
fn scanner_indexer_queries_lookup_and_playlists() {
    if !have_ffmpeg() {
        return;
    }
    let l = lib();
    l.mk(
        "Daft Punk/Discovery (2001)/One More Time.mp3",
        TrackTags {
            title: s("One More Time"),
            artist: s("Daft Punk"),
            albumartist: s("Daft Punk"),
            album: s("Discovery"),
            date: s("2001-03-12"),
            tracknumber: Some(1),
            totaltracks: Some(14),
            genre: s("House"),
            isrc: s("GBDUW0000053"),
            valence_id: s("v-1"),
            tidal_track_id: s("111"),
            tidal_album_id: s("900"),
            barcode: s("724384960650"),
            ..Default::default()
        },
        GenFormat::Mp3_320,
    );
    l.mk(
        "Daft Punk/Discovery (2001)/Aerodynamic.mp3",
        TrackTags {
            title: s("Aerodynamic"),
            artist: s("Daft Punk"),
            albumartist: s("Daft Punk"),
            album: s("Discovery"),
            date: s("2001"),
            tracknumber: Some(2),
            totaltracks: Some(14),
            genre: s("House"),
            valence_id: s("v-2"),
            ..Default::default()
        },
        GenFormat::Mp3_320,
    );
    l.mk(
        "Various Artists/Hits (2010)/Song A.mp3",
        TrackTags {
            title: s("Song A"),
            artist: s("Kaos & Ethos"),
            albumartist: s("Various Artists"),
            album: s("Hits"),
            date: s("2010"),
            compilation: Some(true),
            ..Default::default()
        },
        GenFormat::Mp3_320,
    );
    l.mk("Loose/whatever.flac", TrackTags { title: s("Loose Track"), artist: s("Someone"), ..Default::default() }, GenFormat::Flac16);
    std::fs::create_dir_all(l.root.join(".valence")).expect("mkdir");
    std::fs::write(l.root.join(".valence/x.mp3"), "not audio").expect("write");
    std::fs::write(l.root.join("Daft Punk/Discovery (2001)/One More Time.sync-conflict-20250101-000000-AAAAAAA.mp3"), "c").expect("write");
    std::fs::create_dir_all(l.root.join("Playlists")).expect("mkdir");
    std::fs::write(l.root.join("Playlists/Faves.m3u8"), "#EXTM3U\n../Daft Punk/Discovery (2001)/Aerodynamic.mp3\n").expect("write");

    // Walks, skipping .valence and collecting conflicts/playlists.
    let w = walk_library(&l.root, None).expect("walk");
    let mut files: Vec<String> = w.files.iter().map(|f| f.rel.clone()).collect();
    files.sort();
    assert_eq!(
        files,
        vec![
            "Daft Punk/Discovery (2001)/Aerodynamic.mp3",
            "Daft Punk/Discovery (2001)/One More Time.mp3",
            "Loose/whatever.flac",
            "Various Artists/Hits (2010)/Song A.mp3"
        ]
    );
    assert_eq!(w.conflicts.len(), 1);
    assert_eq!(w.playlists.iter().map(|p| p.rel.clone()).collect::<Vec<_>>(), vec!["Playlists/Faves.m3u8"]);

    // Indexes, and is incremental.
    let r1 = l.scan(None);
    assert_eq!(r1.added, 4);
    assert!(r1.errors.is_empty(), "{:?}", r1.errors);
    let r2 = l.scan(None);
    assert_eq!(r2.added + r2.updated + r2.removed, 0);
    assert_eq!(r2.unchanged, 4);
    let stats = library_stats(&l.db.read(), &l.root, false).expect("stats");
    assert_eq!((stats.tracks, stats.albums), (4, 3));

    // Queries with search.
    {
        let conn = l.db.read();
        let page = query_tracks(&conn, &TrackQuery { search: s("daft one"), ..Default::default() }).expect("q");
        assert_eq!(page.total, 1);
        assert_eq!(page.rows[0].title, "One More Time");
        assert_eq!(page.rows[0].year, Some(2001));
        let albums = query_albums(&conn, &AlbumQuery::default()).expect("albums");
        let disc = albums.iter().find(|a| a.title == "Discovery").expect("disc");
        assert_eq!((disc.track_count, disc.track_total, disc.genre.as_deref()), (2, Some(14), Some("House")));
        assert!(albums.iter().find(|a| a.title == "Hits").expect("hits").compilation);
        assert!(query_artists(&conn, &ArtistQuery::default()).expect("artists").iter().any(|a| a.name == "Various Artists"));
        let ordered: Vec<Option<u32>> = query_tracks(&conn, &TrackQuery { album_id: Some(disc.id), ..Default::default() })
            .expect("q")
            .rows
            .iter()
            .map(|r| r.track_no)
            .collect();
        assert_eq!(ordered, vec![Some(1), Some(2)]);
    }

    // In-library badges.
    let lookup = LibraryLookup::new(&l.db);
    let t = |f: fn(&mut BadgeQueryTrack)| {
        let mut q = BadgeQueryTrack::default();
        f(&mut q);
        q
    };
    assert_eq!(
        lookup
            .match_tracks(&[
                t(|q| q.tidal_track_id = s("111")),
                t(|q| q.isrc = s("gbduw0000053")),
                t(|q| {
                    q.title = s("aerodynamic");
                    q.artist = s("Daft Punk");
                    q.duration_ms = Some(2000.0)
                }),
                t(|q| {
                    q.title = s("Nope");
                    q.artist = s("X")
                }),
            ])
            .expect("match"),
        vec![true, true, true, false]
    );
    assert_eq!(
        lookup
            .match_tracks(&[t(|q| {
                q.title = s("One More Time (Radio Edit)");
                q.artist = s("Daft Punk")
            })])
            .expect("match"),
        vec![true]
    );
    let badge = |a: BadgeQueryAlbum| lookup.album_badge(&a).expect("badge");
    assert_eq!(
        badge(BadgeQueryAlbum { tidal_album_id: s("900"), track_count: Some(14), ..Default::default() }),
        InLibraryBadge { status: InLibraryStatus::Partial, have: 1, total: 14 }
    );
    assert_eq!(
        badge(BadgeQueryAlbum { title: s("Discovery"), album_artist: s("Daft Punk"), track_count: Some(2), ..Default::default() }),
        InLibraryBadge { status: InLibraryStatus::InLibrary, have: 2, total: 2 }
    );
    assert_eq!(
        badge(BadgeQueryAlbum { upc: s("724384960650"), track_count: Some(14), ..Default::default() }).status,
        InLibraryStatus::Partial
    );
    assert_eq!(
        badge(BadgeQueryAlbum { title: s("Homework"), album_artist: s("Daft Punk"), track_count: Some(16), ..Default::default() }).status,
        InLibraryStatus::Missing
    );
    assert_eq!(
        lookup.resolve(&t(|q| q.tidal_track_id = s("111"))).expect("resolve").as_deref(),
        Some("Daft Punk/Discovery (2001)/One More Time.mp3")
    );
    assert_eq!(lookup.artist_tracks(&["daft punk".into(), "Nobody".into(), String::new()]).expect("artists"), vec![2, 0, 0]);

    // Moves are detected by VALENCE_ID and keep the row id.
    let before = query_tracks(&l.db.read(), &TrackQuery { search: s("aerodynamic"), ..Default::default() }).expect("q").rows.remove(0);
    move_within_library(&l.root, &before.rel_path, "Daft Punk/Discovery (2001)/Aerodynamic (Moved).mp3").expect("move");
    let r = l.scan(None);
    let after = query_tracks(&l.db.read(), &TrackQuery { search: s("aerodynamic"), ..Default::default() }).expect("q").rows.remove(0);
    assert_eq!(after.id, before.id);
    assert_eq!(after.rel_path, "Daft Punk/Discovery (2001)/Aerodynamic (Moved).mp3");
    assert_eq!(r.added, 0);
    assert_eq!(r.moved.len(), 1);

    // Playlists: index, follow moves, smart rules, mirrors.
    let store = PlaylistStore::new(&l.db, &l.root);
    store.index_all().expect("index");
    store.path_moved("Daft Punk/Discovery (2001)/Aerodynamic.mp3", "Daft Punk/Discovery (2001)/Aerodynamic (Moved).mp3").expect("moved");
    let faves = store.list().expect("list").into_iter().find(|p| p.name == "Faves").expect("faves");
    assert_eq!(faves.id, static_id("Playlists/Faves.m3u8"));
    assert_eq!(store.items(&faves.id).expect("items"), vec!["Daft Punk/Discovery (2001)/Aerodynamic (Moved).mp3"]);
    let id = store.create("Road Trip", &["Loose/whatever.flac".to_string()]).expect("create");
    assert_eq!(id, "m3u-7b0aeb2ece0955c8", "the id the Electron build derives");
    assert!(std::fs::read_to_string(l.root.join("Playlists/Road Trip.m3u8")).expect("m3u").contains("../Loose/whatever.flac"));
    let rules: SmartRules =
        serde_json::from_value(serde_json::json!({ "match": "all", "rules": [{ "field": "genre", "op": "is", "value": "house" }] }))
            .expect("rules");
    let smart = store.save_smart("House", &rules, None).expect("smart");
    assert_eq!(store.items(&smart).expect("items").len(), 2);
    store
        .mirror("TIDAL Mix", "tidal:playlist:abc", &[t(|q| q.tidal_track_id = s("111")), t(|q| q.tidal_track_id = s("999"))])
        .expect("mirror");
    assert_eq!(store.list().expect("list").into_iter().find(|p| p.kind == PlaylistKind::Mirror).expect("mirror").count, 1);
    store.index_all().expect("index");
    let mut names: Vec<String> = store.list().expect("list").into_iter().map(|p| p.name).collect();
    names.sort();
    assert_eq!(names, vec!["Faves", "House", "Road Trip", "TIDAL Mix"]);

    // Mirrored playlists: rename keeps the link, an edit breaks it away.
    let docs = || {
        std::fs::read_dir(l.root.join(".valence/playlists"))
            .expect("docs")
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("mirror-"))
            .count()
    };
    store
        .mirror("Edit Me", "tidal:playlist:edit", &[t(|q| q.tidal_track_id = s("111")), t(|q| q.tidal_track_id = s("999"))])
        .expect("mirror");
    let m = store.list().expect("list").into_iter().find(|p| p.name == "Edit Me").expect("edit me");
    let docs_before = docs();
    assert_eq!(store.rename(&m.id, "Edited").expect("rename"), m.id);
    let renamed = store.list().expect("list").into_iter().find(|p| p.id == m.id).expect("renamed");
    assert_eq!(
        (renamed.kind, renamed.name.as_str(), renamed.rel_path.as_deref()),
        (PlaylistKind::Mirror, "Edited", Some("Playlists/Edited.m3u8"))
    );
    store.index_all().expect("index");
    assert_eq!(store.list().expect("list").into_iter().find(|p| p.id == m.id).map(|p| p.kind), Some(PlaylistKind::Mirror));
    let items = store.items(&m.id).expect("items");
    let new_id = store.add_items(&m.id, &["Loose/whatever.flac".to_string()]).expect("add");
    assert_ne!(new_id, m.id);
    assert_eq!(docs(), docs_before - 1);
    let edited = store.list().expect("list").into_iter().find(|p| p.id == new_id).expect("edited");
    assert_eq!((edited.kind, edited.name.as_str(), edited.source_key.as_deref()), (PlaylistKind::Static, "Edited", None));
    store.refresh_mirrors().expect("refresh");
    store.index_all().expect("index");
    let again = store.list().expect("list").into_iter().find(|p| p.rel_path.as_deref() == Some("Playlists/Edited.m3u8")).expect("again");
    assert_eq!((again.id.as_str(), again.kind), (new_id.as_str(), PlaylistKind::Static));
    let mut expected = items.clone();
    expected.push("Loose/whatever.flac".into());
    assert_eq!(store.items(&new_id).expect("items"), expected);
}

#[test]
fn organizer_collisions_casing_and_placement() {
    let sb = tempfile::tempdir().expect("tmp");
    let root = sb.path().join("lib1");
    let base = TrackTags {
        albumartist: s("Artist"),
        album: s("Album"),
        date: s("2020"),
        title: s("Intro"),
        totaldiscs: Some(2),
        ..Default::default()
    };
    std::fs::create_dir_all(root.join("Artist/Album (2020)")).expect("mkdir");
    std::fs::write(root.join("Artist/Album (2020)/Intro.mp3"), "x").expect("write");
    let none = |_: &str| false;
    let taken = HashSet::new();
    let choose = |t: &TrackTags, ext: &str| choose_rel_path(&root, t, ext, DEFAULT_TEMPLATE, &none, &taken);
    assert_eq!(choose(&TrackTags { discnumber: Some(2), ..base.clone() }, "mp3"), "Artist/Album (2020)/Intro (Disc 2).mp3");
    assert_eq!(
        choose(&TrackTags { totaldiscs: Some(1), artist: s("Guest"), ..base.clone() }, "mp3"),
        "Artist/Album (2020)/Intro (Guest).mp3"
    );
    assert_eq!(choose(&TrackTags { totaldiscs: Some(1), ..base.clone() }, "mp3"), "Artist/Album (2020)/Intro (2).mp3");
    assert_eq!(choose(&TrackTags { totaldiscs: Some(1), ..base.clone() }, "flac"), "Artist/Album (2020)/Intro.flac");

    let root2 = sb.path().join("lib2");
    std::fs::create_dir_all(root2.join("The Beatles/Abbey Road (1969)")).expect("mkdir");
    let t =
        TrackTags { albumartist: s("the beatles"), album: s("abbey road"), date: s("1969"), title: s("Something"), ..Default::default() };
    assert_eq!(choose_rel_path(&root2, &t, "mp3", DEFAULT_TEMPLATE, &none, &taken), "The Beatles/Abbey Road (1969)/Something.mp3");

    let root3 = sb.path().join("lib3");
    let src = sb.path().join("src.bin");
    std::fs::write(&src, "new").expect("write");
    std::fs::create_dir_all(root3.join("A/B")).expect("mkdir");
    std::fs::write(root3.join("A/B/T.mp3"), "old").expect("write");
    let err = place_file(&src, &root3, "A/B/T.mp3", None, false).expect_err("exists");
    assert!(err.to_string().contains("exists"));
    let mut re = || Ok("A/B/T (2).mp3".to_string());
    let r = place_file(&src, &root3, "A/B/T.mp3", Some(&mut re), false).expect("place");
    assert_eq!(r.rel_path, "A/B/T (2).mp3");
    assert_eq!(std::fs::read_to_string(root3.join("A/B/T.mp3")).expect("read"), "old");
    assert_eq!(std::fs::read_to_string(root3.join("A/B/T (2).mp3")).expect("read"), "new");
    assert!(src.exists());

    // A moved file goes back, leaving no temp file, when rechoose gives up.
    let root4 = sb.path().join("lib3b");
    let moved = sb.path().join("src-moved.bin");
    std::fs::write(&moved, "new").expect("write");
    std::fs::create_dir_all(root4.join("A")).expect("mkdir");
    std::fs::write(root4.join("A/T.mp3"), "old").expect("write");
    let mut give_up = || Err(valence_core::Error::Invalid("same video".into()));
    assert!(place_file(&moved, &root4, "A/T.mp3", Some(&mut give_up), true).is_err());
    let names: Vec<String> =
        std::fs::read_dir(root4.join("A")).expect("ls").flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(names, vec!["T.mp3"]);
    assert_eq!(std::fs::read_to_string(&moved).expect("read"), "new");

    // Rips live under their own top folder.
    let rip = TrackTags {
        title: s("Gourmet Race"),
        album: s("SiIvaGunner: Season 1"),
        albumartist: s("SiIvaGunner"),
        date: s("2016-02-01"),
        hq_rip: s("YouTube"),
        ..Default::default()
    };
    let lib5 = sb.path().join("lib5");
    assert_eq!(
        choose_rel_path(&lib5, &rip, "opus", RIP_TEMPLATE, &none, &taken),
        "High Quality Rips/SiIvaGunner - Season 1/Gourmet Race.opus"
    );
    assert_eq!(
        choose_rel_path(&lib5, &TrackTags { hq_rip: None, ..rip }, "opus", DEFAULT_TEMPLATE, &none, &taken),
        "SiIvaGunner/SiIvaGunner - Season 1 (2016)/Gourmet Race.opus"
    );
}

#[test]
fn renamed_to_another_unicode_normalization_keeps_one_row() {
    if !have_ffmpeg() {
        return;
    }
    let l = lib();
    let nfc = "SiIvaGunner/Rips (2025)/Littleroot Town - Pokémon Ruby.mp3".to_string();
    let nfd: String = nfc.nfd().collect();
    let abs = |r: &str| to_abs(&l.root, r);
    gen_audio(&abs(&nfc), GenFormat::Mp3_128, 1.0, 440, &[]);
    write_tags(
        &abs(&nfc),
        &TrackTags { title: s("Littleroot Town - Pokémon Ruby"), artist: s("SiIvaGunner"), valence_id: s("v-nfd"), ..Default::default() },
        &WriteOptions::default(),
    )
    .expect("tags");
    l.scan(None);
    let before: i64 = l.db.read().query_row("SELECT id FROM tracks", [], |r| r.get(0)).expect("id");
    std::fs::rename(abs(&nfc), abs(&nfd)).expect("rename");
    let names: Vec<String> = std::fs::read_dir(abs("SiIvaGunner/Rips (2025)"))
        .expect("ls")
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    if names != vec![nfd.rsplit('/').next().expect("name").to_string()] {
        // This filesystem normalizes names itself; nothing to test.
        return;
    }
    // The watcher reports both spellings in one batch.
    l.scan(Some(vec![nfc.clone(), nfd.clone()]));
    let rows: Vec<(i64, String)> =
        l.db.read()
            .prepare("SELECT id, rel_path FROM tracks")
            .expect("stmt")
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .expect("q")
            .collect::<Result<_, _>>()
            .expect("rows");
    assert_eq!(rows, vec![(before, nfd.clone())]);
    let again = l.scan(None);
    assert_eq!(again.added + again.removed, 0);

    // A leftover row an earlier version kept under the old spelling is dropped.
    let meta = std::fs::metadata(abs(&nfd)).expect("meta");
    let probe = probe_file(&abs(&nfd), true).expect("probe");
    {
        let conn = l.db.write();
        l.ix.lock().upsert(&conn, &nfc, &FileStat { size: meta.len() as i64, mtime_ms: 1 }, &probe, None, None).expect("upsert");
    }
    assert_eq!(l.paths().len(), 2);
    let r = l.scan(None);
    assert_eq!(r.removed, 1);
    assert_eq!(l.paths(), vec![nfd]);
}

#[test]
fn syncthing_conflict_copies_are_not_tracks() {
    if !have_ffmpeg() {
        return;
    }
    let l = lib();
    let rel = "SiIvaGunner/Rips (2025)/Lancer - DELTARUNE.opus";
    let copy = "SiIvaGunner/Rips (2025)/Lancer - DELTARUNE.sync-conflict-20261104-204122-UYQHYMI.opus";
    gen_audio(&to_abs(&l.root, rel), GenFormat::Opus, 1.0, 440, &[]);
    write_tags(
        &to_abs(&l.root, rel),
        &TrackTags { title: s("Lancer - DELTARUNE"), artist: s("SiIvaGunner"), valence_id: s("v-lancer"), ..Default::default() },
        &WriteOptions::default(),
    )
    .expect("tags");
    std::fs::copy(to_abs(&l.root, rel), to_abs(&l.root, copy)).expect("copy");
    l.scan(None);
    l.scan(Some(vec![copy.to_string()]));
    assert_eq!(l.paths(), vec![rel.to_string()]);
    // What earlier versions did: index the copy as a track of its own.
    let probe = probe_file(&to_abs(&l.root, copy), true).expect("probe");
    {
        let conn = l.db.write();
        l.ix.lock().upsert(&conn, copy, &FileStat { size: 1, mtime_ms: 1 }, &probe, None, None).expect("upsert");
    }
    assert_eq!(l.paths(), vec![rel.to_string(), copy.to_string()]);
    l.scan(None);
    assert_eq!(l.paths(), vec![rel.to_string()]);
    assert!(to_abs(&l.root, copy).exists());
}

#[test]
fn removes_rows_of_deleted_files_and_drops_empty_albums() {
    if !have_ffmpeg() {
        return;
    }
    let l = lib();
    let rel = "A/B/one.mp3";
    gen_audio(&to_abs(&l.root, rel), GenFormat::Mp3_128, 1.0, 440, &[]);
    write_tags(
        &to_abs(&l.root, rel),
        &TrackTags { title: s("One"), artist: s("A"), album: s("B"), ..Default::default() },
        &WriteOptions::default(),
    )
    .expect("tags");
    assert_eq!(l.scan(None).added, 1);
    std::fs::remove_file(to_abs(&l.root, rel)).expect("rm");
    let r = l.scan(Some(vec![rel.to_string()]));
    assert_eq!(r.removed, 1);
    let albums: i64 = l.db.read().query_row("SELECT count(*) FROM albums", [], |r| r.get(0)).expect("count");
    assert_eq!(albums, 0);
    let _ = Path::new("");
}
