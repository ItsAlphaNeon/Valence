//! Pure parsers for the SiIvaGunner album mirrors (no I/O; fixture-tested):
//!   highquality.rip/albums.html — `<h3>Album</h3><ul><li><a href="drive folder">MP3|FLAC|OGG</a>…`
//!   sgfr.highquality.rip/albumpage.js — the albumData list; `sgfr-<id>/index.html` — Drive folders, Bandcamp
//!   drive.google.com/embeddedfolderview — public folder listing (no sign-in)

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use super::ipc::HqrSgfrType;
use crate::bandcamp::parse::decode_entities;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DriveFormat {
    Flac,
    Mp3,
    Ogg,
}

/// Drive folder ids per format offered.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriveFolders {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flac: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mp3: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ogg: Option<String>,
}

impl DriveFolders {
    pub fn is_empty(&self) -> bool {
        self.flac.is_none() && self.mp3.is_none() && self.ogg.is_none()
    }
    pub fn get(&self, f: DriveFormat) -> Option<&String> {
        match f {
            DriveFormat::Flac => self.flac.as_ref(),
            DriveFormat::Mp3 => self.mp3.as_ref(),
            DriveFormat::Ogg => self.ogg.as_ref(),
        }
    }
}

pub static FOLDER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"drive\.google\.com/drive/(?:u/\d+/)?folders/([A-Za-z0-9_-]{10,})").expect("static regex"));
static TAGS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]*>").expect("static regex"));
static WS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").expect("static regex"));
static LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?is)<a\b[^>]*href="([^"]+)"[^>]*>(.*?)</a>"#).expect("static regex"));

fn strip_tags(s: &str) -> String {
    WS.replace_all(&decode_entities(&TAGS.replace_all(s, "")), " ").trim().to_string()
}

