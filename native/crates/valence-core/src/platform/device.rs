//! Random per-device identifier, persisted in local app data (`device.json`, shared with the
//! Electron build). Internal only — never displayed as a name.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{IoContext, Result};

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeviceFile {
    id: Option<String>,
    created_at: Option<String>,
}

fn valid_id(id: &str) -> bool {
    id.len() >= 12 && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// 16 lowercase hex characters from the OS random source.
pub fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    if getrandom::fill(&mut buf).is_err() {
        // Practically unreachable; fall back to time-derived bytes rather than failing startup.
        let t = crate::sync::hlc::system_now();
        for (i, b) in buf.iter_mut().enumerate() {
            *b = (t >> ((i % 8) * 8)) as u8 ^ (i as u8).wrapping_mul(31);
        }
    }
    hex::encode(buf)
}

pub fn load_device_id(data_dir: &Path) -> Result<String> {
    let file = data_dir.join("device.json");
    if let Ok(text) = std::fs::read_to_string(&file)
        && let Ok(j) = serde_json::from_str::<DeviceFile>(&text)
        && let Some(id) = j.id.filter(|id| valid_id(id))
    {
        return Ok(id);
    }
    let id = random_hex(8);
    std::fs::create_dir_all(data_dir).at(data_dir)?;
    let doc = DeviceFile { id: Some(id.clone()), created_at: Some(crate::sync::iso_now()) };
    std::fs::write(&file, serde_json::to_string(&doc)?).at(&file)?;
    Ok(id)
}
