//! Read-only compatibility check against a library the Electron build indexed: probes every file
//! whose size and mtime still match its row (so the row is what the TypeScript reader saw) and
//! reports the columns where this build's reader disagrees.
//! `realcheck <copy of valence.db> <library root> [limit]` — opens the database copy read-only and
//! only reads the audio files.
use std::collections::BTreeMap;
use std::path::Path;

use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OpenFlags};
use valence_core::library::indexer::{COLS, FileStat, track_record};
use valence_core::library::organizer::to_abs;
use valence_core::sync::device_log::mtime_ms;
use valence_core::tags::probe_file;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let conn = Connection::open_with_flags(&args[1], OpenFlags::SQLITE_OPEN_READ_ONLY).expect("db");
    let root = Path::new(&args[2]);
    let limit: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(usize::MAX);
    let cols = COLS.join(", ");
    let mut stmt = conn.prepare(&format!("SELECT {cols} FROM tracks ORDER BY id")).expect("stmt");
    let rows: Vec<Vec<SqlValue>> = stmt
        .query_map([], |r| (0..COLS.len()).map(|i| r.get::<_, SqlValue>(i)).collect())
        .expect("q")
        .collect::<Result<_, _>>()
        .expect("rows");
    let skip = ["scanned_at", "bitrate", "container", "mtime_ms", "size"];
    let mut diffs: BTreeMap<&str, (usize, Vec<String>)> = BTreeMap::new();
    let (mut checked, mut stale, mut errors) = (0usize, 0usize, 0usize);
    let t0 = std::time::Instant::now();
    for row in rows.iter() {
        if checked >= limit {
            break;
        }
        let rel = match &row[1] {
            SqlValue::Text(t) => t.clone(),
            _ => continue,
        };
        let abs = to_abs(root, &rel);
        let Ok(meta) = std::fs::metadata(&abs) else { continue };
        let size = meta.len() as i64;
        let mtime = mtime_ms(&meta);
        if row[3] != SqlValue::Integer(size) || row[4] != SqlValue::Integer(mtime) {
            stale += 1;
            continue;
        }
        let probe = match probe_file(&abs, true) {
            Ok(p) => p,
            Err(e) => {
                errors += 1;
                eprintln!("error {rel}: {e}");
                continue;
            }
        };
        checked += 1;
        let mine = track_record(&rel, &FileStat { size, mtime_ms: mtime }, &probe, 0);
        for (i, col) in COLS.iter().enumerate() {
            if skip.contains(col) {
                continue;
            }
            let (a, b) = (&row[i], &mine[i]);
            let same = match (a, b) {
                (SqlValue::Real(x), SqlValue::Real(y)) => (x - y).abs() < 1e-6,
                (SqlValue::Integer(x), SqlValue::Integer(y)) if *col == "duration_ms" => (x - y).abs() <= 60,
                (SqlValue::Integer(x), SqlValue::Real(y)) | (SqlValue::Real(y), SqlValue::Integer(x)) => (*x as f64 - y).abs() < 1e-6,
                _ => a == b,
            };
            if !same {
                let e = diffs.entry(col).or_default();
                e.0 += 1;
                if e.1.len() < 4 {
                    e.1.push(format!("{rel}: electron={a:?} native={b:?}"));
                }
            }
        }
    }
    println!(
        "checked {checked} unchanged files ({stale} changed since indexed, {errors} unreadable) in {:.1}s",
        t0.elapsed().as_secs_f64()
    );
    for (col, (n, examples)) in &diffs {
        println!("{col}: {n} differ");
        for e in examples {
            println!("    {e}");
        }
    }
}
