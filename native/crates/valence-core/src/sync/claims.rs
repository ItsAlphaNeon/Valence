//! Import claims in `<library>/.valence/locks/`. A device claims a release while it imports it, so
//! a second desktop that sees the claim through Syncthing waits. A claim is only a best effort for
//! that window: Syncthing isn't instant, so two devices can both claim, and the claim is released
//! as soon as the files are placed, while the files themselves can take hours to reach the other
//! devices. YouTube imports close that gap with the ledger (`ledger.rs`) and a last check of the
//! disk before filing.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};

use super::device_log::valence_dir;
use super::hlc::{NowFn, system_now};
use crate::error::{IoContext, Result};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Claim {
    pub device_id: String,
    pub keys: Vec<String>,
    #[serde(deserialize_with = "crate::sync::de_lenient_i64")]
    pub ts: i64,
    #[serde(deserialize_with = "crate::sync::de_lenient_i64")]
    pub ttl_ms: i64,
}

pub const DEFAULT_TTL_MS: u64 = 2 * 60 * 60 * 1000;

fn lock_file(library_root: &Path, key: &str) -> PathBuf {
    let digest = hex::encode(Sha1::digest(key.as_bytes()));
    valence_dir(library_root).join("locks").join(format!("{}.json", &digest[..24]))
}

fn read_claim(file: &Path) -> Option<Claim> {
    serde_json::from_str(&std::fs::read_to_string(file).ok()?).ok()
}

pub struct Claims {
    library_root: PathBuf,
    device_id: String,
    now: NowFn,
}

impl Claims {
    pub fn new(library_root: impl Into<PathBuf>, device_id: impl Into<String>) -> Self {
        Self::with_now(library_root, device_id, Arc::new(system_now))
    }

    pub fn with_now(library_root: impl Into<PathBuf>, device_id: impl Into<String>, now: NowFn) -> Self {
        Self { library_root: library_root.into(), device_id: device_id.into(), now }
    }

    fn now(&self) -> i64 {
        (self.now)() as i64
    }

    /// Live claim on any of `keys` held by another device, if any.
    pub fn held_elsewhere(&self, keys: &[String]) -> Option<Claim> {
        keys.iter()
            .filter_map(|k| read_claim(&lock_file(&self.library_root, k)))
            .find(|c| c.device_id != self.device_id && self.now() - c.ts < c.ttl_ms)
    }

    pub fn claim(&self, keys: &[String], ttl_ms: u64) -> Result<bool> {
        if self.held_elsewhere(keys).is_some() {
            return Ok(false);
        }
        let dir = valence_dir(&self.library_root).join("locks");
        std::fs::create_dir_all(&dir).at(&dir)?;
        let c = Claim { device_id: self.device_id.clone(), keys: keys.to_vec(), ts: self.now(), ttl_ms: ttl_ms as i64 };
        let json = crate::js::json_stringify(&c);
        for k in keys {
            let f = lock_file(&self.library_root, k);
            std::fs::write(&f, &json).at(&f)?;
        }
        Ok(true)
    }

    pub fn release(&self, keys: &[String]) {
        for k in keys {
            let f = lock_file(&self.library_root, k);
            if read_claim(&f).is_some_and(|c| c.device_id == self.device_id) {
                let _ = std::fs::remove_file(&f);
            }
        }
    }

    /// Removes this device's expired claims and any claims older than 7 days.
    pub fn sweep(&self) {
        let dir = valence_dir(&self.library_root).join("locks");
        let Ok(entries) = std::fs::read_dir(&dir) else { return };
        for e in entries.flatten() {
            let Some(c) = read_claim(&e.path()) else { continue };
            let age = self.now() - c.ts;
            if (c.device_id == self.device_id && age > c.ttl_ms) || age > 7 * 24 * 3600 * 1000 {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claims_block_other_devices_until_released() {
        let dir = tempfile::tempdir().expect("tmp");
        let a = Claims::new(dir.path(), "aaaaaaaaaaaa");
        let b = Claims::new(dir.path(), "bbbbbbbbbbbb");
        let keys = vec!["tidal:album:1".to_string()];
        assert!(a.claim(&keys, DEFAULT_TTL_MS).expect("claim"));
        assert!(!b.claim(&keys, DEFAULT_TTL_MS).expect("claim"));
        assert!(b.held_elsewhere(&keys).is_some());
        a.release(&keys);
        assert!(b.claim(&keys, DEFAULT_TTL_MS).expect("claim"));
    }
}
