//! Picard-compatible tag naming (port of `src/shared/tag-schema.ts`).
//! See <https://picard-docs.musicbrainz.org/en/appendices/tag_mapping.html>.

use std::sync::LazyLock;

use regex::Regex;

use crate::js;
use crate::model::{SourceKind, TrackTags};

/// POPM owner used by Windows Explorer / WMP / MusicBee and read by most Android players.
pub const POPM_EMAIL: &str = "Windows Media Player 9 Series";

const STAR_TO_POPM: [u8; 6] = [0, 1, 64, 128, 196, 255];

pub fn stars_to_popm(stars: f64) -> u8 {
    let i = js::round(stars).clamp(0.0, 5.0) as usize;
    STAR_TO_POPM[i]
}

pub fn popm_to_stars(v: f64) -> u8 {
    if v == 0.0 || v.is_nan() {
        return 0;
    }
    if v < 32.0 {
        1
    } else if v < 96.0 {
        2
    } else if v < 160.0 {
        3
    } else if v < 224.0 {
        4
    } else {
        5
    }
}

pub fn format_gain(db: f64) -> String {
    format!("{}{} dB", if db >= 0.0 { "+" } else { "" }, js::to_fixed(db, 2))
}

pub fn format_peak(p: f64) -> String {
    js::to_fixed(p, 6)
}

pub fn parse_gain(s: Option<&str>) -> Option<f64> {
    let s = s.filter(|s| !s.is_empty())?;
    let n = js::parse_float(&s.replacen(',', ".", 1));
    n.is_finite().then_some(n)
}

static LRC_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^[\t\n\x0B\x0C\r \u{00A0}\u{FEFF}\u{2000}-\u{200A}]*\[\d{1,3}:\d{2}(?:[.:]\d{1,3})?\]").expect("static regex")
});

pub fn is_synced_lyrics(text: Option<&str>) -> bool {
    text.is_some_and(|t| !t.is_empty() && LRC_LINE.is_match(t))
}

/// Separator for multi-valued text in single-value containers (ID3v2.3 TXXX, display strings).
pub const MULTI_SEP: &str = "; ";

