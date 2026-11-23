//! Settings (port of `src/main/settings.ts` and `src/shared/ipc/settings.ts`).
//!
//! Device-local values live in `<dataDir>/settings.json`; library-wide values (keys starting with
//! `library.`, `transcode.`, `art.`, `genre.`, `metadata.`, `import.`, `discord.`, `lyrics.`) live
//! in `<library>/.valence/settings.json` as `{ key: { v, hlc } }`, so Syncthing conflict copies
//! merge newest-wins per key. Both files keep the Electron build's format.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender};
use parking_lot::Mutex;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::error::{IoContext, Result};
use crate::sync::hlc::HlcClock;
use crate::sync::{device_log::valence_dir, json_pretty1};
use crate::watch::{DebouncedWatcher, WatchMode};

const SHARED_PREFIXES: [&str; 8] = ["library.", "transcode.", "art.", "genre.", "metadata.", "import.", "discord.", "lyrics."];

/// Whether a key syncs through the library (`<library>/.valence/settings.json`).
pub fn is_shared_key(key: &str) -> bool {
    SHARED_PREFIXES.iter().any(|p| key.starts_with(p))
}

/// One shared value with the HLC of its last write.
#[derive(Debug, Clone, PartialEq)]
pub struct SharedEntry {
    pub v: Value,
    pub hlc: String,
}

/// The shared settings document, in file order.
pub type SharedDoc = indexmap_like::OrderedMap<SharedEntry>;

/// Merges two shared documents, newest HLC per key wins.
pub fn merge_shared(a: &SharedDoc, b: &SharedDoc) -> SharedDoc {
    let mut out = a.clone();
    for (k, e) in b.iter() {
        if out.get(k).is_none_or(|cur| e.hlc > cur.hlc) {
            out.insert(k.clone(), e.clone());
        }
    }
    out
}

fn parse_shared(v: Value) -> SharedDoc {
    let mut doc = SharedDoc::default();
    if let Value::Object(map) = v {
        for (k, e) in map {
            if let Value::Object(mut e) = e {
                let hlc = match e.get("hlc") {
                    Some(Value::String(h)) => h.clone(),
                    _ => continue,
                };
                let v = e.remove("v").unwrap_or(Value::Null);
                doc.insert(k, SharedEntry { v, hlc });
            }
        }
    }
    doc
}

fn shared_to_json(doc: &SharedDoc) -> Value {
    let mut m = Map::new();
    for (k, e) in doc.iter() {
        let mut entry = Map::new();
        entry.insert("v".into(), e.v.clone());
        entry.insert("hlc".into(), Value::String(e.hlc.clone()));
        m.insert(k.clone(), Value::Object(entry));
    }
    Value::Object(m)
}

