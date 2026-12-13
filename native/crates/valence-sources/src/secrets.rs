//! Secret storage shared with the Electron build (`createSecretStore` in `src/main/app-context.ts`):
//! `<dataDir>/secrets.json` maps keys to `"p:<plain>"` or `"e:<base64 safeStorage blob>"`. Electron's
//! userData folder is the data folder itself (`configureDataDir` sets it), so the `safeStorage` key
//! lives in `<dataDir>/Local State`. Both forms are read; writes are encrypted with that key when it
//! can be unwrapped (Windows), so either build can read what the other wrote, else stored plain.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use parking_lot::Mutex;

use crate::os_crypt::OsCryptKey;

pub trait SecretStore: Send + Sync {
    fn get(&self, key: &str) -> Option<String>;
    /// `None` removes the key.
    fn set(&self, key: &str, value: Option<&str>);
}

pub type Secrets = Arc<dyn SecretStore>;

/// `<dataDir>/secrets.json`, Electron-compatible.
pub struct FileSecretStore {
    file: PathBuf,
    key: Option<OsCryptKey>,
    cache: Mutex<BTreeMap<String, String>>,
}

impl FileSecretStore {
    /// Opens the store in `data_dir`, unwrapping the `safeStorage` key from `<data_dir>/Local State`
    /// when present.
    pub fn open(data_dir: &Path) -> Arc<Self> {
        Self::with_key(data_dir, OsCryptKey::load(data_dir))
    }

    pub fn with_key(data_dir: &Path, key: Option<OsCryptKey>) -> Arc<Self> {
        let file = data_dir.join("secrets.json");
        let cache = Mutex::new(read_file(&file));
        Arc::new(FileSecretStore { file, key, cache })
    }

    /// Whether new values are written encrypted.
    pub fn encrypts(&self) -> bool {
        self.key.is_some()
    }

    fn encode(&self, v: &str) -> String {
        match self.key.as_ref().and_then(|k| k.encrypt(v.as_bytes())) {
            Some(blob) => format!("e:{}", B64.encode(blob)),
            None => format!("p:{v}"),
        }
    }

    fn decode(&self, v: &str) -> Option<String> {
        if let Some(b64) = v.strip_prefix("e:") {
            let blob = B64.decode(b64).ok()?;
            let plain = self.key.as_ref()?.decrypt(&blob)?;
            return String::from_utf8(plain).ok();
        }
        Some(v.get(2..).unwrap_or("").to_string())
    }
}

fn read_file(file: &Path) -> BTreeMap<String, String> {
    std::fs::read_to_string(file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

impl SecretStore for FileSecretStore {
    fn get(&self, key: &str) -> Option<String> {
        let v = self.cache.lock().get(key).cloned()?;
        if v.is_empty() {
            return None;
        }
        self.decode(&v)
    }

    fn set(&self, key: &str, value: Option<&str>) {
        let mut cache = self.cache.lock();
        // Keep what the other build wrote since we loaded.
        let mut doc = read_file(&self.file);
        for (k, v) in cache.iter() {
            doc.entry(k.clone()).or_insert_with(|| v.clone());
        }
        match value {
            Some(v) => {
                doc.insert(key.to_string(), self.encode(v));
            }
            None => {
                doc.remove(key);
            }
        }
        let text = valence_core::js::json_stringify_pretty(&doc, b" ");
        if let Some(dir) = self.file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = self.file.with_extension(format!("json.{}.valence-tmp", std::process::id()));
        let written = std::fs::write(&tmp, text.as_bytes()).and_then(|_| std::fs::rename(&tmp, &self.file));
        if let Err(e) = written {
            let _ = std::fs::remove_file(&tmp);
            tracing::warn!(file = %self.file.display(), "could not save secrets: {e}");
        }
        *cache = doc;
    }
}

/// In-memory store (tests, fake backends).
#[derive(Default)]
pub struct MemorySecrets(Mutex<BTreeMap<String, String>>);

impl MemorySecrets {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }
    pub fn with(entries: &[(&str, &str)]) -> Arc<Self> {
        Arc::new(MemorySecrets(Mutex::new(entries.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect())))
    }
}

impl SecretStore for MemorySecrets {
    fn get(&self, key: &str) -> Option<String> {
        self.0.lock().get(key).cloned()
    }
    fn set(&self, key: &str, value: Option<&str>) {
        let mut m = self.0.lock();
        match value {
            Some(v) => {
                m.insert(key.to_string(), v.to_string());
            }
            None => {
                m.remove(key);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_writes_the_electron_format() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("secrets.json"), r#"{"a":"p:plain value","b":"e:AAAA"}"#).unwrap();
        let plain = FileSecretStore::with_key(dir.path(), None);
        assert_eq!(plain.get("a").as_deref(), Some("plain value"));
        // An encrypted value without the key reads as missing, like a failed safeStorage decrypt.
        assert_eq!(plain.get("b"), None);
        plain.set("c", Some("x"));
        let doc: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.path().join("secrets.json")).unwrap()).unwrap();
        assert_eq!(doc["c"], "p:x");
        assert_eq!(doc["a"], "p:plain value");

        let key = OsCryptKey::from_bytes([3u8; 32]);
        let enc = FileSecretStore::with_key(dir.path(), Some(key.clone()));
        enc.set("tidal.tokens", Some("{\"accessToken\":\"t\"}"));
        let raw: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.path().join("secrets.json")).unwrap()).unwrap();
        let stored = raw["tidal.tokens"].as_str().unwrap();
        assert!(stored.starts_with("e:"));
        let blob = B64.decode(&stored[2..]).unwrap();
        assert_eq!(&blob[..3], b"v10");
        assert_eq!(FileSecretStore::with_key(dir.path(), Some(key)).get("tidal.tokens").as_deref(), Some("{\"accessToken\":\"t\"}"));
        enc.set("c", None);
        assert_eq!(FileSecretStore::with_key(dir.path(), None).get("c"), None);
        assert_eq!(FileSecretStore::with_key(dir.path(), None).get("a").as_deref(), Some("plain value"));
    }
}
