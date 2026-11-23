//! Play history: each device appends to its own monthly plays log
//! (`plays-YYYY-MM.jsonl`, lines `{hlc,k,at,ms,c,s}`); all devices' logs are materialized into the
//! local `plays` table.

use std::path::Path;

use rusqlite::{Connection, ToSql, params};
use serde_json::{Map, Value};

use super::device_log::{DeviceLog, read_new_events};
use crate::error::Result;

#[derive(Debug, Clone, PartialEq)]
pub struct PlayEvent {
    /// VALENCE_ID, or "path:<relPath>" for files without one.
    pub track_key: String,
    pub played_at: i64,
    pub ms: f64,
    pub completed: bool,
    pub skipped: bool,
}

const INSERT: &str =
    "INSERT OR IGNORE INTO plays(device_id, hlc, track_key, played_at, ms, completed, skipped) VALUES (?, ?, ?, ?, ?, ?, ?)";

/// Appends a play to this device's log and the local table.
pub fn record(conn: &Connection, log: &DeviceLog, device_id: &str, p: &PlayEvent) -> Result<()> {
    let ms = crate::js::round_i64(p.ms);
    let mut ev = Map::new();
    ev.insert("k".into(), Value::String(p.track_key.clone()));
    ev.insert("at".into(), Value::from(p.played_at));
    ev.insert("ms".into(), Value::from(ms));
    ev.insert("c".into(), Value::from(i64::from(p.completed)));
    ev.insert("s".into(), Value::from(i64::from(p.skipped)));
    let written = log.append("plays", ev, Some(p.played_at))?;
    let hlc = written.get("hlc").and_then(Value::as_str).unwrap_or_default().to_string();
    conn.prepare_cached(INSERT)?.execute(params![device_id, hlc, p.track_key, p.played_at, ms, p.completed, p.skipped])?;
    Ok(())
}

/// A JS number as SQLite stores it from better-sqlite3: integers as INTEGER, anything else
/// (fractions, Infinity) as REAL.
#[derive(Debug, Clone, Copy)]
pub(crate) enum JsNum {
    Int(i64),
    Real(f64),
}

impl JsNum {
    pub(crate) fn from_f64(v: f64) -> Self {
        if v.is_finite() && v.fract() == 0.0 && v.abs() < 9.007_199_254_740_992e15 { JsNum::Int(v as i64) } else { JsNum::Real(v) }
    }
}

impl ToSql for JsNum {
    fn to_sql(&self) -> rusqlite::Result<rusqlite::types::ToSqlOutput<'_>> {
        match self {
            JsNum::Int(i) => i.to_sql(),
            JsNum::Real(f) => f.to_sql(),
        }
    }
}

/// `Number(v)` for a parsed JSON value.
pub(crate) fn js_number(v: Option<&Value>) -> f64 {
    match v {
        None => f64::NAN,
        Some(Value::Null) => 0.0,
        Some(Value::Bool(b)) => f64::from(u8::from(*b)),
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(s)) => crate::js::to_number(s),
        Some(Value::Array(a)) => match a.len() {
            0 => 0.0,
            1 => js_number(a.first()),
            _ => f64::NAN,
        },
        Some(Value::Object(_)) => f64::NAN,
    }
}

/// `Number(v) || 0`.
pub(crate) fn js_number_or_zero(v: Option<&Value>) -> JsNum {
    let n = js_number(v);
    JsNum::from_f64(if n.is_nan() || n == 0.0 { 0.0 } else { n })
}

/// JS truthiness of a parsed JSON value.
pub(crate) fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

/// Pulls new events from every device's logs. Returns the number of new rows.
pub fn ingest(conn: &Connection, library_root: &Path) -> Result<usize> {
    let events = read_new_events(conn, library_root, "plays")?;
    let tx = conn;
    crate::db::in_tx(conn, || {
        let mut n = 0;
        {
            let mut stmt = tx.prepare_cached(INSERT)?;
            for e in &events {
                let Some(Value::String(k)) = e.get("k") else { continue };
                n += stmt.execute(params![
                    e.device_id,
                    e.hlc,
                    k,
                    js_number_or_zero(e.get("at")),
                    js_number_or_zero(e.get("ms")),
                    i64::from(truthy(e.get("c"))),
                    i64::from(truthy(e.get("s"))),
                ])?;
            }
        }
        Ok(n)
    })
}
