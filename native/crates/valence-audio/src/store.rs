//! Device-local player settings and the resume point, kept in one JSON file under the same keys
//! the Electron build used in localStorage (`valence.player.volume`, `valence.player.resume`, …).
//! These never sync: volume, EQ and the output device belong to this machine.

use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::dsp::normalize_eq;
use crate::policy::clamp;
use crate::types::{EqState, RepeatMode, ResumePoint, RgMode};

pub const KEY: &str = "valence.player.";
pub const RESUME_KEY: &str = "valence.player.resume";

/// The player's own settings (the TS `Settings` in player.ts, minus the engine choice).
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerSettings {
    pub volume: f32,
    pub muted: bool,
    pub eq: EqState,
    pub rg_mode: RgMode,
    pub preamp_db: f32,
    pub crossfade_sec: f32,
    pub shuffle: bool,
    pub repeat: RepeatMode,
    pub output_device_id: String,
}

impl Default for PlayerSettings {
    fn default() -> Self {
        Self {
            volume: 0.8,
            muted: false,
            eq: EqState::default(),
            rg_mode: RgMode::Auto,
            preamp_db: 0.0,
            crossfade_sec: 0.0,
            shuffle: false,
            repeat: RepeatMode::Off,
            output_device_id: "default".into(),
        }
    }
}

pub struct Store {
    path: Option<PathBuf>,
    map: Map<String, Value>,
}

impl Store {
    /// Opens (or starts) the file; a missing or broken file starts empty.
    pub fn open(path: Option<PathBuf>) -> Self {
        let map = path
            .as_deref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .and_then(|v| match v {
                Value::Object(m) => Some(m),
                _ => None,
            })
            .unwrap_or_default();
        Self { path, map }
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    fn get_raw(&self, k: &str) -> Option<&Value> {
        self.map.get(&format!("{KEY}{k}"))
    }

    fn get<T: DeserializeOwned>(&self, k: &str) -> Option<T> {
        self.get_raw(k).and_then(|v| serde_json::from_value(v.clone()).ok())
    }

    pub fn set<T: Serialize>(&mut self, k: &str, v: &T) {
        if let Ok(v) = serde_json::to_value(v) {
            self.map.insert(format!("{KEY}{k}"), v);
        }
    }

    /// `loadSettings` from player.ts: each key validated, junk falls back to the default.
    pub fn settings(&self) -> PlayerSettings {
        let d = PlayerSettings::default();
        let num = |k: &str, lo: f64, hi: f64, def: f32| -> f32 {
            self.get_raw(k).and_then(Value::as_f64).filter(|n| n.is_finite()).map(|n| clamp(n, lo, hi) as f32).unwrap_or(def)
        };
        let eq = match self.get_raw("eq") {
            Some(Value::Object(o)) => {
                let gains: Option<Vec<f32>> =
                    o.get("gains").and_then(Value::as_array).map(|a| a.iter().map(|g| g.as_f64().unwrap_or(0.0) as f32).collect());
                let preset = o.get("preset").and_then(|p| serde_json::from_value(p.clone()).ok());
                normalize_eq(o.get("enabled").and_then(Value::as_bool), preset, gains.as_deref(), &EqState::default())
            }
            _ => EqState::default(),
        };
        PlayerSettings {
            volume: num("volume", 0.0, 1.0, d.volume),
            muted: self.get_raw("muted") == Some(&Value::Bool(true)),
            eq,
            rg_mode: self.get("rgMode").unwrap_or(d.rg_mode),
            preamp_db: num("preampDb", -12.0, 12.0, 0.0),
            crossfade_sec: num("crossfadeSec", 0.0, 12.0, 0.0),
            shuffle: self.get_raw("shuffle") == Some(&Value::Bool(true)),
            repeat: self.get("repeat").unwrap_or(d.repeat),
            output_device_id: self.get_raw("outputDeviceId").and_then(Value::as_str).map(str::to_string).unwrap_or(d.output_device_id),
        }
    }

    pub fn resume(&self) -> Option<ResumePoint> {
        self.map.get(RESUME_KEY).and_then(|v| serde_json::from_value::<ResumePoint>(v.clone()).ok()).filter(|r| !r.ids.is_empty())
    }

    pub fn set_resume(&mut self, r: &ResumePoint) {
        if let Ok(v) = serde_json::to_value(r) {
            self.map.insert(RESUME_KEY.into(), v);
        }
    }

    /// Writes the file atomically (temp file + rename).
    pub fn save(&self) {
        let Some(path) = &self.path else { return };
        let Ok(text) = serde_json::to_string_pretty(&Value::Object(self.map.clone())) else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, text).is_ok() && std::fs::rename(&tmp, path).is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{EqPreset, QueueSource, SourceKind};

    #[test]
    fn reads_the_electron_keys_and_validates() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("player.json");
        std::fs::write(
            &p,
            r#"{"valence.player.volume": 3, "valence.player.muted": true, "valence.player.rgMode": "album",
                "valence.player.eq": {"enabled": true, "preset": "Bass Boost", "gains": [6,5,4,2.5,1,0,0,0,0,40]},
                "valence.player.repeat": "nope", "valence.player.crossfadeSec": 5, "valence.player.outputDeviceId": "x",
                "valence.player.resume": {"ids": [3,4], "source": {"kind": "album", "id": "9"}, "current": 4, "positionMs": 1234}}"#,
        )
        .unwrap();
        let s = Store::open(Some(p.clone()));
        let st = s.settings();
        assert_eq!(st.volume, 1.0);
        assert!(st.muted);
        assert_eq!(st.rg_mode, RgMode::Album);
        assert!(st.eq.enabled);
        assert_eq!(st.eq.preset, EqPreset::BassBoost);
        assert_eq!(st.eq.gains[9], 12.0);
        assert_eq!(st.repeat, RepeatMode::Off);
        assert_eq!(st.crossfade_sec, 5.0);
        assert_eq!(st.output_device_id, "x");
        let r = s.resume().unwrap();
        assert_eq!(
            r,
            ResumePoint { ids: vec![3, 4], source: Some(QueueSource::new(SourceKind::Album).with_id("9")), current: 4, position_ms: 1234 }
        );

        let mut s2 = Store::open(Some(p.clone()));
        s2.set("volume", &0.5);
        s2.save();
        assert_eq!(Store::open(Some(p)).settings().volume, 0.5);
    }

    #[test]
    fn missing_file_gives_defaults() {
        let s = Store::open(None);
        assert_eq!(s.settings(), PlayerSettings::default());
        assert!(s.resume().is_none());
    }
}
