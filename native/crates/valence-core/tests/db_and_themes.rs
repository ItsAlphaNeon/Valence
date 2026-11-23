//! Database migrations stay backward compatible (port of `tests/unit/db-migrations.test.ts`) and
//! user themes validate like the Electron build (port of `tests/unit/themes.test.ts`).

mod common;

use std::path::Path;

use common::{FixtureAlbum, FixtureTrack, insert_album, insert_play, insert_track};
use rusqlite::{Connection, OpenFlags};
use valence_core::db::{MIGRATIONS, open_db, user_version};
use valence_core::library::themes::{example_theme, load_user_themes, parse_theme, themes_dir, write_example_theme};
use valence_core::model::{ThemeScheme, ThemeTier};

/// sha256 of each shipped migration (first 16 hex chars), the fingerprints the TypeScript test
/// pins. A changed shipped migration would make the two builds disagree on the schema.
const SHIPPED: [&str; 3] = ["bc49ddb7379c0054", "f3b8154a3a333c77", "a9f4581acb28bc58"];

#[test]
fn shipped_migrations_never_change() {
    assert!(MIGRATIONS.len() >= SHIPPED.len());
    for (i, sql) in MIGRATIONS.iter().take(SHIPPED.len()).enumerate() {
        assert_eq!(&sha256_hex(sql.as_bytes())[..16], SHIPPED[i], "migration {}", i + 1);
    }
}

#[test]
fn migrations_after_the_first_are_additive() {
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(1) {
        let code: String = sql.lines().map(|l| l.split("--").next().unwrap_or("")).collect::<Vec<_>>().join("\n").to_uppercase();
        for bad in ["DROP TABLE", "DROP INDEX", "DROP VIEW", "DROP TRIGGER", "DROP COLUMN", "RENAME"] {
            assert!(!code.contains(bad), "migration {} contains {bad}", i + 1);
        }
        for (pos, _) in code.match_indices("DELETE FROM ") {
            assert!(code[pos + 12..].starts_with("KV"), "migration {} deletes rows", i + 1);
        }
        for stmt in code.split(';') {
            if stmt.contains("ADD COLUMN") && stmt.contains("NOT NULL") {
                assert!(stmt.contains("DEFAULT"), "migration {}: NOT NULL needs a DEFAULT", i + 1);
            }
        }
    }
}

#[test]
fn upgrades_an_existing_database_in_place_after_a_backup() {
    let sb = tempfile::tempdir().expect("tmp");
    let file = sb.path().join("valence.db");
    {
        let old = Connection::open(&file).expect("old");
        old.execute_batch(MIGRATIONS[0]).expect("v1");
        old.pragma_update(None, "user_version", 1).expect("version");
        old.execute("INSERT INTO albums(album_key, title, album_artist, rel_dir, added_at) VALUES ('k', 'Kept Album', 'Kept Artist', 'Kept Artist/Kept Album', 1)", []).expect("album");
        old.execute("INSERT INTO kv(key, value) VALUES ('ui.theme', '\"x\"')", []).expect("kv");
    }
    {
        let db = open_db(&file).expect("open");
        assert_eq!(user_version(&db).expect("v"), MIGRATIONS.len() as i64);
        let (t, a): (String, String) =
            db.query_row("SELECT title, album_artist FROM albums", [], |r| Ok((r.get(0)?, r.get(1)?))).expect("row");
        assert_eq!((t.as_str(), a.as_str()), ("Kept Album", "Kept Artist"));
        let v: String = db.query_row("SELECT value FROM kv WHERE key = 'ui.theme'", [], |r| r.get(0)).expect("kv");
        assert_eq!(v, "\"x\"");
    }
    let backup = sb.path().join(format!("valence.db.before-v{}.bak", MIGRATIONS.len()));
    assert!(backup.exists());
    let bak = Connection::open_with_flags(&backup, OpenFlags::SQLITE_OPEN_READ_ONLY).expect("bak");
    assert_eq!(user_version(&bak).expect("v"), 1);
    let n: i64 = bak.query_row("SELECT count(*) FROM albums", [], |r| r.get(0)).expect("count");
    assert_eq!(n, 1);
}