/// Custom fields: (TrackTags key, ID3 TXXX description, Vorbis key, MP4 freeform name).
pub const CUSTOM_FIELDS: [(&str, &str, &str, &str); 29] = [
    ("artists", "ARTISTS", "ARTISTS", "ARTISTS"),
    ("catalognumber", "CATALOGNUMBER", "CATALOGNUMBER", "CATALOGNUMBER"),
    ("barcode", "BARCODE", "BARCODE", "BARCODE"),
    ("musicbrainz_trackid", "MusicBrainz Release Track Id", "MUSICBRAINZ_RELEASETRACKID", "MusicBrainz Release Track Id"),
    ("musicbrainz_albumid", "MusicBrainz Album Id", "MUSICBRAINZ_ALBUMID", "MusicBrainz Album Id"),
    ("musicbrainz_releasegroupid", "MusicBrainz Release Group Id", "MUSICBRAINZ_RELEASEGROUPID", "MusicBrainz Release Group Id"),
    ("musicbrainz_artistid", "MusicBrainz Artist Id", "MUSICBRAINZ_ARTISTID", "MusicBrainz Artist Id"),
    ("musicbrainz_albumartistid", "MusicBrainz Album Artist Id", "MUSICBRAINZ_ALBUMARTISTID", "MusicBrainz Album Artist Id"),
    ("releasetype", "MusicBrainz Album Type", "RELEASETYPE", "MusicBrainz Album Type"),
    ("releasestatus", "MusicBrainz Album Status", "RELEASESTATUS", "MusicBrainz Album Status"),
    ("releasecountry", "MusicBrainz Album Release Country", "RELEASECOUNTRY", "MusicBrainz Album Release Country"),
    ("acoustid_id", "Acoustid Id", "ACOUSTID_ID", "Acoustid Id"),
    ("originaldate", "ORIGINALDATE", "ORIGINALDATE", "ORIGINALDATE"),
    ("valence_id", "VALENCE_ID", "VALENCE_ID", "VALENCE_ID"),
    ("valence_owner", "VALENCE_OWNER", "VALENCE_OWNER", "VALENCE_OWNER"),
    ("tidal_track_id", "TIDAL_TRACK_ID", "TIDAL_TRACK_ID", "TIDAL_TRACK_ID"),
    ("tidal_album_id", "TIDAL_ALBUM_ID", "TIDAL_ALBUM_ID", "TIDAL_ALBUM_ID"),
    ("bandcamp_item_id", "BANDCAMP_ITEM_ID", "BANDCAMP_ITEM_ID", "BANDCAMP_ITEM_ID"),
    ("bandcamp_track_id", "BANDCAMP_TRACK_ID", "BANDCAMP_TRACK_ID", "BANDCAMP_TRACK_ID"),
    ("bandcamp_url", "BANDCAMP_URL", "BANDCAMP_URL", "BANDCAMP_URL"),
    ("source", "VALENCE_SOURCE", "VALENCE_SOURCE", "VALENCE_SOURCE"),
    ("source_quality", "VALENCE_SOURCE_QUALITY", "VALENCE_SOURCE_QUALITY", "VALENCE_SOURCE_QUALITY"),
    ("hq_rip", "HIGH QUALITY RIP", "HIGH QUALITY RIP", "HIGH QUALITY RIP"),
    ("youtube_video_id", "YOUTUBE_VIDEO_ID", "YOUTUBE_VIDEO_ID", "YOUTUBE_VIDEO_ID"),
    ("youtube_uploaded", "YOUTUBE_UPLOADED", "YOUTUBE_UPLOADED", "YOUTUBE_UPLOADED"),
    ("gdrive_file_id", "GDRIVE_FILE_ID", "GDRIVE_FILE_ID", "GDRIVE_FILE_ID"),
    ("hqr_release", "HQR_RELEASE", "HQR_RELEASE", "HQR_RELEASE"),
    ("rip_game", "HQR_GAME", "HQR_GAME", "HQR_GAME"),
    ("rip_platform", "HQR_PLATFORM", "HQR_PLATFORM", "HQR_PLATFORM"),
];

/// ReplayGain uses Picard/foobar naming everywhere (TXXX in ID3, Vorbis keys, MP4 freeform).
pub const RG_FIELDS: [(&str, &str); 4] = [
    ("replaygain_track_gain", "REPLAYGAIN_TRACK_GAIN"),
    ("replaygain_track_peak", "REPLAYGAIN_TRACK_PEAK"),
    ("replaygain_album_gain", "REPLAYGAIN_ALBUM_GAIN"),
    ("replaygain_album_peak", "REPLAYGAIN_ALBUM_PEAK"),
];

pub fn multi_to_string(v: Option<&[String]>) -> Option<String> {
    v.filter(|v| !v.is_empty()).map(|v| v.join(MULTI_SEP))
}

static MULTI_SPLIT: LazyLock<Regex> =
    // `/\s*;\s*|\s*\/\s*(?=[0-9a-f]{8}-)/i`: Rust's regex has no lookahead, so the "/" case is
    // handled in `string_to_multi`.
    LazyLock::new(|| Regex::new(r"\s*;\s*").expect("static regex"));
static SLASH_BEFORE_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\s*/\s*([0-9a-f]{8}-)").expect("static regex"));

/// Splits multi-valued text ("A; B", or MBIDs joined by "/") into its values.
pub fn string_to_multi<S: AsRef<str>>(values: &[S]) -> Option<Vec<String>> {
    let mut out = Vec::new();
    for v in values {
        // Turn "id1 / id2" into "id1;id2" first (the lookahead in the TypeScript regex).
        let pre = SLASH_BEFORE_ID.replace_all(v.as_ref(), ";$1");
        for part in MULTI_SPLIT.split(&pre) {
            let t = js::trim(part);
            if !t.is_empty() {
                out.push(t.to_string());
            }
        }
    }
    (!out.is_empty()).then_some(out)
}

