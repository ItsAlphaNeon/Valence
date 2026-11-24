//! SiIvaGunner upload metadata (pure). Rip titles are "`<track> - <game>`" and either half can
//! contain " - ", so the description's "Music:" line (the exact track name) splits them.
//!   Music: Swashbuckler Spectacular - A Truth-Plundering Author
//!   Composer: Noriyuki Iwadare
//!   Playlist: `https://www.youtube.com/playlist?list=…`
//!   Platform: Nintendo 3DS

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

pub const SIIVAGUNNER_CHANNEL_ID: &str = "UC9ecwl3FTG66jIKA9JRDtmg";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RipDescription {
    pub music: Option<String>,
    pub composer: Option<String>,
    pub platform: Option<String>,
    pub playlist: Option<String>,
}

static LINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^\s*(Music|Composers?|Platforms?|Playlist)\s*:\s*(.+?)\s*$").expect("static regex"));
static DASH_LEAD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*[-–—]\s*").expect("static regex"));

/// "Key: value" lines from the top of a rip description (first occurrence of each key wins).
pub fn parse_description(text: Option<&str>) -> RipDescription {
    let mut out = RipDescription::default();
    for line in text.unwrap_or("").split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let Some(m) = LINE.captures(line) else { continue };
        let key = m[1].to_lowercase();
        let slot = match key.trim_end_matches('s') {
            "music" => &mut out.music,
            "composer" => &mut out.composer,
            "platform" => &mut out.platform,
            "playlist" => &mut out.playlist,
            _ => continue,
        };
        if slot.is_none() {
            *slot = Some(m[2].to_string());
        }
    }
    out
}

/// The game half of a rip title: what follows the "Music:" track name, else the text after the
/// last " - ".
pub fn game_from_title(title: &str, music: Option<&str>) -> Option<String> {
    let t = title.trim();
    if let Some(m) = music.map(str::trim)
        && t.to_lowercase().starts_with(&m.to_lowercase())
        && let Some(rest) = t.get(m.len()..)
    {
        let rest = DASH_LEAD.replace(rest, "").trim().to_string();
        if !rest.is_empty() {
            return Some(rest);
        }
    }
    let i = t.rfind(" - ").filter(|i| *i > 0)?;
    Some(t[i + 3..].trim().to_string()).filter(|s| !s.is_empty())
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct YtInfo {
    pub id: String,
    pub title: String,
    pub description: Option<String>,
    pub channel_id: Option<String>,
    pub channel: Option<String>,
    pub timestamp: Option<f64>,
    pub release_timestamp: Option<f64>,
    pub upload_date: Option<String>,
    pub duration: Option<f64>,
    pub webpage_url: Option<String>,
}

static UPLOAD_DATE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\d{4})(\d{2})(\d{2})$").expect("static regex"));

/// When the rip went up: the premiere time when it had one, else the upload time, else the day.
pub fn uploaded_at(info: &YtInfo) -> Option<String> {
    if let Some(ts) = info.release_timestamp.filter(|t| *t != 0.0).or(info.timestamp.filter(|t| *t != 0.0)) {
        return chrono::DateTime::from_timestamp_millis((ts * 1000.0) as i64).map(|d| d.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string());
    }
    let m = UPLOAD_DATE.captures(info.upload_date.as_deref().unwrap_or(""))?;
    Some(format!("{}-{}-{}T00:00:00.000Z", &m[1], &m[2], &m[3]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::youtube::testdata::info;

    #[test]
    fn reads_a_real_description() {
        let i = info();
        assert_eq!(
            parse_description(i.description.as_deref()),
            RipDescription {
                music: Some("Swashbuckler Spectacular - A Truth-Plundering Author".into()),
                composer: Some("Noriyuki Iwadare".into()),
                playlist: Some("https://www.youtube.com/playlist?list=PLL0CQjrcN8D1Q6x4voxXUA4c4gOEsySA6".into()),
                platform: Some("Nintendo 3DS".into()),
            }
        );
    }

    #[test]
    fn splits_track_and_game() {
        let i = info();
        assert_eq!(
            game_from_title(&i.title, Some("Swashbuckler Spectacular - A Truth-Plundering Author")).as_deref(),
            Some("Phoenix Wright: Ace Attorney - Dual Destinies")
        );
        assert_eq!(game_from_title("Gourmet Race (Beta Mix) - Kirby Super Star", None).as_deref(), Some("Kirby Super Star"));
        assert_eq!(game_from_title("Just a title", None), None);
    }

    #[test]
    fn upload_times() {
        assert_eq!(uploaded_at(&info()).as_deref(), Some("2026-11-03T16:00:39.000Z"));
        let y = |ts: Option<f64>, rts: Option<f64>, day: Option<&str>| {
            uploaded_at(&YtInfo { timestamp: ts, release_timestamp: rts, upload_date: day.map(str::to_string), ..Default::default() })
        };
        assert_eq!(y(Some(1.0), Some(1_700_000_000.0), None).as_deref(), Some("2023-11-14T22:13:20.000Z"));
        assert_eq!(y(None, None, Some("20160109")).as_deref(), Some("2016-01-09T00:00:00.000Z"));
        assert_eq!(y(None, None, None), None);
    }
}
