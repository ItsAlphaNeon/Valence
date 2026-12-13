//! Per-device append-only JSONL logs in `<library>/.valence/devices/<deviceId>/`. Each device only
//! ever writes its own directory, so Syncthing never produces conflicts; every device reads all
//! directories incrementally (byte cursors stored in the local DB). The phone reads and writes the
//! same files, so the line format (key order, number formatting, escaping) matches
//! `JSON.stringify` exactly.

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value};

use super::SharedClock;
use crate::error::{IoContext, Result};

pub const VALENCE_DIR: &str = ".valence";

pub fn valence_dir(library_root: &Path) -> PathBuf {
    library_root.join(VALENCE_DIR)
}

pub fn devices_dir(library_root: &Path) -> PathBuf {
    valence_dir(library_root).join("devices")
}

pub fn device_dir(library_root: &Path, device_id: &str) -> PathBuf {
    devices_dir(library_root).join(device_id)
}

/// Creates `.valence` with a `.nomedia` marker (keeps Android media scanners out) and refreshes
/// this device's `device.json`.
pub fn ensure_valence_dir(library_root: &Path, device_id: &str, info: Map<String, Value>) -> Result<()> {
    let dir = device_dir(library_root, device_id);
    std::fs::create_dir_all(&dir).at(&dir)?;
    let nomedia = valence_dir(library_root).join(".nomedia");
    if !nomedia.exists() {
        std::fs::write(&nomedia, "").at(&nomedia)?;
    }
    let mut doc = Map::new();
    doc.insert("id".into(), Value::String(device_id.to_string()));
    doc.insert("platform".into(), Value::String(crate::platform::paths::platform_name().into()));
    doc.insert("lastSeen".into(), Value::String(super::iso_now()));
    for (k, v) in info {
        doc.insert(k, v);
    }
    let file = dir.join("device.json");
    std::fs::write(&file, super::json_pretty1(&Value::Object(doc))).at(&file)?;
    Ok(())
}

/// One event as written: `hlc` first, then the event's own fields in order.
pub type LogEvent = Map<String, Value>;

/// This device's writer.
pub struct DeviceLog {
    library_root: PathBuf,
    device_id: String,
    clock: SharedClock,
}

impl DeviceLog {
    pub fn new(library_root: impl Into<PathBuf>, device_id: impl Into<String>, clock: SharedClock) -> Self {
        Self { library_root: library_root.into(), device_id: device_id.into(), clock }
    }

    pub fn dir(&self) -> PathBuf {
        device_dir(&self.library_root, &self.device_id)
    }

    fn stamp(&self, event: Map<String, Value>) -> LogEvent {
        let mut ev = Map::new();
        ev.insert("hlc".into(), Value::String(self.clock.lock().tick()));
        for (k, v) in event {
            if k != "hlc" {
                ev.insert(k, v);
            }
        }
        ev
    }

    fn append_lines(&self, file: &str, events: &[LogEvent]) -> Result<()> {
        let dir = self.dir();
        std::fs::create_dir_all(&dir).at(&dir)?;
        let path = dir.join(file);
        let mut text = String::new();
        for e in events {
            text.push_str(&crate::js::json_stringify(e));
            text.push('\n');
        }
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&path).at(&path)?;
        f.write_all(text.as_bytes()).at(&path)?;
        Ok(())
    }

    /// Appends an event to this device's log `<name>.jsonl`, or `<name>-YYYY-MM.jsonl` (UTC month
    /// of `at`) when monthly.
    pub fn append(&self, name: &str, event: Map<String, Value>, monthly_at: Option<i64>) -> Result<LogEvent> {
        let file = match monthly_at {
            Some(at) => format!("{name}-{}.jsonl", &super::iso_from_ms(at)[..7]),
            None => format!("{name}.jsonl"),
        };
        let ev = self.stamp(event);
        self.append_lines(&file, std::slice::from_ref(&ev))?;
        Ok(ev)
    }

    /// Appends several events to `<name>.jsonl` in one write (each gets its own, increasing HLC).
    pub fn append_many(&self, name: &str, events: Vec<Map<String, Value>>) -> Result<Vec<LogEvent>> {
        if events.is_empty() {
            return Ok(Vec::new());
        }
        let out: Vec<LogEvent> = events.into_iter().map(|e| self.stamp(e)).collect();
        self.append_lines(&format!("{name}.jsonl"), &out)?;
        Ok(out)
    }
}

/// An event read back from any device's log.
#[derive(Debug, Clone, PartialEq)]
pub struct ReadEvent {
    pub hlc: String,
    pub device_id: String,
    pub file: String,
    /// The whole parsed line (`hlc` included).
    pub fields: Map<String, Value>,
}

impl ReadEvent {
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.fields.get(key)
    }
}

/// `Math.round(stat.mtimeMs)` the way Node computes it (seconds * 1e3 + nanoseconds / 1e6), so
/// cursors and scan diffs written by the Electron build compare equal.
pub fn mtime_ms(meta: &std::fs::Metadata) -> i64 {
    match meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()) {
        Some(d) => crate::js::round_i64(d.as_secs() as f64 * 1e3 + f64::from(d.subsec_nanos()) / 1e6),
        None => 0,
    }
}

