//! Golden fixtures shared with the Android port (`android/core/src/test/resources`): the strings,
//! keys, clocks, logs and playlists every device must agree on byte for byte. They were generated
//! from the Electron build's TypeScript.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;
use valence_core::db::open_db;
use valence_core::library::indexer::{album_key_for, effective_album_artist, rel_dir_of};
use valence_core::library::scanner::should_skip_dir;
use valence_core::model::TrackTags;
use valence_core::shared::artist_credit::is_various_artists;
use valence_core::shared::sanitize::{clean_text, fold_key, is_ignored_name, match_key, sanitize_component};
use valence_core::sync::device_log::DeviceLog;
use valence_core::sync::favorites::{FavoritesLog, artist_favorite_key};
use valence_core::sync::hlc::{Hlc, HlcClock, decode_hlc, encode_hlc};
use valence_core::sync::m3u::{M3uEntry, parse_m3u, union_merge, write_m3u};
use valence_core::sync::{plays, posix};
use valence_core::tags::is_audio_path;

fn resources() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../android/core/src/test/resources")
}

fn golden(name: &str) -> Value {
    let text = std::fs::read_to_string(resources().join("golden").join(name)).expect("golden file");
    valence_core::js::parse_json_lenient(&text).expect("golden json")
}

fn list<'a>(v: &'a Value, key: &str) -> &'a Vec<Value> {
    v[key].as_array().expect("array")
}

fn s(v: &Value, key: &str) -> Option<String> {
    v[key].as_str().map(str::to_string)
}