/// A `TrackTags` field as text, the way the custom-field writers store it (lists joined by "; ").
pub fn custom_value(tags: &TrackTags, key: &str) -> Option<String> {
    let s = |v: &Option<String>| v.clone().filter(|s| !s.is_empty());
    let m = |v: &Option<Vec<String>>| multi_to_string(v.as_deref());
    match key {
        "artists" => m(&tags.artists),
        "catalognumber" => s(&tags.catalognumber),
        "barcode" => s(&tags.barcode),
        "musicbrainz_trackid" => s(&tags.musicbrainz_trackid),
        "musicbrainz_albumid" => s(&tags.musicbrainz_albumid),
        "musicbrainz_releasegroupid" => s(&tags.musicbrainz_releasegroupid),
        "musicbrainz_artistid" => m(&tags.musicbrainz_artistid),
        "musicbrainz_albumartistid" => m(&tags.musicbrainz_albumartistid),
        "releasetype" => s(&tags.releasetype),
        "releasestatus" => s(&tags.releasestatus),
        "releasecountry" => s(&tags.releasecountry),
        "acoustid_id" => s(&tags.acoustid_id),
        "originaldate" => s(&tags.originaldate),
        "valence_id" => s(&tags.valence_id),
        "valence_owner" => s(&tags.valence_owner),
        "tidal_track_id" => s(&tags.tidal_track_id),
        "tidal_album_id" => s(&tags.tidal_album_id),
        "bandcamp_item_id" => s(&tags.bandcamp_item_id),
        "bandcamp_track_id" => s(&tags.bandcamp_track_id),
        "bandcamp_url" => s(&tags.bandcamp_url),
        "source" => tags.source.map(source_str).map(str::to_string),
        "source_quality" => s(&tags.source_quality),
        "hq_rip" => s(&tags.hq_rip),
        "youtube_video_id" => s(&tags.youtube_video_id),
        "youtube_uploaded" => s(&tags.youtube_uploaded),
        "gdrive_file_id" => s(&tags.gdrive_file_id),
        "hqr_release" => s(&tags.hqr_release),
        "rip_game" => s(&tags.rip_game),
        "rip_platform" => s(&tags.rip_platform),
        _ => None,
    }
}

/// Whether a custom field is already set (the reader only fills fields `common` left empty).
pub fn custom_is_set(tags: &TrackTags, key: &str) -> bool {
    match key {
        "artists" => tags.artists.is_some(),
        "musicbrainz_artistid" => tags.musicbrainz_artistid.is_some(),
        "musicbrainz_albumartistid" => tags.musicbrainz_albumartistid.is_some(),
        "source" => tags.source.is_some(),
        _ => custom_value(tags, key).is_some(),
    }
}

/// Sets a custom field from its stored text.
pub fn set_custom(tags: &mut TrackTags, key: &str, value: String) {
    let multi = |v: &str| string_to_multi(&[v]);
    match key {
        "artists" => tags.artists = multi(&value),
        "catalognumber" => tags.catalognumber = Some(value),
        "barcode" => tags.barcode = Some(value),
        "musicbrainz_trackid" => tags.musicbrainz_trackid = Some(value),
        "musicbrainz_albumid" => tags.musicbrainz_albumid = Some(value),
        "musicbrainz_releasegroupid" => tags.musicbrainz_releasegroupid = Some(value),
        "musicbrainz_artistid" => tags.musicbrainz_artistid = multi(&value),
        "musicbrainz_albumartistid" => tags.musicbrainz_albumartistid = multi(&value),
        "releasetype" => tags.releasetype = Some(value),
        "releasestatus" => tags.releasestatus = Some(value),
        "releasecountry" => tags.releasecountry = Some(value),
        "acoustid_id" => tags.acoustid_id = Some(value),
        "originaldate" => tags.originaldate = Some(value),
        "valence_id" => tags.valence_id = Some(value),
        "valence_owner" => tags.valence_owner = Some(value),
        "tidal_track_id" => tags.tidal_track_id = Some(value),
        "tidal_album_id" => tags.tidal_album_id = Some(value),
        "bandcamp_item_id" => tags.bandcamp_item_id = Some(value),
        "bandcamp_track_id" => tags.bandcamp_track_id = Some(value),
        "bandcamp_url" => tags.bandcamp_url = Some(value),
        // An unknown source name (not one this build knows) is dropped rather than kept as text.
        "source" => tags.source = parse_source(&value),
        "source_quality" => tags.source_quality = Some(value),
        "hq_rip" => tags.hq_rip = Some(value),
        "youtube_video_id" => tags.youtube_video_id = Some(value),
        "youtube_uploaded" => tags.youtube_uploaded = Some(value),
        "gdrive_file_id" => tags.gdrive_file_id = Some(value),
        "hqr_release" => tags.hqr_release = Some(value),
        "rip_game" => tags.rip_game = Some(value),
        "rip_platform" => tags.rip_platform = Some(value),
        _ => {}
    }
}