/// Parses one log line. JSON with lone surrogate escapes (valid for `JSON.parse`) is retried with
/// those escapes replaced by U+FFFD, since Rust strings can't hold them.
pub(crate) fn parse_line(line: &str) -> Option<Value> {
    match serde_json::from_str::<Value>(line) {
        Ok(v) => Some(v),
        Err(_) if line.contains("\\u") => serde_json::from_str(&replace_lone_surrogates_impl(line)).ok(),
        Err(_) => None,
    }
}

pub(crate) fn replace_lone_surrogates_impl(s: &str) -> String {
    let b = s.as_bytes();
    let hex4 = |i: usize| -> Option<u32> {
        let h = s.get(i..i + 4)?;
        u32::from_str_radix(h, 16).ok()
    };
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 1 < b.len() {
            if b[i + 1] == b'u'
                && let Some(cp) = hex4(i + 2)
            {
                if (0xD800..0xDC00).contains(&cp) {
                    let next = (b.get(i + 6) == Some(&b'\\') && b.get(i + 7) == Some(&b'u')).then(|| hex4(i + 8)).flatten();
                    if let Some(lo) = next.filter(|lo| (0xDC00..0xE000).contains(lo)) {
                        let _ = lo;
                        out.push_str(&s[i..i + 12]);
                        i += 12;
                        continue;
                    }
                    out.push_str("\\ufffd");
                    i += 6;
                    continue;
                }
                if (0xDC00..0xE000).contains(&cp) {
                    out.push_str("\\ufffd");
                    i += 6;
                    continue;
                }
            }
            // Copy the escape pair as-is (so "\\\\u" isn't mistaken for an escape).
            out.push_str(&s[i..i + 2]);
            i += 2;
            continue;
        }
        let ch = s[i..].chars().next().unwrap_or('\u{FFFD}');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn sort_js(names: &mut [String]) {
    names.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
}

/// Reads new complete lines from every device's logs whose name starts with `prefix`, since the
/// cursors stored in `log_cursors`. A trailing partial line (mid-sync) is left for the next read.
/// A file that shrank is re-read from the start. Events come back sorted by HLC.
pub fn read_new_events(conn: &Connection, library_root: &Path, prefix: &str) -> Result<Vec<ReadEvent>> {
    let root = devices_dir(library_root);
    let Ok(entries) = std::fs::read_dir(&root) else { return Ok(Vec::new()) };
    let mut device_ids: Vec<String> = entries.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    sort_js(&mut device_ids);
    let mut out: Vec<ReadEvent> = Vec::new();
    for device_id in device_ids {
        let dir = root.join(&device_id);
        let Ok(listing) = std::fs::read_dir(&dir) else { continue };
        let mut files: Vec<String> = listing
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|f| f.starts_with(prefix) && f.ends_with(".jsonl") && !f.contains(".sync-conflict-"))
            .collect();
        sort_js(&mut files);
        for f in files {
            let abs = dir.join(&f);
            let key = format!("{device_id}/{f}");
            let Ok(st) = std::fs::metadata(&abs) else { continue };
            let size = st.len() as i64;
            let mtime = mtime_ms(&st);
            let cur: Option<(i64, i64, i64)> = conn
                .query_row("SELECT offset, size, mtime_ms FROM log_cursors WHERE file = ?", [&key], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })
                .optional()?;
            let mut offset = match cur {
                Some((o, _, _)) if o <= size => o,
                _ => 0,
            };
            if let Some((o, _, m)) = cur
                && o == size
                && m == mtime
            {
                continue;
            }
            let mut file = std::fs::File::open(&abs).at(&abs)?;
            let now_size = file.metadata().at(&abs)?.len() as i64;
            if offset > now_size {
                offset = 0;
            }
            file.seek(SeekFrom::Start(offset as u64)).at(&abs)?;
            let mut buf = Vec::with_capacity((now_size - offset).max(0) as usize);
            file.read_to_end(&mut buf).at(&abs)?;
            let Some(last_nl) = buf.iter().rposition(|&b| b == b'\n') else { continue };
            let text = String::from_utf8_lossy(&buf[..last_nl]);
            for line in text.split('\n') {
                if crate::js::trim(line).is_empty() {
                    continue;
                }
                let Some(Value::Object(obj)) = parse_line(line) else { continue };
                let Some(Value::String(hlc)) = obj.get("hlc") else { continue };
                out.push(ReadEvent { hlc: hlc.clone(), device_id: device_id.clone(), file: f.clone(), fields: obj.clone() });
            }
            offset += last_nl as i64 + 1;
            conn.execute(
                "INSERT INTO log_cursors(file, offset, size, mtime_ms) VALUES (?, ?, ?, ?) ON CONFLICT(file) DO UPDATE SET offset = excluded.offset, size = excluded.size, mtime_ms = excluded.mtime_ms",
                params![key, offset, now_size, mtime],
            )?;
        }
    }
    out.sort_by(|a, b| a.hlc.encode_utf16().cmp(b.hlc.encode_utf16()));
    Ok(out)
}
