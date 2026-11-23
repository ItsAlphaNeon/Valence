//! The public `Library` handle end to end on a sandbox library (port of the service-level parts of
//! the TypeScript tests, plus `tests/integration/shared-valence-id.test.ts` and
//! `tests/unit/art-original.test.ts`).

mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::{GenFormat, gen_audio, gen_image, have_ffmpeg};
use valence_core::library::derived_valence_id;
use valence_core::library::organizer::to_abs;
use valence_core::model::*;
use valence_core::tags::{ArtworkChange, WriteOptions, probe_file, write_tags};
use valence_core::{Core, EnvOptions};

const DEVICE: &str = "0123456789abcdef";

struct Sandbox {
    dir: tempfile::TempDir,
    core: Core,
}

impl Sandbox {
    fn root(&self) -> PathBuf {
        self.core.env.library_root.clone()
    }

    fn place(&self, rel: &str, fmt: GenFormat, secs: f64, freq: u32, tags: &TrackTags) -> PathBuf {
        let abs = to_abs(&self.root(), rel);
        gen_audio(&abs, fmt, secs, freq, &[]);
        write_tags(&abs, tags, &WriteOptions::default()).expect("tags");
        abs
    }
}

fn sandbox() -> Sandbox {
    let dir = tempfile::tempdir().expect("tmp");
    let opts = EnvOptions {
        library_root: Some(dir.path().join("Music")),
        data_dir: Some(dir.path().join("data")),
        archive_dir: Some(dir.path().join("Archive")),
        inbox_dir: Some(dir.path().join("Inbox")),
        device_id: Some(DEVICE.into()),
        app_version: Some("0.0.0-test".into()),
    };
    let core = Core::open_idle(opts).expect("core");
    Sandbox { dir, core }
}

fn s(v: &str) -> Option<String> {
    Some(v.to_string())
}

fn album_tags(title: &str, n: u32) -> TrackTags {
    TrackTags {
        title: s(title),
        artist: s("Band"),
        albumartist: s("Band"),
        album: s("Record"),
        date: s("2020"),
        tracknumber: Some(n),
        totaltracks: Some(2),
        genre: s("Rock"),
        ..Default::default()
    }
}

