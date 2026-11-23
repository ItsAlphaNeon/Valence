//! One-time carry-over from the Electron build. Its renderer kept the player's device-local state
//! (volume, EQ, ReplayGain mode, preamp, crossfade, shuffle/repeat, output device, and the resume
//! point) in Chromium localStorage under `valence.player.*`. valence-audio keeps the same keys in
//! `<data>/player.json`, so on the first native launch we copy them across; afterwards the native
//! file is the only source and this never runs again.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

const PREFIX: &str = "valence.player.";
/// Chromium's localStorage key layout: `_` + origin + `\0` + encoded key. The Electron app loads
/// its pages from `file://`.
const ORIGIN_KEY: &[u8] = b"_file://\x00";

/// Copies `valence.player.*` from the Electron build's localStorage into `player.json` when that
/// file doesn't exist yet. Best effort: any failure just leaves the defaults.
pub fn import_electron_player_state(data_dir: &Path) {
    let target = data_dir.join("player.json");
    let source = data_dir.join("Local Storage").join("leveldb");
    if target.exists() || !source.is_dir() {
        return;
    }
    match read_player_keys(&source) {
        Ok(map) if !map.is_empty() => {
            let n = map.len();
            match serde_json::to_string_pretty(&Value::Object(map)).map_err(std::io::Error::other).and_then(|s| std::fs::write(&target, s))
            {
                Ok(()) => tracing::info!("imported {n} player settings from the Electron build"),
                Err(e) => tracing::warn!("couldn't write {}: {e}", target.display()),
            }
        }
        Ok(_) => {}
        Err(e) => tracing::warn!("couldn't read the Electron build's player settings: {e:#}"),
    }
}

fn read_player_keys(source: &Path) -> anyhow::Result<Map<String, Value>> {
    // The Electron app may be running and holding the database's LOCK; read a private copy.
    let copy = TempDir::new()?;
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let name = entry.file_name();
        if name != "LOCK" && entry.file_type()?.is_file() {
            std::fs::copy(entry.path(), copy.0.join(&name))?;
        }
    }
    let opts = rusty_leveldb::Options { create_if_missing: false, ..rusty_leveldb::Options::default() };
    let mut db = rusty_leveldb::DB::open(&copy.0, opts)?;
    let mut it = db.new_iter()?;
    let mut out = Map::new();
    while let Some((k, v)) = rusty_leveldb::LdbIterator::next(&mut it) {
        let Some(key) = k.strip_prefix(ORIGIN_KEY).and_then(decode) else { continue };
        let Some(name) = key.strip_prefix(PREFIX) else { continue };
        // The renderer stored every value as JSON text.
        if let Some(value) = decode(&v).and_then(|s| serde_json::from_str::<Value>(&s).ok()) {
            out.insert(format!("{PREFIX}{name}"), value);
        }
    }
    Ok(out)
}

/// Chromium's localStorage string encoding: a 0x01 prefix for Latin-1, 0x00 for UTF-16LE.
fn decode(b: &[u8]) -> Option<String> {
    match b.split_first()? {
        (1, rest) => Some(rest.iter().map(|&c| c as char).collect()),
        (0, rest) if rest.len() % 2 == 0 => {
            String::from_utf16(&rest.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect::<Vec<_>>()).ok()
        }
        _ => None,
    }
}

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> std::io::Result<Self> {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!("valence-ls-import-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p)?;
        Ok(Self(p))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_both_chromium_string_encodings() {
        assert_eq!(decode(b"\x01valence.player.volume").as_deref(), Some("valence.player.volume"));
        let utf16: Vec<u8> = std::iter::once(0u8).chain("é♪".encode_utf16().flat_map(u16::to_le_bytes)).collect();
        assert_eq!(decode(&utf16).as_deref(), Some("é♪"));
        assert_eq!(decode(b""), None);
    }

    #[test]
    fn imports_player_keys_from_a_leveldb_written_like_chromium() {
        let dir = TempDir::new().unwrap();
        let data = dir.0.join("data");
        let ldb = data.join("Local Storage").join("leveldb");
        std::fs::create_dir_all(&ldb).unwrap();
        {
            let mut db = rusty_leveldb::DB::open(&ldb, rusty_leveldb::Options::default()).unwrap();
            let key = |k: &str| [ORIGIN_KEY, b"\x01", k.as_bytes()].concat();
            let val = |v: &str| [b"\x01".as_slice(), v.as_bytes()].concat();
            db.put(&key("valence.player.volume"), &val("0.35")).unwrap();
            db.put(&key("valence.player.resume"), &val(r#"{"ids":[3,4],"current":4,"positionMs":1234}"#)).unwrap();
            db.put(&key("valence.ui.sbClosed"), &val("[]")).unwrap();
            db.put(b"META:file://", b"x").unwrap();
            db.flush().unwrap();
        }
        import_electron_player_state(&data);
        let out: Value = serde_json::from_str(&std::fs::read_to_string(data.join("player.json")).unwrap()).unwrap();
        assert_eq!(out["valence.player.volume"], serde_json::json!(0.35));
        assert_eq!(out["valence.player.resume"]["current"], serde_json::json!(4));
        assert!(out.get("valence.ui.sbClosed").is_none());
        // Never overwrites the native file once it exists.
        std::fs::write(data.join("player.json"), "{}").unwrap();
        import_electron_player_state(&data);
        assert_eq!(std::fs::read_to_string(data.join("player.json")).unwrap(), "{}");
    }
}