#[test]
fn string_keys_match_desktop() {
    let g = golden("keys.json");
    let mut failures = Vec::new();
    let strings = list(&g, "strings");
    assert!(strings.len() > 150);
    for c in strings {
        let input = s(c, "in").unwrap_or_default();
        let mut check = |what: &str, expected: Value, actual: Value| {
            if expected != actual {
                failures.push(format!("{what}({input:?}): expected {expected} got {actual}"));
            }
        };
        check("cleanText", c["cleanText"].clone(), Value::from(clean_text(&input)));
        check("foldKey", c["foldKey"].clone(), Value::from(fold_key(&input)));
        check("matchKey", c["matchKey"].clone(), Value::from(match_key(&input)));
        check("artistFavoriteKey", c["artistFavoriteKey"].clone(), Value::from(artist_favorite_key(&input)));
        check("isVariousArtists", c["isVariousArtists"].clone(), Value::from(is_various_artists(&input)));
        check("sanitize80", c["sanitize80"].clone(), Value::from(sanitize_component(&input, 80)));
        check("sanitize60", c["sanitize60"].clone(), Value::from(sanitize_component(&input, 60)));
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The tag reader cleans values; an empty result reads as absent.
fn cleaned(v: &Value, key: &str) -> Option<String> {
    s(v, key).map(|x| clean_text(&x)).filter(|x| !x.is_empty())
}

#[test]
fn album_keys_match_desktop() {
    let g = golden("keys.json");
    for c in list(&g, "albumKeys") {
        let rel = s(c, "relPath").unwrap_or_default();
        assert_eq!(Some(rel_dir_of(&rel).to_string()), s(c, "relDir"), "{rel}");
        let tags = TrackTags { album: cleaned(c, "album"), title: cleaned(c, "title"), ..Default::default() };
        assert_eq!(Some(album_key_for(&rel, &tags)), s(c, "key"), "{c}");
    }
    for c in list(&g, "albumArtists") {
        let tags = TrackTags {
            albumartist: cleaned(c, "albumArtist"),
            artist: cleaned(c, "artist"),
            compilation: c["compilation"].as_bool(),
            ..Default::default()
        };
        assert_eq!(Some(effective_album_artist(&tags)), s(c, "out"), "{c}");
    }
}

#[test]
fn names_match_desktop() {
    let g = golden("keys.json");
    for c in list(&g, "names") {
        let n = s(c, "name").unwrap_or_default();
        assert_eq!(c["ignored"].as_bool(), Some(is_ignored_name(&n)), "ignored {n}");
        assert_eq!(c["skipDir0"].as_bool(), Some(should_skip_dir(&n, 0)), "skipDir0 {n}");
        assert_eq!(c["skipDir1"].as_bool(), Some(should_skip_dir(&n, 1)), "skipDir1 {n}");
        assert_eq!(c["audio"].as_bool(), Some(is_audio_path(&n)), "audio {n}");
    }
}

#[test]
fn hlc_replays_desktop_clock_sequence() {
    let g = golden("hlc.json");
    let ta = Arc::new(AtomicU64::new(0));
    let tb = Arc::new(AtomicU64::new(0));
    let (ta2, tb2) = (ta.clone(), tb.clone());
    let mut a = HlcClock::with_now(g["ids"]["A"].as_str().expect("A"), Arc::new(move || ta2.load(Ordering::SeqCst)));
    let mut b = HlcClock::with_now(g["ids"]["B"].as_str().expect("B"), Arc::new(move || tb2.load(Ordering::SeqCst)));
    for step in list(&g, "steps") {
        if let Some(t) = step["tA"].as_f64() {
            ta.store(t as u64, Ordering::SeqCst);
        }
        if let Some(t) = step["tB"].as_f64() {
            tb.store(t as u64, Ordering::SeqCst);
        }
        let remote = s(step, "remote").unwrap_or_default();
        let out = match step["op"].as_str() {
            Some("tickA") => Some(a.tick()),
            Some("tickB") => Some(b.tick()),
            Some("observeA") => {
                a.observe(&remote);
                None
            }
            Some("observeB") => {
                b.observe(&remote);
                None
            }
            other => panic!("op {other:?}"),
        };
        assert_eq!(out, s(step, "out"), "{step}");
    }
    for c in list(&g, "decode") {
        let got = decode_hlc(c["in"].as_str().expect("in"));
        match c["out"].as_object() {
            None => assert_eq!(got, None, "{c}"),
            Some(o) => assert_eq!(
                got,
                Some(Hlc {
                    ms: o["ms"].as_f64().expect("ms") as u64,
                    c: o["c"].as_f64().expect("c") as u64,
                    d: o["d"].as_str().expect("d").into()
                }),
                "{c}"
            ),
        }
    }
    for c in list(&g, "encode") {
        let h = Hlc { ms: c["ms"].as_f64().expect("ms") as u64, c: c["c"].as_f64().expect("c") as u64, d: s(c, "d").expect("d") };
        assert_eq!(Some(encode_hlc(&h)), s(c, "out"));
    }
}

#[test]
fn posix_paths_match_node() {
    let g = golden("m3u.json");
    for c in list(&g, "relative") {
        // Node resolves "../" targets against the real cwd; library paths never climb.
        if s(c, "to").is_some_and(|t| t.starts_with("../")) {
            continue;
        }
        assert_eq!(Some(posix::relative(&s(c, "from").unwrap_or_default(), &s(c, "to").unwrap_or_default())), s(c, "out"), "{c}");
    }
    for c in list(&g, "normalize") {
        assert_eq!(Some(posix::normalize(&s(c, "in").unwrap_or_default())), s(c, "out"), "{c}");
    }
    for c in list(&g, "dirname") {
        assert_eq!(Some(posix::dirname(&s(c, "in").unwrap_or_default())), s(c, "out"), "{c}");
    }
    for c in list(&g, "join") {
        assert_eq!(Some(posix::join(&[&s(c, "a").unwrap_or_default(), &s(c, "b").unwrap_or_default()])), s(c, "out"), "{c}");
    }
}

fn entries(v: &Value) -> Vec<M3uEntry> {
    v.as_array()
        .expect("entries")
        .iter()
        .map(|e| M3uEntry { rel_path: s(e, "relPath").unwrap_or_default(), title: s(e, "title"), duration_sec: e["durationSec"].as_f64() })
        .collect()
}

#[test]
fn m3u_parse_write_and_union_match_desktop() {
    let g = golden("m3u.json");
    for c in list(&g, "parse") {
        let got = parse_m3u(&s(c, "text").unwrap_or_default(), &s(c, "playlist").unwrap_or_default(), c["root"].as_str());
        assert_eq!(got, entries(&c["out"]), "{c}");
    }
    for c in list(&g, "write") {
        let tracks: Vec<M3uEntry> = list(c, "tracks")
            .iter()
            .map(|t| match t.get("title") {
                Some(_) => M3uEntry {
                    rel_path: s(t, "relPath").unwrap_or_default(),
                    title: Some(format!("{} - {}", s(t, "artist").unwrap_or_default(), s(t, "title").unwrap_or_default())),
                    duration_sec: t["durationMs"].as_f64().map(|ms| ms / 1000.0),
                },
                None => M3uEntry { rel_path: s(t, "relPath").unwrap_or_default(), ..Default::default() },
            })
            .collect();
        assert_eq!(Some(write_m3u(&s(c, "playlist").unwrap_or_default(), &tracks)), s(c, "out"), "{c}");
    }
    let u = &g["union"];
    assert_eq!(union_merge(&entries(&u["a"]), &entries(&u["b"])), entries(&u["out"]));
}

#[test]
fn json_lines_match_json_stringify() {
    let g = golden("json.json");
    for e in list(&g, "events") {
        let line = s(e, "line").expect("line");
        // Rust strings can't hold lone surrogates; those lines are covered by the reader instead.
        if line.contains("\\ud8") || line.contains("\\udc") {
            continue;
        }
        let parsed: Value = serde_json::from_str(&line).expect("parse");
        assert_eq!(valence_core::js::json_stringify(&parsed), line);
    }
    let device: Value = serde_json::from_str(&s(&g, "deviceJson").expect("device")).expect("parse");
    assert_eq!(Some(valence_core::sync::json_pretty1(&device)), s(&g, "deviceJson"));
    let nested: Value = serde_json::from_str(&s(&g, "nested").expect("nested")).expect("parse");
    assert_eq!(Some(valence_core::sync::json_pretty1(&nested)), s(&g, "nested"));
    for n in list(&g, "numbers") {
        let v = n["n"].as_f64().expect("n");
        assert_eq!(Some(valence_core::js::number_to_string(v)), s(n, "s"), "{n}");
    }
}

#[test]
fn log_ingest_matches_desktop_on_fixture() {
    let g = golden("logs.json");
    let root = resources().join("fixtures").join("logs");
    let conn = open_db(Path::new(":memory:")).expect("db");
    assert_eq!(plays::ingest(&conn, &root).expect("ingest") as f64, g["nPlays"].as_f64().expect("nPlays"));

    let mut stmt = conn
        .prepare("SELECT device_id, hlc, track_key, played_at, ms, completed, skipped FROM plays ORDER BY hlc, device_id")
        .expect("stmt");
    let rows: Vec<(String, String, String, f64, f64, i64, i64)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows");
    let expected = list(&g, "plays");
    assert_eq!(rows.len(), expected.len());
    for (row, e) in rows.iter().zip(expected) {
        assert_eq!(Some(row.0.clone()), s(e, "device_id"));
        assert_eq!(Some(row.1.clone()), s(e, "hlc"));
        assert_eq!(Some(row.2.clone()), s(e, "track_key"), "{e}");
        assert_eq!(row.3, e["played_at"].as_f64().expect("at"), "{e}");
        // The desktop stored Infinity for "ms":"Infinity" (JSON null in the golden file).
        match e["ms"].as_f64() {
            Some(ms) => assert_eq!(row.4, ms, "{e}"),
            None => assert!(row.4.is_infinite(), "{e}"),
        }
        assert_eq!(row.5 as f64, e["completed"].as_f64().expect("c"), "{e}");
        assert_eq!(row.6 as f64, e["skipped"].as_f64().expect("s"), "{e}");
    }

    let clock = valence_core::sync::shared_clock("ffffffffffff0009");
    let favorites = FavoritesLog::new(&conn, DeviceLog::new(&root, "ffffffffffff0009", clock.clone()), clock.clone()).expect("favorites");
    let changed = favorites.ingest(&conn, &root).expect("ingest favorites");
    assert_eq!(changed as f64, g["nFavs"].as_f64().expect("nFavs"));
    let mut stmt = conn.prepare("SELECT kind, item_key, liked, hlc, at FROM favorites ORDER BY kind, item_key").expect("stmt");
    let favs: Vec<Value> = stmt
        .query_map([], |r| {
            Ok(serde_json::json!({ "kind": r.get::<_, String>(0)?, "item_key": r.get::<_, String>(1)?, "liked": r.get::<_, i64>(2)?, "hlc": r.get::<_, String>(3)?, "at": r.get::<_, i64>(4)? }))
        })
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows");
    assert_eq!(&favs, list(&g, "favorites"));

    let mut stmt = conn.prepare("SELECT file, offset, size FROM log_cursors ORDER BY file").expect("stmt");
    let cursors: Vec<Value> = stmt
        .query_map([], |r| {
            Ok(serde_json::json!({ "file": r.get::<_, String>(0)?, "offset": r.get::<_, i64>(1)?, "size": r.get::<_, i64>(2)? }))
        })
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows");
    assert_eq!(&cursors, list(&g, "cursors"));

    // The favorites clock observed the newest applied HLC (with "now" = 1 ms, as in the golden run).
    let mut probe = HlcClock::with_now("ffffffffffff0009", Arc::new(|| 1));
    let max: String = conn.query_row("SELECT max(hlc) FROM favorites", [], |r| r.get(0)).expect("max");
    probe.observe(&max);
    assert_eq!(Some(probe.tick()), s(&g, "clockAfterIngest"));

    // Second pass: nothing new.
    assert_eq!(plays::ingest(&conn, &root).expect("again"), 0);
    assert_eq!(favorites.ingest(&conn, &root).expect("again"), 0);
}