pub fn source_str(s: SourceKind) -> &'static str {
    match s {
        SourceKind::Tidal => "tidal",
        SourceKind::Bandcamp => "bandcamp",
        SourceKind::Import => "import",
        SourceKind::Hqrip => "hqrip",
        SourceKind::Youtube => "youtube",
    }
}

pub fn parse_source(s: &str) -> Option<SourceKind> {
    match s {
        "tidal" => Some(SourceKind::Tidal),
        "bandcamp" => Some(SourceKind::Bandcamp),
        "import" => Some(SourceKind::Import),
        "hqrip" => Some(SourceKind::Hqrip),
        "youtube" => Some(SourceKind::Youtube),
        _ => None,
    }
}

/// A ReplayGain field by key.
pub fn rg_value(tags: &TrackTags, key: &str) -> Option<f64> {
    match key {
        "replaygain_track_gain" => tags.replaygain_track_gain,
        "replaygain_track_peak" => tags.replaygain_track_peak,
        "replaygain_album_gain" => tags.replaygain_album_gain,
        "replaygain_album_peak" => tags.replaygain_album_peak,
        _ => None,
    }
}

pub fn set_rg(tags: &mut TrackTags, key: &str, v: f64) {
    match key {
        "replaygain_track_gain" => tags.replaygain_track_gain = Some(v),
        "replaygain_track_peak" => tags.replaygain_track_peak = Some(v),
        "replaygain_album_gain" => tags.replaygain_album_gain = Some(v),
        "replaygain_album_peak" => tags.replaygain_album_peak = Some(v),
        _ => {}
    }
}

/// The text written for a ReplayGain field ("+1.23 dB" for gains, "0.987654" for peaks).
pub fn gain_str(tags: &TrackTags, key: &str) -> Option<String> {
    let v = rg_value(tags, key).filter(|v| v.is_finite())?;
    Some(if key.ends_with("peak") { format_peak(v) } else { format_gain(v) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ratings_and_gains() {
        assert_eq!(stars_to_popm(4.0), 196);
        assert_eq!(popm_to_stars(196.0), 4);
        assert_eq!(popm_to_stars(255.0), 5);
        assert_eq!(popm_to_stars(1.0), 1);
        assert_eq!(format_gain(-6.5), "-6.50 dB");
        assert_eq!(format_gain(1.234), "+1.23 dB");
        assert_eq!(format_peak(0.98765432), "0.987654");
        assert_eq!(parse_gain(Some("-7,20 dB")), Some(-7.2));
        assert!(is_synced_lyrics(Some("intro\n[00:12.34]line")));
        assert!(!is_synced_lyrics(Some("just words")));
        assert_eq!(
            string_to_multi(&["a1b2c3d4-0000-0000-0000-000000000000 / b1b2c3d4-0000-0000-0000-000000000000"]),
            Some(vec!["a1b2c3d4-0000-0000-0000-000000000000".to_string(), "b1b2c3d4-0000-0000-0000-000000000000".to_string()])
        );
        assert_eq!(string_to_multi(&["A; B ;C"]), Some(vec!["A".into(), "B".into(), "C".into()]));
        assert_eq!(string_to_multi(&["AC/DC"]), Some(vec!["AC/DC".to_string()]));
    }
}
