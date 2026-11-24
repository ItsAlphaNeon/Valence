//! SiIvaGunner channel seasons → one album per season for YouTube rips. A video belongs to the
//! latest season that started on or before its upload date (gaps and post-finale uploads stay with
//! the season before). The table lives in the synced library folder so every computer files rips
//! the same way.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, OnceLock};

use regex::Regex;

use super::ipc::SeasonDef;

fn s(key: &str, name: &str, start: &str) -> SeasonDef {
    SeasonDef { key: key.into(), name: name.into(), start: start.into() }
}

/// Start dates from the SiIvaGunner wiki, checked against each season's first upload.
pub fn default_seasons() -> Vec<SeasonDef> {
    vec![
        s("s1", "Season 1", "2016-01-09"),
        s("s2", "Season 2", "2016-10-19"),
        s("s3", "Season 3", "2018-01-01"),
        s("s4", "Season 4", "2019-03-26"),
        s("s4e2", "Season 4 Episode 2", "2020-02-01"),
        s("s5", "Season 5", "2021-01-04"),
        s("s6", "Season 6", "2022-01-31"),
        s("s7", "Season 7: The Year of Grand Dad", "2023-02-01"),
        s("s8", "Season 8", "2024-01-18"),
        s("s9", "Season 9", "2025-01-24"),
        s("sx", "Season X", "2026-01-07"),
    ]
}

static COLON: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*:\s*").expect("static regex"));

/// Album title of a season: "SiIvaGunner: Season 7 – The Year of Grand Dad".
pub fn season_album(name: &str) -> String {
    format!("SiIvaGunner: {}", COLON.replacen(name, 1, " – "))
}

/// The season of an upload time (ISO); uploads before Season 1 go to the first season.
pub fn season_for(uploaded: &str, seasons: &[SeasonDef]) -> SeasonDef {
    let day: String = uploaded.chars().take(10).collect();
    let mut sorted = seasons.to_vec();
    sorted.sort_by(|a, b| a.start.cmp(&b.start));
    let mut hit = sorted.first().cloned().unwrap_or_else(|| default_seasons().remove(0));
    for x in sorted {
        if x.start <= day {
            hit = x;
        }
    }
    hit
}

static DATE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{4}-\d{2}-\d{2}$").expect("static regex"));
static NON_KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^a-z0-9]+").expect("static regex"));

/// Checks and normalizes an edited season table (unique keys and names, valid dates, sorted).
pub fn validate_seasons(input: &[SeasonDef]) -> Result<Vec<SeasonDef>, String> {
    if input.is_empty() {
        return Err("The season list is empty".into());
    }
    let mut out = Vec::new();
    let mut keys = HashSet::new();
    let mut names = HashSet::new();
    for raw in input {
        let name = raw.name.trim().to_string();
        let start = raw.start.trim().to_string();
        let key = Some(raw.key.trim().to_string())
            .filter(|k| !k.is_empty())
            .unwrap_or_else(|| format!("s-{}", NON_KEY.replace_all(&name.to_lowercase(), "-")));
        if name.is_empty() {
            return Err("Every season needs a name".into());
        }
        if !DATE.is_match(&start) || chrono::NaiveDate::parse_from_str(&start, "%Y-%m-%d").is_err() {
            return Err(format!("“{name}” needs a start date like 2026-01-07"));
        }
        if !keys.insert(key.clone()) {
            return Err(format!("Two seasons share the key “{key}”"));
        }
        if !names.insert(name.to_lowercase()) {
            return Err(format!("Two seasons are both called “{name}”"));
        }
        out.push(SeasonDef { key, name, start });
    }
    out.sort_by(|a, b| a.start.cmp(&b.start));
    Ok(out)
}

static NON_FILE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)[^a-z0-9_-]").expect("static regex"));

/// The season table and covers in `<library>/.valence/rips`.
pub struct SeasonStore {
    library_root: PathBuf,
}

impl SeasonStore {
    pub fn new(library_root: &Path) -> Self {
        SeasonStore { library_root: library_root.to_path_buf() }
    }

    pub fn dir(&self) -> PathBuf {
        self.library_root.join(".valence").join("rips")
    }