fn read_json(file: &Path) -> Option<Value> {
    let bytes = std::fs::read(file).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn write_atomic(file: &Path, data: &str) -> Result<()> {
    crate::sync::write_atomic(file, data.as_bytes(), &format!(".{}.valence-tmp", std::process::id()))
}

/// A settings change: the key and its new value (JSON null when cleared).
#[derive(Debug, Clone, PartialEq)]
pub struct SettingChange {
    pub key: String,
    pub value: Value,
}

struct State {
    local: Map<String, Value>,
    shared: SharedDoc,
}

/// Thread-safe settings store. `get`/`set` mirror `settings:get` / `settings:set`; changes (local
/// or from another device) arrive on every `subscribe()` receiver.
pub struct Settings {
    data_dir: PathBuf,
    shared_dir: PathBuf,
    local_file: PathBuf,
    shared_file: PathBuf,
    defaults: Map<String, Value>,
    state: Mutex<State>,
    clock: Mutex<HlcClock>,
    subscribers: Mutex<Vec<Sender<SettingChange>>>,
    watcher: Mutex<Option<DebouncedWatcher>>,
}

impl Settings {
    /// Loads both files (merging and removing Syncthing conflict copies of the shared one).
    pub fn open(data_dir: &Path, library_root: &Path, device_id: &str, defaults: Map<String, Value>) -> Result<Arc<Settings>> {
        let shared_dir = valence_dir(library_root);
        let local_file = data_dir.join("settings.json");
        let local = match read_json(&local_file) {
            Some(Value::Object(m)) => m,
            _ => Map::new(),
        };
        let s = Settings {
            data_dir: data_dir.to_path_buf(),
            shared_file: shared_dir.join("settings.json"),
            shared_dir,
            local_file,
            defaults,
            state: Mutex::new(State { local, shared: SharedDoc::default() }),
            clock: Mutex::new(HlcClock::new(device_id)),
            subscribers: Mutex::new(Vec::new()),
            watcher: Mutex::new(None),
        };
        let shared = s.load_shared();
        s.state.lock().shared = shared;
        Ok(Arc::new(s))
    }

    fn load_shared(&self) -> SharedDoc {
        let mut doc = read_json(&self.shared_file).map(parse_shared).unwrap_or_default();
        // Merge Syncthing conflict copies, then drop them (their content is now in the main file).
        let mut merged = false;
        if let Ok(entries) = std::fs::read_dir(&self.shared_dir) {
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if !(name.starts_with("settings.sync-conflict-") && name.ends_with(".json")) {
                    continue;
                }
                let other = read_json(&e.path()).map(parse_shared).unwrap_or_default();
                doc = merge_shared(&doc, &other);
                let _ = std::fs::remove_file(e.path());
                merged = true;
            }
        }
        if merged && let Err(e) = self.persist_shared(&doc) {
            tracing::warn!("settings: could not save merged shared settings: {e}");
        }
        let mut clock = self.clock.lock();
        for (_, e) in doc.iter() {
            clock.observe(&e.hlc);
        }
        doc
    }

    fn persist_shared(&self, doc: &SharedDoc) -> Result<()> {
        std::fs::create_dir_all(&self.shared_dir).at(&self.shared_dir)?;
        write_atomic(&self.shared_file, &json_pretty1(&shared_to_json(doc)))
    }

    /// The value for `key` (a default when unset), or None.
    pub fn get(&self, key: &str) -> Option<Value> {
        let st = self.state.lock();
        if is_shared_key(key) {
            if let Some(e) = st.shared.get(key) {
                return Some(e.v.clone());
            }
        } else if let Some(v) = st.local.get(key) {
            return Some(v.clone());
        }
        self.defaults.get(key).cloned()
    }

    /// The value for `key` deserialized as `T`, or `fallback` when unset or of another type.
    pub fn get_or<T: DeserializeOwned>(&self, key: &str, fallback: T) -> T {
        self.get(key).and_then(|v| serde_json::from_value(v).ok()).unwrap_or(fallback)
    }

    /// Stores a value (JSON null clears it to null, like the Electron build) and notifies
    /// subscribers.
    pub fn set(&self, key: &str, value: Value) -> Result<()> {
        if is_shared_key(key) {
            let mut shared = self.load_shared();
            let hlc = self.clock.lock().tick();
            shared.insert(key.to_string(), SharedEntry { v: value.clone(), hlc });
            self.persist_shared(&shared)?;
            self.state.lock().shared = shared;
        } else {
            let json = {
                let mut st = self.state.lock();
                st.local.insert(key.to_string(), value.clone());
                json_pretty1(&Value::Object(st.local.clone()))
            };
            std::fs::create_dir_all(&self.data_dir).at(&self.data_dir)?;
            write_atomic(&self.local_file, &json)?;
        }
        self.emit(key, value);
        Ok(())
    }

    /// Every value: defaults, then local, then shared.
    pub fn all(&self) -> Map<String, Value> {
        let st = self.state.lock();
        let mut out = self.defaults.clone();
        for (k, v) in &st.local {
            out.insert(k.clone(), v.clone());
        }
        for (k, e) in st.shared.iter() {
            out.insert(k.clone(), e.v.clone());
        }
        out
    }

    /// Re-reads the shared file (e.g. after Syncthing updated it); returns the keys that changed
    /// and notifies subscribers about each.
    pub fn reload_shared(&self) -> Vec<String> {
        let after = self.load_shared();
        let before = std::mem::replace(&mut self.state.lock().shared, after.clone());
        let keys: BTreeSet<&String> = before.keys().chain(after.keys()).collect();
        let mut changed = Vec::new();
        for k in keys {
            if before.get(k).map(|e| &e.hlc) != after.get(k).map(|e| &e.hlc) {
                changed.push(k.clone());
            }
        }
        for k in &changed {
            self.emit(k, after.get(k).map(|e| e.v.clone()).unwrap_or(Value::Null));
        }
        changed
    }

    /// Receives every change from now on.
    pub fn subscribe(&self) -> Receiver<SettingChange> {
        let (tx, rx) = crossbeam_channel::unbounded();
        self.subscribers.lock().push(tx);
        rx
    }

    fn emit(&self, key: &str, value: Value) {
        let change = SettingChange { key: key.to_string(), value };
        self.subscribers.lock().retain(|s| s.send(change.clone()).is_ok());
    }

    /// Watches `.valence/settings*.json` so edits synced from other devices apply live (500 ms
    /// debounce). Best effort, like the Electron build: without the folder or OS support it's a
    /// no-op.
    pub fn watch(self: &Arc<Self>) {
        if !self.shared_dir.exists() {
            return;
        }
        let weak = Arc::downgrade(self);
        let w = DebouncedWatcher::start(&self.shared_dir, WatchMode::Flat, Duration::from_millis(500), move |paths: Vec<PathBuf>| {
            let relevant = paths.iter().any(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("settings")));
            if relevant && let Some(s) = weak.upgrade() {
                s.reload_shared();
            }
        });
        match w {
            Ok(w) => *self.watcher.lock() = Some(w),
            Err(e) => tracing::warn!("settings: watching {} failed: {e}", self.shared_dir.display()),
        }
    }

    /// Stops watching.
    pub fn close(&self) {
        self.watcher.lock().take();
    }
}

