//! What other devices have filed. Every import appends to its device's own `ledger.jsonl` after the
//! files are in place, and the small ledger gets here through Syncthing long before the files can:
//! those wait their turn in the pull queue, for hours on a big library. So a ledger line means
//! "this is on its way".

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::Value;

use super::device_log::devices_dir;

/// Release keys starting with `prefix` that a device other than `device_id` has filed into the
/// library.
pub fn keys_filed_elsewhere(library_root: &Path, device_id: &str, prefix: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let Ok(devices) = std::fs::read_dir(devices_dir(library_root)) else { return out };
    for d in devices.flatten() {
        let device = d.file_name().to_string_lossy().into_owned();
        if device == device_id {
            continue;
        }
        // A phone, or a desktop that has imported nothing, has no ledger.
        let Ok(bytes) = std::fs::read(d.path().join("ledger.jsonl")) else { continue };
        let text = String::from_utf8_lossy(&bytes);
        for line in text.split('\n') {
            if !line.contains(prefix) {
                continue;
            }
            // The last line of a file Syncthing is still delivering may not parse.
            let Some(Value::Object(obj)) = super::device_log::parse_line(line) else { continue };
            if let Some(Value::Array(keys)) = obj.get("keys") {
                for k in keys.iter().filter_map(Value::as_str) {
                    if k.starts_with(prefix) {
                        out.insert(k.to_string());
                    }
                }
            }
        }
    }
    out
}