#[test]
fn library_handle_end_to_end() {
    if !have_ffmpeg() {
        return;
    }
    let sb = sandbox();
    let lib = sb.core.library.clone();
    let events = lib.subscribe();
    let art = std::fs::read(gen_image(&sb.dir.path().join("cover.jpg"), 700, "orange")).expect("art");
    let one =
        sb.place("Band/Record (2020)/One.mp3", GenFormat::Mp3_320, 2.0, 440, &TrackTags { valence_id: s("v-one"), ..album_tags("One", 1) });
    write_tags(
        &one,
        &TrackTags { valence_id: s("v-one"), ..album_tags("One", 1) },
        &WriteOptions { artwork: ArtworkChange::Set(Some(Artwork { data: art.clone(), mime: "image/jpeg".into() })), clean: true },
    )
    .expect("art");
    sb.place("Band/Record (2020)/Two.flac", GenFormat::Flac16, 2.0, 550, &album_tags("Two", 2));

    let summary = lib.rescan(false).expect("rescan");
    assert_eq!((summary.added, summary.errors.len()), (2, 0));
    assert!(events.try_iter().any(|e| matches!(e, LibraryEvent::Changed(LibraryChange { full: true, .. }))));
    let stats = lib.stats().expect("stats");
    assert_eq!((stats.tracks, stats.albums, stats.artists), (2, 1, 1));
    let page = lib.tracks(&TrackQuery::default()).expect("tracks");
    assert_eq!(page.rows.iter().map(|t| t.title.as_str()).collect::<Vec<_>>(), vec!["One", "Two"]);
    let ids: Vec<i64> = lib.track_ids(&TrackQuery::default()).expect("ids");
    assert_eq!(ids.len(), 2);
    let album = lib.album(page.rows[0].album_id.expect("album id")).expect("album").expect("detail");
    assert_eq!((album.album.title.as_str(), album.tracks.len(), album.album.year), ("Record", 2, Some(2020)));
    let hash = album.album.art_hash.clone().expect("art hash");

    // Art: cached thumbnails, the full-size original, the tint color.
    let thumb = lib.art_path(&hash, 300).expect("art").expect("path");
    assert!(thumb.ends_with(format!("{hash}-300.jpg")));
    let img = image::open(&thumb).expect("decode");
    assert_eq!((img.width(), img.height()), (300, 300));
    let full = lib.art_path(&hash, 0).expect("art").expect("full");
    assert_eq!(std::fs::read(&full).expect("read"), art);
    let color = lib.art_color(&hash).expect("color");
    assert!(color.r > 200 && color.b < 80, "{color:?}");
    assert_eq!(lib.art_original(album.album.id).expect("orig").map(|o| o.source), Some(ArtSource::Embedded));
    // An archived cover-original wins over the embedded picture.
    let archived = sb.dir.path().join("Archive/Band/Record (2020)/cover-original.png");
    std::fs::create_dir_all(archived.parent().expect("parent")).expect("mkdir");
    std::fs::write(&archived, b"\x89PNG not really").expect("write");
    assert_eq!(lib.art_original(album.album.id).expect("orig"), Some(ArtOriginal { path: archived, source: ArtSource::Archive }));
    assert_eq!(lib.art_path("ffffffffffffffffffff", 64).expect("art"), None);

    // Play items, plays and the history.
    let items = lib.play_items(&ids).expect("items");
    assert_eq!(items[0].path, one);
    assert_eq!(items[0].id, format!("t{}", ids[0]));
    lib.record_play(&RecordPlay { track_id: ids[0], played_at: 1_700_000_000_000, ms: 1999.6, completed: true, skipped: false })
        .expect("play");
    let h = lib.history(None).expect("history");
    assert_eq!((h.len(), h[0].track.id, h[0].device_id.as_str()), (1, ids[0], DEVICE));
    let log = sb.root().join(format!(".valence/devices/{DEVICE}/plays-2023-11.jsonl"));
    let line = std::fs::read_to_string(&log).expect("plays log");
    assert!(line.ends_with("\",\"k\":\"v-one\",\"at\":1700000000000,\"ms\":2000,\"c\":1,\"s\":0}\n"), "{line}");
    assert_eq!(lib.track(ids[0]).expect("t").expect("row").play_count, 1);

    // Ratings are written into the files.
    lib.set_rating(&[ids[0], ids[1]], 4).expect("rating");
    assert_eq!(probe_file(&one, false).expect("probe").tags.rating, Some(4));
    assert_eq!(lib.track(ids[1]).expect("t").expect("row").rating, 4);

    // Likes (tracks, albums, artists).
    lib.set_liked(&SetLikedRequest::Track { ids: vec![ids[0]] }, true).expect("like");
    lib.set_liked(&SetLikedRequest::Album { ids: vec![album.album.id] }, true).expect("like album");
    lib.set_liked(&SetLikedRequest::Artist { names: vec!["BAND".into()] }, true).expect("like artist");
    assert_eq!(lib.favorite_counts(LibraryCollection::All).expect("counts"), FavoriteCounts { tracks: 1, albums: 1, artists: 1 });

    // Playlists.
    let pid = lib.create_playlist("Road Trip", &[ids[1], ids[0]]).expect("create");
    assert_eq!(lib.playlist_tracks(&pid).expect("pt").iter().map(|t| t.id).collect::<Vec<_>>(), vec![ids[1], ids[0]]);
    let pid2 = lib.set_playlist_items(&pid, &[ids[0]]).expect("set");
    assert_eq!(pid2, pid);
    let renamed = lib.rename_playlist(&pid, "Night Drive").expect("rename");
    assert!(sb.root().join("Playlists/Night Drive.m3u8").exists());
    assert!(!sb.root().join("Playlists/Road Trip.m3u8").exists());
    let rules: SmartRules = serde_json::from_value(
        serde_json::json!({ "match": "all", "rules": [{ "field": "rating", "op": "gt", "value": 3 }], "limit": 50 }),
    )
    .expect("rules");
    let smart = lib.save_smart_playlist("Top Rated", &rules, None).expect("smart");
    let list = lib.playlists().expect("list");
    assert_eq!(list.iter().find(|p| p.id == smart).map(|p| p.count), Some(2));
    let doc = std::fs::read_to_string(sb.root().join(format!(".valence/playlists/{smart}.json"))).expect("doc");
    assert!(doc.contains("\"limit\": 50") && !doc.contains("50.0"), "{doc}");
    lib.delete_playlist(&renamed).expect("delete");
    assert!(!sb.root().join("Playlists/Night Drive.m3u8").exists());

    // Get Info: a new title moves the file, keeps the row, plays, like and playlist entry.
    let pl = lib.create_playlist("Keep", &[ids[1]]).expect("pl");
    let before_two = lib.track(ids[1]).expect("t").expect("row");
    lib.set_liked(&SetLikedRequest::Track { ids: vec![ids[1]] }, true).expect("like two");
    lib.record_play(&RecordPlay { track_id: ids[1], played_at: 1_700_000_100_000, ms: 500.0, completed: false, skipped: true })
        .expect("skip");
    let mut patch = TagPatch::new();
    patch.insert("title".into(), serde_json::json!("Deux"));
    patch.insert("genre".into(), serde_json::Value::Null);
    let res = lib.edit_tags(&EditTagsRequest { ids: vec![ids[1]], patch }).expect("edit");
    assert_eq!((res.updated, res.moved, res.errors.len()), (1, 1, 0));
    let after = lib.track(ids[1]).expect("t").expect("row");
    assert_eq!(
        (after.id, after.title.as_str(), after.rel_path.as_str(), after.genre.clone()),
        (ids[1], "Deux", "Band/Record (2020)/Deux.flac", None)
    );
    assert_eq!(after.added_at, before_two.added_at);
    assert!(after.liked, "a path-keyed like follows the rename");
    assert!(!sb.root().join("Band/Record (2020)/Two.flac").exists());
    assert_eq!(lib.playlist_tracks(&pl).expect("pl").iter().map(|t| t.id).collect::<Vec<_>>(), vec![ids[1]]);
    let tags = lib.get_tags(ids[1]).expect("tags").expect("info");
    assert_eq!((tags.tags.title.as_deref(), tags.tags.genre.clone(), tags.has_art), (Some("Deux"), None, false));

    // A new album title moves both tracks; the liked album follows to its new key.
    let mut patch = TagPatch::new();
    patch.insert("album".into(), serde_json::json!("Renamed Record"));
    let res = lib.edit_tags(&EditTagsRequest { ids: ids.clone(), patch }).expect("edit album");
    assert_eq!(res.moved, 2);
    let new_album = lib.albums(&AlbumQuery::default()).expect("albums");
    assert_eq!(new_album.len(), 1);
    assert_eq!((new_album[0].title.as_str(), new_album[0].liked), ("Renamed Record", true));
    assert!(sb.root().join("Band/Renamed Record (2020)/One.mp3").exists());
    assert!(!sb.root().join("Band/Record (2020)").exists(), "the empty folder is pruned");

    // Artwork edits.
    let res = lib.set_artwork(&[ids[1]], Some(Artwork { data: art.clone(), mime: "image/jpeg".into() })).expect("art");
    assert_eq!(res.updated, 1);
    assert!(lib.get_tags(ids[1]).expect("tags").expect("info").has_art);
    lib.set_artwork(&[ids[1]], None).expect("remove art");
    assert!(!lib.get_tags(ids[1]).expect("tags").expect("info").has_art);

    // Search, artists, genres, stats.
    assert_eq!(lib.search("deux", LibraryCollection::Main).expect("search").track_total, 1);
    assert_eq!(lib.artists(&ArtistQuery::default()).expect("artists")[0].name, "Band");
    let ls = lib.listening_stats(StatsRange::All).expect("stats");
    assert_eq!((ls.plays, ls.skips), (1, 1));
    assert!(lib.similar(&[ids[0]], &[], 5).expect("similar").contains(&ids[1]));
    lib.stop();
}