/// A tiny insertion-ordered map (the shared settings file keeps the order keys were first written,
/// like a JavaScript object).
pub mod indexmap_like {
    #[derive(Debug, Clone, PartialEq)]
    pub struct OrderedMap<V> {
        entries: Vec<(String, V)>,
    }

    impl<V> Default for OrderedMap<V> {
        fn default() -> Self {
            Self { entries: Vec::new() }
        }
    }

    impl<V> OrderedMap<V> {
        pub fn get(&self, k: &str) -> Option<&V> {
            self.entries.iter().find(|(key, _)| key == k).map(|(_, v)| v)
        }

        pub fn insert(&mut self, k: String, v: V) {
            match self.entries.iter_mut().find(|(key, _)| *key == k) {
                Some(slot) => slot.1 = v,
                None => self.entries.push((k, v)),
            }
        }

        pub fn iter(&self) -> impl Iterator<Item = (&String, &V)> {
            self.entries.iter().map(|(k, v)| (k, v))
        }

        pub fn keys(&self) -> impl Iterator<Item = &String> {
            self.entries.iter().map(|(k, _)| k)
        }

        pub fn len(&self) -> usize {
            self.entries.len()
        }

        pub fn is_empty(&self) -> bool {
            self.entries.is_empty()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_and_shared_keys_persist_and_merge_conflicts() {
        let data = tempfile::tempdir().expect("tmp");
        let lib = tempfile::tempdir().expect("tmp");
        let s = Settings::open(data.path(), lib.path(), "aaaaaaaaaaaa", Map::new()).expect("open");
        let rx = s.subscribe();
        s.set("ui.theme", Value::String("dark".into())).expect("set");
        s.set("library.template", Value::String("{title}".into())).expect("set");
        assert_eq!(rx.try_recv().map(|c| c.key).ok(), Some("ui.theme".to_string()));
        assert_eq!(s.get_or("library.template", String::new()), "{title}");
        assert!(lib.path().join(".valence/settings.json").exists());
        assert!(data.path().join("settings.json").exists());

        // Another device's newer conflict copy wins for its key and is removed after merging.
        let conflict = serde_json::json!({ "library.template": { "v": "{album}/{title}", "hlc": "zzzzzzzzz-0000-bbbbbbbbbbbb" } });
        let cfile = lib.path().join(".valence/settings.sync-conflict-20250101-000000-ABC.json");
        std::fs::write(&cfile, conflict.to_string()).expect("write");
        let changed = s.reload_shared();
        assert_eq!(changed, vec!["library.template".to_string()]);
        assert_eq!(s.get_or("library.template", String::new()), "{album}/{title}");
        assert!(!cfile.exists());

        let again = Settings::open(data.path(), lib.path(), "aaaaaaaaaaaa", Map::new()).expect("reopen");
        assert_eq!(again.get_or("ui.theme", String::new()), "dark");
        assert_eq!(again.get_or("library.template", String::new()), "{album}/{title}");
        assert_eq!(again.get("missing"), None);
    }
}