#[test]
fn upgrades_a_v2_database_to_favorites_keeping_library_and_plays() {
    let sb = tempfile::tempdir().expect("tmp");
    let file = sb.path().join("valence.db");
    {
        let old = Connection::open(&file).expect("old");
        old.execute_batch(MIGRATIONS[0]).expect("v1");
        old.execute_batch(MIGRATIONS[1]).expect("v2");
        old.pragma_update(None, "user_version", 2).expect("version");
        let album = insert_album(&old, &FixtureAlbum { title: "Kept", artist: "Someone", ..Default::default() });
        insert_track(
            &old,
            &FixtureTrack {
                rel: "Someone/Kept/01.flac",
                title: "One",
                artist: Some("Someone"),
                album_id: Some(album),
                valence_id: Some("v-1"),
                ..Default::default()
            },
        );
        insert_track(
            &old,
            &FixtureTrack {
                rel: "Someone/Kept/02.flac",
                title: "Two",
                artist: Some("Someone"),
                album_id: Some(album),
                ..Default::default()
            },
        );
        insert_play(&old, "v-1", 1_700_000_000_000, 180_000, false, "fixture");
        insert_play(&old, "path:Someone/Kept/02.flac", 1_700_000_100_000, 180_000, false, "fixture");
    }
    let db = open_db(&file).expect("open");
    assert_eq!(user_version(&db).expect("v"), MIGRATIONS.len() as i64);
    let count = |sql: &str| -> i64 { db.query_row(sql, [], |r| r.get(0)).expect("count") };
    assert_eq!(count("SELECT count(*) FROM tracks"), 2);
    assert_eq!(count("SELECT count(*) FROM plays"), 2);
    assert_eq!(count("SELECT count(*) FROM favorites"), 0);
    let mut stmt = db
        .prepare(
            "SELECT t.title FROM plays p JOIN tracks t ON coalesce(t.valence_id, 'path:' || t.rel_path) = p.track_key ORDER BY p.played_at",
        )
        .expect("stmt");
    let titles: Vec<String> = stmt.query_map([], |r| r.get(0)).expect("q").collect::<Result<_, _>>().expect("rows");
    assert_eq!(titles, vec!["One", "Two"]);
    let plan: Vec<String> = db
        .prepare("EXPLAIN QUERY PLAN SELECT id FROM tracks t WHERE coalesce(t.valence_id, 'path:' || t.rel_path) = ?")
        .expect("plan")
        .query_map(["v-1"], |r| r.get::<_, String>(3))
        .expect("q")
        .collect::<Result<_, _>>()
        .expect("rows");
    assert!(plan.join(" ").contains("tracks_item_key"), "{plan:?}");
}

#[test]
fn leaves_a_database_from_a_newer_build_alone() {
    let sb = tempfile::tempdir().expect("tmp");
    let file = sb.path().join("valence.db");
    {
        let first = open_db(&file).expect("open");
        first.pragma_update(None, "user_version", MIGRATIONS.len() as i64 + 5).expect("version");
    }
    let db = open_db(&file).expect("reopen");
    assert_eq!(user_version(&db).expect("v"), MIGRATIONS.len() as i64 + 5);
    assert!(!sb.path().join(format!("valence.db.before-v{}.bak", MIGRATIONS.len())).exists());
    let _ = Path::new("");
}

// ---- themes ----