#[test]
fn files_sharing_a_valence_id_get_their_own() {
    if !have_ffmpeg() {
        return;
    }
    const SHARED: &str = "db5d0583-a073-4e60-a6da-4bc0ea408503";
    let sb = sandbox();
    let lib = sb.core.library.clone();
    let dir = "Edit Artist/It Matters (2026)";
    let original = format!("{dir}/It Matters.mp3");
    let edit = format!("{dir}/It Matters (Radio Edit).mp3");
    let base = TrackTags {
        title: s("It Matters"),
        artist: s("Edit Artist"),
        albumartist: s("Edit Artist"),
        album: s("It Matters"),
        date: s("2026"),
        valence_id: s(SHARED),
        valence_owner: s(DEVICE),
        tidal_track_id: s("123456"),
        ..Default::default()
    };
    sb.place(&original, GenFormat::Mp3_320, 9.0, 330, &base);
    lib.rescan(false).expect("scan");
    // An edit cut from the download keeps its tags, Valence ID included.
    sb.place(&edit, GenFormat::Mp3_320, 4.0, 440, &TrackTags { title: s("It Matters (Radio Edit)"), ..base.clone() });
    lib.index_paths(std::slice::from_ref(&edit)).expect("index");
    lib.repair_shared_ids();
    let id_of = |rel: &str| -> (i64, String) {
        lib.db()
            .read()
            .query_row("SELECT id, valence_id FROM tracks WHERE rel_path = ?", [rel], |r| Ok((r.get(0)?, r.get(1)?)))
            .expect("row")
    };
    let (a_id, a_vid) = id_of(&original);
    let (b_id, b_vid) = id_of(&edit);
    assert_eq!(a_vid, SHARED);
    assert_eq!(b_vid, derived_valence_id(SHARED, &edit));
    assert_eq!(b_vid, "75d1415b-1c10-56e6-9b06-ea2d3ae78228", "the id the Electron build derives");
    assert_eq!(probe_file(&to_abs(&sb.root(), &edit), false).expect("probe").tags.valence_id, Some(b_vid.clone()));
    assert_eq!(probe_file(&to_abs(&sb.root(), &original), false).expect("probe").tags.valence_id.as_deref(), Some(SHARED));
    let items = lib.play_items(&[a_id, b_id]).expect("items");
    assert_ne!(items[0].id, items[1].id);
    assert_eq!(items[1].path, to_abs(&sb.root(), &edit));

    // The same file seen at two paths, and other devices' files, are left alone.
    let twin = format!("{dir}/It Matters (copy).mp3");
    std::fs::copy(to_abs(&sb.root(), &original), to_abs(&sb.root(), &twin)).expect("copy");
    lib.index_paths(std::slice::from_ref(&twin)).expect("index");
    assert_eq!(lib.repair_shared_ids(), 0);
    assert_eq!(id_of(&twin).1, SHARED);
    let theirs = format!("{dir}/It Matters (their edit).mp3");
    sb.place(&theirs, GenFormat::Mp3_320, 4.0, 440, &TrackTags { valence_owner: s("fedcba9876543210"), ..base });
    lib.index_paths(std::slice::from_ref(&theirs)).expect("index");
    assert_eq!(lib.repair_shared_ids(), 0);
    assert_eq!(id_of(&theirs).1, SHARED);
}

