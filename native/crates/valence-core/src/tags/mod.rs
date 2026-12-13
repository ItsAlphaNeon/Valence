//! Tag read/write (port of `src/main/tags/*`). MP3 gets ID3v2.3 UTF-16 (best Android/Windows
//! compatibility), FLAC/Ogg/Opus get Vorbis comments, M4A gets iTunes atoms; field naming follows
//! Picard (`crate::shared::tag_schema`).

mod containers;
mod ffprobe;
mod mpeg_header;
mod read;
mod write;

pub use read::{codec_id, probe_file};
pub use write::{write_rating, write_tags};

use crate::error::{Error, Result};
use crate::model::{Artwork, AudioFormat, TagPatch, TrackTags};

/// A file's tags, stream format and front cover.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProbeResult {
    pub tags: TrackTags,
    pub format: AudioFormat,
    pub picture: Option<Artwork>,
    /// Tag formats present ("ID3v2.3", "vorbis", "iTunes", ...).
    pub tag_types: Vec<String>,
}

/// What a write does to the embedded art.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum ArtworkChange {
    /// Leave the file's pictures as they are.
    #[default]
    Keep,
    /// Replace them with this picture (Some) or remove them (None).
    Set(Option<Artwork>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct WriteOptions {
    pub artwork: ArtworkChange,
    /// Remove every existing tag first (fresh import, Get Info). Default true.
    pub clean: bool,
}

impl Default for WriteOptions {
    fn default() -> Self {
        Self { artwork: ArtworkChange::Keep, clean: true }
    }
}

pub const AUDIO_EXTENSIONS: [&str; 24] = [
    "mp3", "flac", "m4a", "mp4", "aac", "alac", "ogg", "oga", "opus", "wav", "aif", "aiff", "aifc", "wma", "ape", "wv", "tta", "mpc",
    "mp2", "ac3", "dsf", "dff", "webm", "mka",
];

/// By extension, the desktop way (`"mp3"` with no dot counts too).
pub fn is_audio_path(path: &str) -> bool {
    let lower = path.to_lowercase();
    let ext = lower.rsplit('.').next().unwrap_or("");
    AUDIO_EXTENSIONS.contains(&ext)
}

/// Applies a Get Info patch: `null` or `""` removes a field, anything else replaces it. Values
/// must have the field's type (strings, numbers, booleans, string lists).
pub fn apply_patch(tags: &TrackTags, patch: &TagPatch) -> Result<TrackTags> {
    let serde_json::Value::Object(mut obj) = serde_json::to_value(tags)? else {
        return Err(Error::invalid("tags are not an object"));
    };
    for (k, v) in patch {
        let empty = v.is_null() || v.as_str() == Some("");
        if empty {
            obj.remove(k);
        } else {
            obj.insert(k.clone(), v.clone());
        }
    }
    // Drop explicit nulls so the result looks like a freshly read file.
    obj.retain(|_, v| !v.is_null());
    serde_json::from_value(serde_json::Value::Object(obj)).map_err(|e| Error::invalid(format!("invalid tag value: {e}")))
}