    fn file(&self) -> PathBuf {
        self.dir().join("seasons.json")
    }

    pub fn cover_file(&self, key: &str) -> PathBuf {
        self.dir().join("covers").join(format!("{}.jpg", NON_FILE.replace_all(key, "_")))
    }

    pub fn list(&self) -> Vec<SeasonDef> {
        std::fs::read_to_string(self.file())
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .and_then(|v| serde_json::from_value::<Vec<SeasonDef>>(v.get("seasons")?.clone()).ok())
            .and_then(|s| validate_seasons(&s).ok())
            .unwrap_or_else(default_seasons)
    }

    pub fn save(&self, seasons: &[SeasonDef]) -> Result<Vec<SeasonDef>, String> {
        let clean = validate_seasons(seasons)?;
        let dir = self.dir();
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let file = self.file();
        let tmp = file.with_extension("json.valence-tmp");
        let text = valence_core::js::json_stringify_pretty(&serde_json::json!({ "seasons": clean }), b" ");
        std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, &file)).map_err(|e| e.to_string())?;
        Ok(clean)
    }

    pub fn has_cover(&self, key: &str) -> bool {
        self.cover_file(key).exists()
    }
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

static SEASON_NO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)season\s+(x|\d+)(?:\s+episode\s+(\d+))?").expect("static regex"));

/// Placeholder season cover (SVG): big season number, name, channel.
pub fn placeholder_svg(s: &SeasonDef, index: usize) -> String {
    let hue = (index * 37 + 250) % 360;
    let m = SEASON_NO.captures(&s.name);
    let big = match &m {
        Some(m) => format!("{}{}", m[1].to_uppercase(), m.get(2).map(|e| format!("·{}", e.as_str())).unwrap_or_default()),
        None => s.name.chars().take(3).collect::<String>().to_uppercase(),
    };
    let sub = match (s.name.find(':'), m.as_ref().and_then(|m| m.get(2))) {
        (Some(i), _) => s.name[i + 1..].trim().to_string(),
        (None, Some(e)) => format!("Episode {}", e.as_str()),
        _ => String::new(),
    };
    let font = "Segoe UI, Helvetica, Arial, sans-serif";
    let sub_text = if sub.is_empty() {
        String::new()
    } else {
        format!(
            r#"<text x="300" y="460" text-anchor="middle" font-family="{font}" font-size="30" font-weight="600" fill="rgba(255,255,255,0.9)">{}</text>"#,
            esc(&sub.chars().take(32).collect::<String>())
        )
    };
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="600" height="600" viewBox="0 0 600 600">
  <defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1">
    <stop offset="0" stop-color="hsl({hue},62%,46%)"/><stop offset="1" stop-color="hsl({},70%,22%)"/>
  </linearGradient></defs>
  <rect width="600" height="600" fill="url(#g)"/>
  <rect x="28" y="28" width="544" height="544" rx="20" fill="none" stroke="rgba(255,255,255,0.35)" stroke-width="3"/>
  <text x="300" y="150" text-anchor="middle" font-family="{font}" font-size="40" font-weight="700" letter-spacing="10" fill="rgba(255,255,255,0.85)">SEASON</text>
  <text x="300" y="380" text-anchor="middle" font-family="{font}" font-size="{}" font-weight="800" fill="#fff">{}</text>
  {sub_text}
  <text x="300" y="540" text-anchor="middle" font-family="{font}" font-size="26" font-weight="600" letter-spacing="4" fill="rgba(255,255,255,0.7)">SiIvaGunner</text>
</svg>"##,
        (hue + 40) % 360,
        if big.chars().count() > 3 { 150 } else { 230 },
        esc(&big)
    )
}

fn fontdb() -> Arc<resvg::usvg::fontdb::Database> {
    static DB: OnceLock<Arc<resvg::usvg::fontdb::Database>> = OnceLock::new();
    DB.get_or_init(|| {
        let mut db = resvg::usvg::fontdb::Database::new();
        db.load_system_fonts();
        Arc::new(db)
    })
    .clone()
}

