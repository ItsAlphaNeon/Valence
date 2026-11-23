//! User themes: JSON files in `~/Music/.valence/themes/` (synced, so every device gets them).
//! Each file is validated here; the UI only ever sees well-formed token maps. Port of
//! `src/main/library/themes.ts`.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::error::{IoContext, Result};
use crate::model::{ThemeError, ThemeFile, ThemeScheme, ThemeTier, UserThemes};
use crate::sync::device_log::valence_dir;

const MAX_FILE: u64 = 256 * 1024;
const MAX_CSS: usize = 64 * 1024;

pub fn themes_dir(library_root: &Path) -> PathBuf {
    valence_dir(library_root).join("themes")
}

/// `/^(--)?[a-zA-Z][\w-]{0,63}$/`
fn valid_token_key(k: &str) -> bool {
    let rest = k.strip_prefix("--").unwrap_or(k);
    let mut chars = rest.chars();
    let Some(first) = chars.next() else { return false };
    if !first.is_ascii_alphabetic() {
        return false;
    }
    let tail: Vec<char> = chars.collect();
    tail.len() <= 63 && tail.iter().all(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
}

fn token_map(v: Option<&Value>, field: &str) -> std::result::Result<Option<Vec<(String, String)>>, String> {
    let Some(v) = v.filter(|v| !v.is_null()) else { return Ok(None) };
    let Value::Object(o) = v else { return Err(format!("\"{field}\" must be an object of CSS values")) };
    let mut out = Vec::new();
    for (k, raw) in o {
        if !valid_token_key(k) {
            return Err(format!("\"{field}.{k}\" isn't a valid token name"));
        }
        let val = match raw {
            Value::Number(n) => n.as_f64().map(crate::js::number_to_string).unwrap_or_default(),
            Value::String(s) => s.clone(),
            _ => return Err(format!("\"{field}.{k}\" must be a string")),
        };
        if crate::js::trim(&val).is_empty() {
            return Err(format!("\"{field}.{k}\" must be a string"));
        }
        // Values end up inside a generated stylesheet; keep each one to a single declaration.
        if val.contains([';', '{', '}', '<']) || crate::js::utf16_len(&val) > 500 {
            return Err(format!("\"{field}.{k}\" contains ; {{ }} or <"));
        }
        let key = if k.starts_with("--") { k.clone() } else { format!("--{k}") };
        out.push((key, crate::js::trim(&val).to_string()));
    }
    Ok(Some(out))
}

fn truncate_units(s: &str, max: usize) -> String {
    let mut out = String::new();
    let mut n = 0;
    for c in s.chars() {
        if n + c.len_utf16() > max {
            break;
        }
        n += c.len_utf16();
        out.push(c);
    }
    out
}

/// Validates one theme file's JSON. Errors with a readable message on the first problem.
pub fn parse_theme(json: &Value, file: &str) -> std::result::Result<ThemeFile, String> {
    let Value::Object(o) = json else { return Err("must be a JSON object".into()) };
    let slug = if file.to_lowercase().ends_with(".json") { &file[..file.len() - 5] } else { file };
    let name = match o.get("name") {
        Some(Value::String(n)) if !crate::js::trim(n).is_empty() => truncate_units(crate::js::trim(n), 60),
        _ => slug.to_string(),
    };
    let mut t = ThemeFile { id: format!("user:{slug}"), name, file: file.to_string(), ..Default::default() };
    if let Some(Value::String(d)) = o.get("description") {
        t.description = Some(truncate_units(d, 200));
    }
    match o.get("scheme") {
        None | Some(Value::Null) => {}
        Some(Value::String(s)) if s == "light" => t.scheme = Some(ThemeScheme::Light),
        Some(Value::String(s)) if s == "dark" => t.scheme = Some(ThemeScheme::Dark),
        Some(Value::String(s)) if s == "auto" => {}
        _ => return Err("\"scheme\" must be \"light\", \"dark\" or \"auto\"".into()),
    }
    match o.get("maxTier") {
        None | Some(Value::Null) => {}
        Some(v) => match serde_json::from_value::<ThemeTier>(v.clone()) {
            Ok(tier) => t.max_tier = Some(tier),
            Err(_) => return Err("\"maxTier\" must be one of full, glass, flat, minimal".into()),
        },
    }
    match o.get("artTint") {
        None | Some(Value::Null) => {}
        Some(Value::Bool(b)) => t.art_tint = Some(*b),
        _ => return Err("\"artTint\" must be true or false".into()),
    }
    match o.get("accent") {
        None | Some(Value::Null) => {}
        Some(Value::String(a)) if a.len() == 7 && a.starts_with('#') && a[1..].chars().all(|c| c.is_ascii_hexdigit()) => {
            t.accent = Some(a.to_lowercase())
        }
        _ => return Err("\"accent\" must be a #rrggbb color".into()),
    }
    t.tokens = token_map(o.get("tokens"), "tokens")?;
    t.light = token_map(o.get("light"), "light")?;
    t.dark = token_map(o.get("dark"), "dark")?;
    match o.get("css") {
        None | Some(Value::Null) => {}
        Some(v) => {
            let css = match v {
                Value::String(s) => s.clone(),
                Value::Array(lines) => lines
                    .iter()
                    .map(|l| match l {
                        Value::String(s) => s.clone(),
                        Value::Null => String::new(),
                        other => other.to_string(),
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
                _ => return Err("\"css\" must be a string (or an array of lines)".into()),
            };
            if crate::js::utf16_len(&css) > MAX_CSS {
                return Err("\"css\" is over 64 KB".into());
            }
            let lower = css.to_lowercase();
            if lower.contains("<style") || lower.contains("</style") {
                return Err("\"css\" must not contain <style>".into());
            }
            t.css = Some(css);
        }
    }
    Ok(t)
}

pub fn load_user_themes(library_root: &Path) -> UserThemes {
    let dir = themes_dir(library_root);
    let mut res = UserThemes { dir: dir.clone(), themes: Vec::new(), errors: Vec::new() };
    // Created up front so "Show in Explorer" always has somewhere to go.
    if std::fs::create_dir_all(&dir).is_err() {
        return res;
    }
    let Ok(rd) = std::fs::read_dir(&dir) else { return res };
    let mut names: Vec<String> = rd
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.to_lowercase().ends_with(".json") && !n.starts_with('.') && !n.contains(".sync-conflict-"))
        .collect();
    names.sort_by(|a, b| crate::library::locale_compare(a, b));
    for file in names {
        let p = dir.join(&file);
        let parsed = (|| -> std::result::Result<ThemeFile, String> {
            let meta = std::fs::metadata(&p).map_err(|e| e.to_string())?;
            if meta.len() > MAX_FILE {
                return Err("file is over 256 KB".into());
            }
            let bytes = std::fs::read(&p).map_err(|e| e.to_string())?;
            let text = String::from_utf8_lossy(&bytes);
            let text = text.strip_prefix('\u{FEFF}').unwrap_or(&text);
            let json: Value = serde_json::from_str(text).map_err(|e| format!("not valid JSON ({e})"))?;
            parse_theme(&json, &file)
        })();
        match parsed {
            Ok(t) => res.themes.push(t),
            Err(error) => res.errors.push(ThemeError { file, error }),
        }
    }
    res
}

/// The example theme Settings → Appearance → Your themes → Create example writes.
pub fn example_theme() -> Value {
    serde_json::json!({
        "name": "Rosewood",
        "description": "Example theme: warm panels and a fixed copper accent. Edit or copy this file; changes apply live.",
        "scheme": "auto",
        "artTint": false,
        "accent": "#ff7a45",
        "tokens": { "r-lg": "14px" },
        "light": { "base": "#efe6dc", "panel": "#fbf6f0", "elev": "#f1e8de" },
        "dark": { "base": "#0c0807", "panel": "#181110", "elev": "#2a201d", "fg": "#f7efe9" },
        "css": ["/* Any CSS works here, e.g.: */", ".sidebar { letter-spacing: 0.01em; }"]
    })
}

/// Creates the themes folder and an example file (never overwrites). Returns the example's path.
pub fn write_example_theme(library_root: &Path) -> Result<PathBuf> {
    let dir = themes_dir(library_root);
    std::fs::create_dir_all(&dir).at(&dir)?;
    let p = dir.join("example.json");
    if !p.exists() {
        std::fs::write(&p, crate::sync::json_pretty2(&example_theme()) + "\n").at(&p)?;
    }
    Ok(p)
}