#[test]
fn parse_theme_normalizes_and_validates() {
    let t = parse_theme(
        &serde_json::json!({ "name": " Ember ", "scheme": "dark", "maxTier": "glass", "artTint": false, "accent": "#FF7A45", "tokens": { "r-lg": "16px", "--fg": "#fff" }, "light": { "bg-solid": 2 } }),
        "ember.json",
    )
    .expect("theme");
    assert_eq!(
        (t.id.as_str(), t.name.as_str(), t.scheme, t.max_tier, t.art_tint, t.accent.as_deref(), t.file.as_str()),
        ("user:ember", "Ember", Some(ThemeScheme::Dark), Some(ThemeTier::Glass), Some(false), Some("#ff7a45"), "ember.json")
    );
    assert_eq!(t.tokens, Some(vec![("--r-lg".to_string(), "16px".to_string()), ("--fg".to_string(), "#fff".to_string())]));
    assert_eq!(t.light, Some(vec![("--bg-solid".to_string(), "2".to_string())]));
    let plain = parse_theme(&serde_json::json!({ "scheme": "auto" }), "Plain.json").expect("plain");
    assert_eq!((plain.scheme, plain.name.as_str()), (None, "Plain"));
    assert_eq!(
        parse_theme(&serde_json::json!({ "css": ["a { b: c }", "d { e: f }"] }), "x.json").expect("css").css.as_deref(),
        Some("a { b: c }\nd { e: f }")
    );
    for (json, msg) in [
        (serde_json::json!([]), "JSON object"),
        (serde_json::json!({ "scheme": "sepia" }), "\"scheme\""),
        (serde_json::json!({ "maxTier": "ultra" }), "\"maxTier\""),
        (serde_json::json!({ "accent": "orange" }), "\"accent\""),
        (serde_json::json!({ "tokens": ["x"] }), "\"tokens\""),
        (serde_json::json!({ "tokens": { "bad name": "1px" } }), "token name"),
        (serde_json::json!({ "tokens": { "fg": "red; } body { display: none" } }), "contains"),
        (serde_json::json!({ "dark": { "fg": "" } }), "must be a string"),
        (serde_json::json!({ "css": "</style><script>" }), "<style>"),
    ] {
        let err = parse_theme(&json, "bad.json").expect_err("rejected");
        assert!(err.contains(msg), "{json}: {err}");
    }
}

#[test]
fn loads_user_themes_and_writes_the_example() {
    let root = tempfile::tempdir().expect("tmp");
    let r = load_user_themes(root.path());
    assert_eq!(r.dir, themes_dir(root.path()));
    assert!(r.themes.is_empty() && r.errors.is_empty());
    let dir = themes_dir(root.path());
    std::fs::write(dir.join("b.json"), format!("\u{feff}{}", serde_json::json!({ "name": "B" }))).expect("b");
    std::fs::write(dir.join("a.json"), serde_json::json!({ "name": "A", "accent": "#123456" }).to_string()).expect("a");
    std::fs::write(dir.join("broken.json"), "{ \"name\": ").expect("broken");
    std::fs::write(dir.join("bad.json"), serde_json::json!({ "maxTier": "x" }).to_string()).expect("bad");
    std::fs::write(dir.join("a.sync-conflict-20260101-000000-ABC.json"), "{}").expect("conflict");
    std::fs::write(dir.join("notes.txt"), "hi").expect("notes");
    let r = load_user_themes(root.path());
    assert_eq!(r.themes.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), vec!["A", "B"]);
    let mut errs: Vec<&str> = r.errors.iter().map(|e| e.file.as_str()).collect();
    errs.sort();
    assert_eq!(errs, vec!["bad.json", "broken.json"]);
    assert!(r.errors.iter().find(|e| e.file == "broken.json").expect("broken").error.contains("not valid JSON"));

    let other = tempfile::tempdir().expect("tmp");
    let p = write_example_theme(other.path()).expect("example");
    let written: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&p).expect("read")).expect("json");
    assert_eq!(written, example_theme());
    // Two-space indent and a trailing newline, like JSON.stringify(x, null, 2) + "\n".
    assert!(std::fs::read_to_string(&p).expect("read").starts_with("{\n  \"name\": \"Rosewood\""));
    std::fs::write(&p, serde_json::json!({ "name": "Mine" }).to_string()).expect("write");
    write_example_theme(other.path()).expect("again");
    let r = load_user_themes(other.path());
    assert!(r.errors.is_empty());
    assert_eq!(r.themes[0].name, "Mine");
}

fn sha256_hex(data: &[u8]) -> String {
    // A tiny SHA-256 so the fingerprint check needs no extra dependency.
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be,
        0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa,
        0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85,
        0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3,
        0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f,
        0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    let mut msg = data.to_vec();
    let bits = (data.len() as u64) * 8;
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bits.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[i * 4], chunk[i * 4 + 1], chunk[i * 4 + 2], chunk[i * 4 + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let mut v = h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7].wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v = [t1.wrapping_add(t2), v[0], v[1], v[2], v[3].wrapping_add(t1), v[4], v[5], v[6]];
        }
        for (a, b) in h.iter_mut().zip(v) {
            *a = a.wrapping_add(b);
        }
    }
    h.iter().map(|x| format!("{x:08x}")).collect()
}
