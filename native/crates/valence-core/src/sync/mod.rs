//! Multi-device state shared through Syncthing (port of `src/main/sync/*`): per-device logs
//! (plays, favorites, ledger), HLC ordering, import claims, m3u8 playlists and the `.stignore`
//! block. File formats are shared with the Android app (`android/core`) byte for byte.

pub mod claims;
pub mod device_log;
pub mod favorites;
pub mod hlc;
pub mod ledger;
pub mod m3u;
pub mod plays;
pub mod posix;
pub mod stignore;

use std::sync::Arc;

use parking_lot::Mutex;
use serde::Serialize;

/// The library's HLC, shared by the device log and the favorites table.
pub type SharedClock = Arc<Mutex<hlc::HlcClock>>;

pub fn shared_clock(device_id: &str) -> SharedClock {
    Arc::new(Mutex::new(hlc::HlcClock::new(device_id)))
}

/// `new Date(ms).toISOString()`.
pub fn iso_from_ms(ms: i64) -> String {
    match chrono::DateTime::from_timestamp_millis(ms) {
        Some(t) => t.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
        None => "1970-01-01T00:00:00.000Z".into(),
    }
}

/// `new Date().toISOString()`.
pub fn iso_now() -> String {
    iso_from_ms(hlc::system_now() as i64)
}

/// `JSON.stringify(value, null, 1)` (one-space indent, the format of every JSON file Valence
/// writes into the library and data folder).
pub fn json_pretty1<T: Serialize>(value: &T) -> String {
    crate::js::json_stringify_pretty(value, b" ")
}

/// `JSON.stringify(value, null, 2)`.
pub fn json_pretty2<T: Serialize>(value: &T) -> String {
    crate::js::json_stringify_pretty(value, b"  ")
}

/// Deserializes a JSON number written by JavaScript (which has one number type) into an i64,
/// accepting fractional values (rounded like `Math.round`).
pub(crate) fn de_lenient_i64<'de, D: serde::Deserializer<'de>>(d: D) -> Result<i64, D::Error> {
    use serde::Deserialize;
    let v = serde_json::Value::deserialize(d)?;
    match v {
        serde_json::Value::Number(n) => Ok(n.as_i64().unwrap_or_else(|| crate::js::round_i64(n.as_f64().unwrap_or(0.0)))),
        serde_json::Value::String(s) => Ok(crate::js::round_i64(crate::js::to_number(&s))),
        _ => Err(serde::de::Error::custom("expected a number")),
    }
}

/// Writes a file atomically: `<file><suffix>` first, then a rename over the target, so Syncthing
/// and readers never see half a file.
pub fn write_atomic(file: &std::path::Path, data: &[u8], tmp_suffix: &str) -> crate::Result<()> {
    use crate::error::IoContext;
    let mut tmp = file.as_os_str().to_owned();
    tmp.push(tmp_suffix);
    let tmp = std::path::PathBuf::from(tmp);
    std::fs::write(&tmp, data).at(&tmp)?;
    if let Err(e) = std::fs::rename(&tmp, file) {
        let _ = std::fs::remove_file(&tmp);
        return Err(crate::Error::io_at(file, e));
    }
    Ok(())
}
