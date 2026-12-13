//! `yt-dlp --flat-playlist -J <playlist>` output → entries (pure). Flat entries carry the uploading
//! channel but no upload date; deleted and private videos come back without a channel.

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistEntry {
    pub id: String,
    pub title: String,
    pub duration_sec: Option<u32>,
    pub channel_id: Option<String>,
    pub channel: Option<String>,
    /// Deleted / private / unavailable in this region.
    pub unavailable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlatPlaylist {
    pub title: Option<String>,
    pub entries: Vec<PlaylistEntry>,
}

static GONE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^\[(deleted|private|unavailable) video\]$").expect("static regex"));

fn s(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str).map(str::to_string)
}

pub fn parse_flat_playlist(json: &str) -> Result<FlatPlaylist, serde_json::Error> {
    let j: Value = serde_json::from_str(json)?;
    let mut entries = Vec::new();
    let mut seen = HashSet::new();
    for e in j.get("entries").and_then(Value::as_array).into_iter().flatten() {
        let Some(id) = s(e.get("id")) else { continue };
        if !seen.insert(id.clone()) {
            continue;
        }
        let title = s(e.get("title")).unwrap_or_else(|| id.clone());
        let availability = s(e.get("availability"));
        entries.push(PlaylistEntry {
            unavailable: GONE.is_match(&title) || matches!(availability.as_deref(), Some("private" | "needs_auth")),
            duration_sec: e.get("duration").and_then(Value::as_f64).map(|d| d.round() as u32),
            channel_id: s(e.get("channel_id")),
            channel: s(e.get("channel")).or_else(|| s(e.get("uploader"))),
            title,
            id,
        });
    }
    Ok(FlatPlaylist { title: s(j.get("title")), entries })
}

static LIST_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(PL|UU|OL|FL|LL|RD)[A-Za-z0-9_-]{10,}$").expect("static regex"));
static YT_HOST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(^|\.)youtube\.com$|^youtu\.be$").expect("static regex"));

/// A YouTube playlist link (or bare list id) → canonical playlist URL; None if it isn't one.
pub fn playlist_url(input: Option<&str>) -> Option<String> {
    let s = input.unwrap_or("").trim();
    if s.is_empty() {
        return None;
    }
    if LIST_ID.is_match(s) {
        return Some(format!("https://www.youtube.com/playlist?list={s}"));
    }
    let u = url::Url::parse(s).ok()?;
    if !YT_HOST.is_match(u.host_str().unwrap_or("")) {
        return None;
    }
    let list = u.query_pairs().find(|(k, _)| k == "list").map(|(_, v)| v.into_owned()).filter(|l| !l.is_empty())?;
    Some(format!(
        "https://www.youtube.com/playlist?list={}",
        percent_encoding::utf8_percent_encode(&list, percent_encoding::NON_ALPHANUMERIC)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::youtube::metadata::SIIVAGUNNER_CHANNEL_ID;
    use crate::youtube::testdata::fx;

    #[test]
    fn reads_a_real_flat_playlist() {
        let p = parse_flat_playlist(&fx("flat-playlist.json")).unwrap();
        assert_eq!(p.title.as_deref(), Some("Phoenix Wright: Ace Attorney - Dual Destinies"));
        assert_eq!(p.entries.len(), 6);
        assert!(p.entries.iter().all(|e| e.channel_id.as_deref() == Some(SIIVAGUNNER_CHANNEL_ID) && !e.unavailable));
        let e = p.entries.iter().find(|e| e.id == "hj5YJf94QdQ").unwrap();
        assert_eq!((e.duration_sec, e.channel.as_deref()), (Some(18), Some("SiIvaGunner")));
    }

    #[test]
    fn marks_deleted_videos_and_other_channels() {
        let p = parse_flat_playlist(
            r#"{"entries":[{"id":"a","title":"[Deleted video]","channel_id":null},{"id":"b","title":"Some cover","channel_id":"UCother","channel":"Someone"},{"id":"b","title":"duplicate"}]}"#,
        )
        .unwrap();
        assert_eq!(p.entries.len(), 2);
        assert!(p.entries[0].unavailable && p.entries[0].id == "a");
        assert!(!p.entries[1].unavailable && p.entries[1].channel_id.as_deref() == Some("UCother"));
    }

    #[test]
    fn normalizes_playlist_links() {
        let want = Some("https://www.youtube.com/playlist?list=PLL0CQjrcN8D1Q6x4voxXUA4c4gOEsySA6".to_string());
        assert_eq!(playlist_url(Some("https://www.youtube.com/watch?v=hj5YJf94QdQ&list=PLL0CQjrcN8D1Q6x4voxXUA4c4gOEsySA6&index=6")), want);
        assert_eq!(playlist_url(Some("PLL0CQjrcN8D1Q6x4voxXUA4c4gOEsySA6")), want);
        assert_eq!(playlist_url(Some("https://www.youtube.com/watch?v=hj5YJf94QdQ")), None);
        assert_eq!(playlist_url(Some("https://example.com/?list=PL123")), None);
    }
}