/// Renders an SVG to a JPEG (quality 90).
pub fn svg_to_jpeg(svg: &str) -> Result<Vec<u8>, String> {
    let opts = resvg::usvg::Options { fontdb: fontdb(), ..Default::default() };
    let tree = resvg::usvg::Tree::from_str(svg, &opts).map_err(|e| e.to_string())?;
    let size = tree.size().to_int_size();
    let mut pixmap = resvg::tiny_skia::Pixmap::new(size.width(), size.height()).ok_or("empty image")?;
    resvg::render(&tree, resvg::tiny_skia::Transform::default(), &mut pixmap.as_mut());
    let rgb: Vec<u8> = pixmap
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue()]
        })
        .collect();
    let img = image::RgbImage::from_raw(size.width(), size.height(), rgb).ok_or("bad image")?;
    encode_jpeg(&image::DynamicImage::ImageRgb8(img), 90)
}

pub fn encode_jpeg(img: &image::DynamicImage, quality: u8) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality);
    img.to_rgb8().write_with_encoder(enc).map_err(|e| e.to_string())?;
    Ok(out)
}

/// A user's cover image, square-cropped to 1200 px (never enlarged) and re-encoded as JPEG.
pub fn normalize_cover(data: &[u8]) -> Result<Vec<u8>, String> {
    let img = image::load_from_memory(data).map_err(|e| format!("Not a readable image: {e}"))?;
    let img = if img.width() >= 1200 && img.height() >= 1200 {
        img.resize_to_fill(1200, 1200, image::imageops::FilterType::Lanczos3)
    } else {
        img
    };
    encode_jpeg(&img, 92)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_uploads_under_the_latest_started_season() {
        let d = default_seasons();
        let key = |day: &str| season_for(&format!("{day}T12:00:00.000Z"), &d).key;
        assert_eq!(key("2016-01-09"), "s1");
        assert_eq!(key("2016-10-18"), "s1");
        assert_eq!(key("2016-10-19"), "s2");
        assert_eq!(key("2019-03-25"), "s3");
        assert_eq!(key("2019-03-26"), "s4");
        assert_eq!(key("2020-01-20"), "s4");
        assert_eq!(key("2020-02-01"), "s4e2");
        assert_eq!(key("2023-06-01"), "s7");
        assert_eq!(key("2026-11-03"), "sx");
        assert_eq!(key("2015-12-31"), "s1");
    }

    #[test]
    fn names_and_validation() {
        assert_eq!(season_album("Season 7: The Year of Grand Dad"), "SiIvaGunner: Season 7 – The Year of Grand Dad");
        assert_eq!(season_album("Season X"), "SiIvaGunner: Season X");
        let v = validate_seasons(&[s("b", "Two", "2020-01-01"), s("a", "One", "2019-01-01")]).unwrap();
        assert_eq!(v.iter().map(|x| x.key.as_str()).collect::<Vec<_>>(), vec!["a", "b"]);
        assert!(validate_seasons(&[]).unwrap_err().contains("empty"));
        assert!(validate_seasons(&[s("a", "One", "soon")]).unwrap_err().contains("start date"));
        assert!(validate_seasons(&[s("a", "One", "2019-01-01"), s("a", "Two", "2020-01-01")]).unwrap_err().contains("key"));
    }

    #[test]
    fn store_in_the_library_with_default_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let store = SeasonStore::new(dir.path());
        assert_eq!(store.list(), default_seasons());
        let mut more = default_seasons();
        more.push(s("s11", "Season 11", "2027-01-08"));
        store.save(&more).unwrap();
        assert_eq!(store.list().last().unwrap(), &s("s11", "Season 11", "2027-01-08"));
        assert!(dir.path().join(".valence").join("rips").join("seasons.json").exists());
    }

    #[test]
    fn renders_placeholder_covers() {
        for (i, x) in default_seasons().iter().enumerate() {
            let jpeg = svg_to_jpeg(&placeholder_svg(x, i)).unwrap();
            let img = image::load_from_memory(&jpeg).unwrap();
            assert_eq!((img.width(), img.height()), (600, 600), "{}", x.key);
        }
    }
}
