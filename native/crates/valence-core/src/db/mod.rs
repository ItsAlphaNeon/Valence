//! Local index database (never synced; rebuildable from a scan of the library). Port of
//! `src/main/db/db.ts`: same file (`<dataDir>/valence.db`), same pragmas, same migrations, so the
//! Electron build and this one can open each other's database.

pub mod schema;

use std::path::{Path, PathBuf};

use parking_lot::{Mutex, MutexGuard};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::error::{IoContext, Result};
pub use schema::MIGRATIONS;

/// File name of the index inside the data folder.
pub const DB_FILE: &str = "valence.db";

fn configure(conn: &Connection) -> rusqlite::Result<()> {
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.pragma_update(None, "busy_timeout", 5000)?;
    conn.pragma_update(None, "cache_size", -32000)?;
    Ok(())
}

/// Opens (creating if needed) and migrates a database file. `":memory:"` opens a private
/// in-memory database.
pub fn open_db(file: &Path) -> Result<Connection> {
    let memory = file.as_os_str() == ":memory:";
    if !memory && let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).at(dir)?;
    }
    let conn = if memory { Connection::open_in_memory()? } else { Connection::open(file)? };
    configure(&conn)?;
    if !memory {
        backup_before_upgrade(&conn, file);
    }
    migrate(&conn)?;
    Ok(conn)
}

pub fn user_version(conn: &Connection) -> rusqlite::Result<i64> {
    conn.pragma_query_value(None, "user_version", |r| r.get(0))
}

/// Before an existing database is upgraded, keep a consistent copy next to it
/// (`valence.db.before-v3.bak`). Migrations are additive, so this is a second line of defence,
/// not the plan. A failed backup is reported but doesn't block the upgrade.
pub fn backup_before_upgrade(conn: &Connection, file: &Path) -> Option<PathBuf> {
    let version = user_version(conn).ok()?;
    if version == 0 || version >= MIGRATIONS.len() as i64 {
        return None;
    }
    let mut target = file.as_os_str().to_owned();
    target.push(format!(".before-v{}.bak", MIGRATIONS.len()));
    let target = PathBuf::from(target);
    let result = (|| -> Result<()> {
        if target.exists() {
            std::fs::remove_file(&target).at(&target)?;
        }
        conn.execute("VACUUM INTO ?1", params![target.to_string_lossy()])?;
        Ok(())
    })();
    match result {
        Ok(()) => Some(target),
        Err(e) => {
            tracing::error!("[db] backup before upgrade failed ({}): {e}", target.display());
            None
        }
    }
}

/// Applies pending migrations in order. Every migration is additive (new tables, indexes and
/// defaulted columns), so a database stays readable by older builds; a database already newer
/// than this build (opened by a later version) is left untouched.
pub fn migrate(conn: &Connection) -> Result<()> {
    let version = user_version(conn)?.max(0) as usize;
    for (v, sql) in MIGRATIONS.iter().enumerate().skip(version) {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", (v + 1) as i64)?;
        tx.commit()?;
    }
    Ok(())
}

/// Runs `f` inside a SAVEPOINT: a transaction of its own at the top level, a nested one inside
/// another (better-sqlite3's `db.transaction()` nests the same way). Rolled back if `f` fails.
pub fn in_tx<T>(conn: &Connection, f: impl FnOnce() -> Result<T>) -> Result<T> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let name = format!("vx{}", SEQ.fetch_add(1, Ordering::Relaxed));
    conn.execute_batch(&format!("SAVEPOINT {name}"))?;
    match f() {
        Ok(v) => {
            conn.execute_batch(&format!("RELEASE {name}"))?;
            Ok(v)
        }
        Err(e) => {
            let _ = conn.execute_batch(&format!("ROLLBACK TO {name}; RELEASE {name}"));
            Err(e)
        }
    }
}

pub fn kv_get<T: DeserializeOwned>(conn: &Connection, key: &str) -> Option<T> {
    let raw: Option<String> = conn.query_row("SELECT value FROM kv WHERE key = ?", [key], |r| r.get(0)).optional().ok().flatten();
    raw.and_then(|v| serde_json::from_str(&v).ok())
}

pub fn kv_set<T: Serialize>(conn: &Connection, key: &str, value: &T) -> Result<()> {
    let json = serde_json::to_string(value)?;
    conn.execute("INSERT INTO kv(key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value", params![key, json])?;
    Ok(())
}

/// The index database: a writer connection, plus a reader so UI queries never wait behind a
/// scan's write transaction (WAL lets them run side by side). An in-memory database has only the
/// writer. Clones share the same connections (one writer per process).
#[derive(Clone)]
pub struct Db {
    path: Option<PathBuf>,
    writer: std::sync::Arc<Mutex<Connection>>,
    reader: Option<std::sync::Arc<Mutex<Connection>>>,
}

impl Db {
    pub fn open(file: &Path) -> Result<Self> {
        let writer = open_db(file)?;
        let memory = file.as_os_str() == ":memory:";
        let reader = if memory {
            None
        } else {
            let r = Connection::open(file)?;
            configure(&r)?;
            Some(std::sync::Arc::new(Mutex::new(r)))
        };
        Ok(Self { path: (!memory).then(|| file.to_path_buf()), writer: std::sync::Arc::new(Mutex::new(writer)), reader })
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// The connection for writes (and reads that must see this process's latest writes).
    pub fn write(&self) -> MutexGuard<'_, Connection> {
        self.writer.lock()
    }

    /// A connection for read-only queries.
    pub fn read(&self) -> MutexGuard<'_, Connection> {
        match &self.reader {
            Some(r) => r.lock(),
            None => self.writer.lock(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_and_migrates_in_memory() {
        let conn = open_db(Path::new(":memory:")).expect("open");
        assert_eq!(user_version(&conn).expect("version"), MIGRATIONS.len() as i64);
        kv_set(&conn, "a.b", &serde_json::json!({"x": 1})).expect("kv");
        let v: serde_json::Value = kv_get(&conn, "a.b").expect("kv get");
        assert_eq!(v["x"], 1);
    }
}