#[test]
fn start_ingests_logs_watches_and_scans() {
    if !have_ffmpeg() {
        return;
    }
    let sb = sandbox();
    let lib = sb.core.library.clone();
    // Another device's play log and favorites, already synced.
    let other = sb.root().join(".valence/devices/bbbbbbbbbbbb0002");
    std::fs::create_dir_all(&other).expect("mkdir");
    std::fs::write(
        other.join("plays-2026-11.jsonl"),
        "{\"hlc\":\"0mw1lds8d-0000-bbbbbbbbbbbb0002\",\"k\":\"v-x\",\"at\":1793765024371,\"ms\":387,\"c\":1,\"s\":0}\n",
    )
    .expect("plays");
    sb.place(
        "A/B (2001)/x.mp3",
        GenFormat::Mp3_128,
        1.0,
        440,
        &TrackTags { title: s("x"), artist: s("A"), album: s("B"), valence_id: s("v-x"), ..Default::default() },
    );
    let events = lib.subscribe();
    lib.start();
    lib.idle();
    // `start` runs the initial scan on a thread; wait for its result.
    let deadline = Instant::now() + Duration::from_secs(20);
    while lib.stats().expect("stats").tracks < 1 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(lib.stats().expect("stats").tracks, 1);
    assert_eq!(lib.history(None).expect("history").len(), 1, "the other device's play joined the track");
    assert!(sb.root().join(".stignore").exists());
    assert!(sb.root().join(format!(".valence/devices/{DEVICE}/device.json")).exists());
    assert!(sb.root().join(".valence/.nomedia").exists());

    // A file dropped in later is picked up by the watcher (2.5 s debounce).
    sb.place(
        "A/B (2001)/y.mp3",
        GenFormat::Mp3_128,
        1.0,
        550,
        &TrackTags { title: s("y"), artist: s("A"), album: s("B"), ..Default::default() },
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    while lib.stats().expect("stats").tracks < 2 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(200));
    }
    assert_eq!(lib.stats().expect("stats").tracks, 2, "watcher indexed the new file");
    assert!(events.try_iter().any(|e| matches!(e, LibraryEvent::Changed(_))));

    // A theme file change is announced.
    std::fs::create_dir_all(sb.root().join(".valence/themes")).expect("mkdir");
    std::fs::write(sb.root().join(".valence/themes/mine.json"), "{\"name\":\"Mine\"}").expect("theme");
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut saw = false;
    while !saw && Instant::now() < deadline {
        saw = events.recv_timeout(Duration::from_millis(500)).is_ok_and(|e| e == LibraryEvent::ThemesChanged);
    }
    assert!(saw, "themes change event");
    assert_eq!(lib.themes().themes.len(), 1);
    sb.core.shutdown();
    let _ = Path::new("");
}