/// Drive folder links in an HTML fragment, keyed by their link text (MP3 / FLAC / OGG; others ignored).
pub fn drive_folder_links(html: &str) -> DriveFolders {
    let mut out = DriveFolders::default();
    for m in LINK.captures_iter(html) {
        let Some(id) = FOLDER_RE.captures(&m[1]).map(|c| c[1].to_string()) else { continue };
        let slot = match strip_tags(&m[2]).to_lowercase().as_str() {
            "flac" => &mut out.flac,
            "mp3" => &mut out.mp3,
            "ogg" => &mut out.ogg,
            _ => continue,
        };
        if slot.is_none() {
            *slot = Some(id);
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlbumIndexEntry {
    pub title: String,
    pub folders: DriveFolders,
}

static H3_UL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<h3[^>]*>(.*?)</h3>\s*<ul[^>]*>(.*?)</ul>").expect("static regex"));

/// highquality.rip/albums.html → albums with at least one audio folder, in page order.
pub fn parse_album_index(html: &str) -> Vec<AlbumIndexEntry> {
    H3_UL
        .captures_iter(html)
        .filter_map(|m| {
            let title = strip_tags(&m[1]);
            let folders = drive_folder_links(&m[2]);
            (!title.is_empty() && !folders.is_empty()).then_some(AlbumIndexEntry { title, folders })
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SgfrListEntry {
    /// "0016", "s0003", "c0004", "0017-b"
    pub id: String,
    pub title: String,
    pub kind: HqrSgfrType,
}

static SGFR_OBJ: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{\s*ID\s*:[\s\S]*?\}").expect("static regex"));
static UNQUOTE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\\(.)").expect("static regex"));

fn sgfr_field(src: &str, name: &str) -> Option<String> {
    let re = Regex::new(&format!(r"\b{name}\s*:\s*'((?:[^'\\]|\\.)*)'")).ok()?;
    re.captures(src).map(|c| c[1].to_string())
}

/// The albumData array of sgfr.highquality.rip/albumpage.js. Title + Optional make the display title.
pub fn parse_sgfr_list(js: &str) -> Vec<SgfrListEntry> {
    let mut out = Vec::new();
    for m in SGFR_OBJ.find_iter(js) {
        let src = m.as_str();
        let (Some(id), Some(title)) = (sgfr_field(src, "ID").filter(|s| !s.is_empty()), sgfr_field(src, "Title").filter(|s| !s.is_empty()))
        else {
            continue;
        };
        let kind = match sgfr_field(src, "Type").as_deref() {
            Some("Album") => HqrSgfrType::Album,
            Some("Single") => HqrSgfrType::Single,
            Some("Soundtrack") => HqrSgfrType::Soundtrack,
            _ => continue,
        };
        let optional = sgfr_field(src, "Optional").map(|o| UNQUOTE.replace_all(&o, "$1").trim().to_string()).filter(|o| !o.is_empty());
        let mut full = UNQUOTE.replace_all(&title, "$1").into_owned();
        if let Some(o) = optional {
            full = format!("{full} {o}");
        }
        out.push(SgfrListEntry { id, title: full, kind });
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SgfrPage {
    /// Full release name from the page splash, e.g. "SGFR Arrangement Series Vol. 16 - Mahjong Bangers".
    pub title: Option<String>,
    pub folders: DriveFolders,
    pub bandcamp_url: Option<String>,
}

static SPLASH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?is)<div[^>]*class="albumsplash"[^>]*>\s*<span>(.*?)</span>"#).expect("static regex"));
static BC_LINK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)href="(https://[a-z0-9-]+\.bandcamp\.com/(?:album|track)/[^"]+)""#).expect("static regex"));

pub fn parse_sgfr_page(html: &str) -> SgfrPage {
    SgfrPage {
        title: SPLASH.captures(html).map(|c| strip_tags(&c[1])).filter(|t| !t.is_empty()),
        folders: drive_folder_links(html),
        bandcamp_url: BC_LINK.captures(html).map(|c| c[1].to_string()),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriveEntry {
    pub id: String,
    pub name: String,
    pub folder: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriveListing {
    pub title: Option<String>,
    pub entries: Vec<DriveEntry>,
}

static FLIP_ENTRY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"<div class="flip-entry" id="entry-([A-Za-z0-9_-]+)"[\s\S]*?<a href="([^"]+)"[\s\S]*?<div class="flip-entry-title">([\s\S]*?)</div>"#)
        .expect("static regex")
});
static TITLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<title>([\s\S]*?)</title>").expect("static regex"));

/// drive.google.com/embeddedfolderview?id=… → entries; None when the page isn't a folder listing.
pub fn parse_drive_folder(html: &str) -> Option<DriveListing> {
    if !html.contains(r#"class="flip-entries""#) {
        return None;
    }
    let title = TITLE.captures(html).map(|c| decode_entities(&c[1]).trim().to_string()).filter(|t| !t.is_empty());
    let entries = FLIP_ENTRY
        .captures_iter(html)
        .map(|m| DriveEntry { id: m[1].to_string(), name: decode_entities(&m[3]).trim().to_string(), folder: FOLDER_RE.is_match(&m[2]) })
        .collect();
    Some(DriveListing { title, entries })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DriveHtmlKind {
    Quota,
    Captcha,
    Confirm(String),
    Missing,
    Unknown,
}

static CAPTCHA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)captcha|unusual traffic|automated queries").expect("static regex"));
static QUOTA: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)quota (has been )?exceeded|too many users have (viewed|downloaded)|download quota").expect("static regex")
});
static FORM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)<form[^>]*id="download-form"[^>]*action="([^"]+)"[^>]*>([\s\S]*?)</form>"#).expect("static regex"));
static HIDDEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)<input[^>]*type="hidden"[^>]*>"#).expect("static regex"));
static NAME_ATTR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"name="([^"]+)""#).expect("static regex"));
static VALUE_ATTR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"value="([^"]*)""#).expect("static regex"));
static MISSING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)not found|does not exist|no longer available|404").expect("static regex"));

pub const DRIVE_DOWNLOAD_BASE: &str = "https://drive.usercontent.google.com/download";

/// An HTML answer where a file was expected. Drive serves a "can't scan for viruses" form for
/// large files (followed once), a quota page when a file was downloaded too often, and a CAPTCHA
/// page when it suspects automation — which Valence never tries to get past.
pub fn classify_drive_html(html: &str, base: &str) -> DriveHtmlKind {
    if CAPTCHA.is_match(html) {
        return DriveHtmlKind::Captcha;
    }
    if QUOTA.is_match(html) {
        return DriveHtmlKind::Quota;
    }
    if let Some(form) = FORM.captures(html)
        && let Ok(base) = url::Url::parse(base)
        && let Ok(mut u) = base.join(&decode_entities(&form[1]))
    {
        let mut pairs: Vec<(String, String)> = u.query_pairs().into_owned().collect();
        for inp in HIDDEN.find_iter(&form[2]) {
            if let Some(name) = NAME_ATTR.captures(inp.as_str()).map(|c| c[1].to_string()) {
                let value = VALUE_ATTR.captures(inp.as_str()).map(|c| decode_entities(&c[1])).unwrap_or_default();
                match pairs.iter_mut().find(|(k, _)| *k == name) {
                    Some(p) => p.1 = value,
                    None => pairs.push((name, value)),
                }
            }
        }
        if pairs.is_empty() {
            u.set_query(None);
        } else {
            u.query_pairs_mut().clear().extend_pairs(pairs);
        }
        return DriveHtmlKind::Confirm(u.to_string());
    }
    if MISSING.is_match(html) {
        return DriveHtmlKind::Missing;
    }
    DriveHtmlKind::Unknown
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriveFileKind {
    Audio,
    Image,
    Extra,
    Skip,
}

static AUDIO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.(flac|mp3|ogg|oga|opus|m4a|wav|aiff?)$").expect("static regex"));
static IMAGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.(png|jpe?g|gif|webp)$").expect("static regex"));
static JUNK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(desktop\.ini|thumbs\.db|\.ds_store)$|\.ini$").expect("static regex"));
static EXTRA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.(pdf|txt|md|nfo|cue|log)$").expect("static regex"));
pub static COVER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(^|/)(cover|folder|front)\.(png|jpe?g|webp)$").expect("static regex"));

pub fn drive_file_kind(name: &str) -> DriveFileKind {
    if JUNK.is_match(name) {
        DriveFileKind::Skip
    } else if AUDIO.is_match(name) {
        DriveFileKind::Audio
    } else if IMAGE.is_match(name) {
        DriveFileKind::Image
    } else if EXTRA.is_match(name) {
        DriveFileKind::Extra
    } else {
        DriveFileKind::Skip
    }
}

/// The format Valence downloads: FLAC when offered (masters go to the archive), else OGG, else MP3.
pub fn pick_format(f: &DriveFolders) -> Option<DriveFormat> {
    if f.flac.is_some() {
        Some(DriveFormat::Flac)
    } else if f.ogg.is_some() {
        Some(DriveFormat::Ogg)
    } else if f.mp3.is_some() {
        Some(DriveFormat::Mp3)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hqrip::testdata::fx;

    #[test]
    fn album_index() {
        let albums = parse_album_index(&fx("albums.html"));
        assert_eq!(
            albums[0],
            AlbumIndexEntry {
                title: "SiIvaGunner's Highest Quality Rips: Volume 🔥".into(),
                folders: DriveFolders {
                    mp3: Some("1mTbfE4HSxtL2SiyCH8sVP1fpwonzUd4e".into()),
                    flac: Some("19YDA6vbIdd7VqEZKMFZnWw4PlSZTIUZC".into()),
                    ogg: None
                },
            }
        );
        assert_eq!(albums.len(), 6);
        assert_eq!(albums.iter().filter(|a| a.folders.ogg.is_some() && a.folders.flac.is_some()).count(), 1);
        let ogg = albums.iter().find(|a| a.folders.flac.is_none() && a.folders.mp3.is_none()).unwrap();
        assert!(ogg.folders.ogg.is_some());
        assert_eq!(pick_format(&ogg.folders), Some(DriveFormat::Ogg));
        assert_eq!(pick_format(&albums[0].folders), Some(DriveFormat::Flac));
    }

    #[test]
    fn sgfr_list_and_pages() {
        let list = parse_sgfr_list(&fx("sgfr-albumpage.js"));
        assert!(list.len() >= 25);
        assert_eq!(list[0], SgfrListEntry { id: "s0003".into(), title: "Remix Relay 10 (Single)".into(), kind: HqrSgfrType::Single });
        assert_eq!(list.iter().find(|x| x.id == "0017-b").unwrap().title, "HIGH-QUALITY HARDCORE REMIX PACK [Side B]");
        assert_eq!(
            list.iter().find(|x| x.id == "c0003").unwrap(),
            &SgfrListEntry {
                id: "c0003".into(),
                title: "Eternal Katamari Original Soundtrack Vol. 1 ~ \"Katamari Quality Damacy\"".into(),
                kind: HqrSgfrType::Soundtrack
            }
        );
        assert_eq!(list.iter().find(|x| x.id == "0007").unwrap().title, "RIP²");

        assert_eq!(
            parse_sgfr_page(&fx("sgfr-0016.html")),
            SgfrPage {
                title: Some("SGFR Arrangement Series Vol. 16 - Mahjong Bangers".into()),
                folders: DriveFolders {
                    mp3: Some("1rCKLxKgvN9fyqlOXIdOj7WglRspE4dxB".into()),
                    flac: Some("1OAi7zx9SnzqO6RTdUBEZO9C5PG4bTRqg".into()),
                    ogg: None
                },
                bandcamp_url: Some(
                    "https://siivagunnerfusionrecords.bandcamp.com/album/sgfr-arrangement-series-vol-16-mahjong-bangers".into()
                ),
            }
        );
        assert_eq!(
            parse_sgfr_page(&fx("sgfr-s0003.html")).folders,
            DriveFolders {
                mp3: Some("1yxRv4_8lD04tRYf_rikQaEOjrSwMK2Dj".into()),
                flac: Some("1nGL7DnBHdopry69OzoA5Ejyn0btiYYYD".into()),
                ogg: None
            }
        );
    }

    #[test]
    fn drive_folder_listing() {
        let l = parse_drive_folder(&fx("drive-folder.html")).unwrap();
        assert_eq!(l.title.as_deref(), Some("SiIvaGunner's Highest Quality Rips: Volume 🔥"));
        assert_eq!(l.entries.len(), 6);
        assert_eq!(
            l.entries[0],
            DriveEntry {
                id: "1RRundp1Uk-3p1DLL9AWUgvkmHrsfmxc5".into(),
                name: "$quare Enix - SiIvaGunner's Highest Quality Rips- Volu - 14 Die Young in My Home Town.flac".into(),
                folder: false
            }
        );
        use DriveFileKind::*;
        assert_eq!(l.entries.iter().map(|e| drive_file_kind(&e.name)).collect::<Vec<_>>(), vec![Audio, Audio, Audio, Audio, Image, Skip]);
        assert_eq!(parse_drive_folder("<html>Sign in</html>"), None);
    }

    #[test]
    fn drive_error_pages() {
        let b = DRIVE_DOWNLOAD_BASE;
        assert_eq!(
            classify_drive_html(
                "<p>Sorry, you can&#39;t view or download this file at this time. Too many users have viewed or downloaded this file recently.</p>",
                b
            ),
            DriveHtmlKind::Quota
        );
        assert_eq!(
            classify_drive_html("<p>Our systems have detected unusual traffic from your computer network. CAPTCHA</p>", b),
            DriveHtmlKind::Captcha
        );
        let form = classify_drive_html(
            r#"<form id="download-form" action="https://drive.usercontent.google.com/download" method="get"><input type="hidden" name="id" value="F1"><input type="hidden" name="confirm" value="t"><input type="hidden" name="uuid" value="u-1"></form>"#,
            b,
        );
        assert_eq!(form, DriveHtmlKind::Confirm("https://drive.usercontent.google.com/download?id=F1&confirm=t&uuid=u-1".into()));
        assert_eq!(classify_drive_html("<html>hello</html>", b), DriveHtmlKind::Unknown);
    }
}
