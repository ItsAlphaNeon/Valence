//! Path templates (port of `src/shared/path-template.ts`). Syntax: `{token}` inserts a value;
//! `[ ... ]` is an optional group that is dropped entirely when any token inside it is empty; "/"
//! separates folders. The last segment is the file stem (the caller appends the extension).

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;

use super::artist_credit::{VARIOUS_ARTISTS, is_various_artists_opt, primary_artist};
use super::sanitize::{MAX_REL_PATH, safe_top_level, sanitize, sanitize_component};
use crate::js;
use crate::model::TrackTags;

pub const DEFAULT_TEMPLATE: &str = "{albumartist_primary}/{album}[ ({year})]/{title}";

/// SiIvaGunner rips: one top folder, kept apart from the rest of the library (and on synced devices).
pub const RIP_TEMPLATE: &str = "High Quality Rips/{album}/{title}";

pub type TemplateVars = HashMap<&'static str, Option<String>>;

pub fn year_of(date: Option<&str>) -> Option<String> {
    let d = date?;
    let head: String = d.chars().take(4).collect();
    (head.len() == 4 && head.chars().all(|c| c.is_ascii_digit())).then_some(head)
}

fn non_empty(s: &Option<String>) -> Option<&str> {
    s.as_deref().filter(|v| !v.is_empty())
}

/// Builds the template variables for a track's tags.
pub fn template_vars(tags: &TrackTags) -> TemplateVars {
    let compilation = tags.compilation.unwrap_or(false) || is_various_artists_opt(tags.albumartist.as_deref());
    let track_artist = non_empty(&tags.artist).or(non_empty(&tags.albumartist)).unwrap_or("Unknown Artist").to_string();
    let album_artist = if compilation {
        VARIOUS_ARTISTS.to_string()
    } else {
        non_empty(&tags.albumartist).map(str::to_string).unwrap_or_else(|| track_artist.clone())
    };
    let primary = if compilation { VARIOUS_ARTISTS.to_string() } else { primary_artist(&album_artist, tags.albumartists.as_deref()) };
    let has_album = tags.album.as_deref().is_some_and(|a| !js::trim(a).is_empty());
    let mut v: TemplateVars = HashMap::new();
    v.insert("albumartist", Some(album_artist));
    v.insert("albumartist_primary", Some(if primary.is_empty() { "Unknown Artist".to_string() } else { primary }));
    v.insert("artist", Some(track_artist));
    // Album-less tracks are filed like a single named after the track.
    v.insert(
        "album",
        Some(if has_album {
            tags.album.clone().unwrap_or_default()
        } else {
            non_empty(&tags.title).unwrap_or("Unknown Album").to_string()
        }),
    );
    v.insert("year", year_of(tags.date.as_deref()).or_else(|| year_of(tags.originaldate.as_deref())));
    v.insert("title", Some(non_empty(&tags.title).unwrap_or("Untitled").to_string()));
    v.insert("disc", tags.discnumber.filter(|n| *n != 0).map(|n| n.to_string()));
    v.insert("track", tags.tracknumber.filter(|n| *n != 0).map(|n| format!("{n:02}")));
    v.insert("genre", tags.genre.clone());
    v
}

static GROUPS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[([^\]]*)\]|([^\[]+)").expect("static regex"));
static TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{([A-Za-z0-9_]+)\}").expect("static regex"));

/// Tokens a library template may use, with what each inserts (shown in Settings).
pub const TEMPLATE_TOKENS: &[(&str, &str)] = &[
    ("albumartist_primary", "First album artist (Various Artists for compilations)"),
    ("albumartist", "Full album-artist credit"),
    ("artist", "Track artist"),
    ("album", "Album title"),
    ("year", "Release year"),
    ("title", "Track title"),
    ("track", "Track number, two digits"),
    ("disc", "Disc number"),
    ("genre", "Genre"),
];

/// Why a user-entered template can't be used, or None when it's fine (port of the Settings
/// editor's `templateError`).
pub fn template_error(t: &str) -> Option<String> {
    if t.trim().is_empty() {
        return Some("The template can\u{2019}t be empty.".into());
    }
    let mut depth = 0i32;
    for ch in t.chars() {
        match ch {
            '[' => depth += 1,
            ']' => depth -= 1,
            _ => {}
        }
        if !(0..=1).contains(&depth) {
            return Some("Optional groups use one level of [ \u{2026} ] brackets.".into());
        }
    }
    if depth != 0 {
        return Some("An optional group is missing its closing ].".into());
    }
    static ANY_TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{(\w*)\}").expect("static regex"));
    if let Some(c) = ANY_TOKEN.captures_iter(t).find(|c| !TEMPLATE_TOKENS.iter().any(|(k, _)| *k == &c[1])) {
        return Some(format!("Unknown token: {{{}}}", &c[1]));
    }
    let literal = ANY_TOKEN.replace_all(t, "");
    if literal.chars().any(|c| matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*' | '\\')) {
        return Some("The template contains characters that aren\u{2019}t allowed in file names.".into());
    }
    if t.starts_with('/') || t.ends_with('/') || t.contains("//") {
        return Some("Folders can\u{2019}t be empty \u{2014} check the slashes.".into());
    }
    None
}

/// Renders a template to raw (unsanitized) path segments.
pub fn render_segments(template: &str, vars: &HashMap<String, Option<String>>) -> Vec<String> {
    let fill = |s: &str| -> (String, bool) {
        let mut missing = false;
        let text = TOKEN.replace_all(s, |c: &regex::Captures| {
            let v = vars.get(&c[1]).cloned().flatten();
            if v.as_deref().is_none_or(str::is_empty) {
                missing = true;
            }
            v.unwrap_or_default()
        });
        (text.into_owned(), missing)
    };
    // Single pass so values that happen to contain "{x}" are never re-substituted.
    let mut out = String::new();
    for m in GROUPS.captures_iter(template) {
        if let Some(group) = m.get(1) {
            let (text, missing) = fill(group.as_str());
            if !missing {
                out.push_str(&text);
            }
        } else if let Some(plain) = m.get(2) {
            out.push_str(&fill(plain.as_str()).0);
        }
    }
    out.split('/').map(str::to_string).collect()
}

/// Renders a template into a sanitized relative path stem (without extension), "/"-separated.
pub fn render_rel_stem(template: &str, tags: &TrackTags) -> String {
    let vars = template_vars(tags);
    // Values may contain "/" (e.g. "AC/DC"); escape them before splitting on template slashes.
    let safe: HashMap<String, Option<String>> =
        vars.into_iter().map(|(k, v)| (k.to_string(), v.map(|s| s.replace('/', "\u{1}")))).collect();
    let segments: Vec<String> = render_segments(template, &safe).into_iter().map(|s| s.replace('\u{1}', "/")).collect();
    let mut parts: Vec<String> = segments.iter().map(|s| sanitize(s)).filter(|s| !s.is_empty()).collect();
    if parts.is_empty() {
        parts = vec!["_".to_string()];
    }
    if parts.len() > 1 {
        parts[0] = safe_top_level(&parts[0]);
    }
    fit_length(parts, MAX_REL_PATH - 6).join("/")
}

/// Shrinks the longest components until the relative path fits the budget (MAX_REL_PATH minus
/// room for the extension).
pub fn fit_length(parts: Vec<String>, budget: usize) -> Vec<String> {
    let mut out = parts;
    let total = |out: &[String]| out.iter().map(|p| js::utf16_len(p)).sum::<usize>() + out.len().saturating_sub(1);
    while total(&out) > budget {
        let mut longest = 0;
        for i in 1..out.len() {
            if js::utf16_len(&out[i]) > js::utf16_len(&out[longest]) {
                longest = i;
            }
        }
        let len = js::utf16_len(&out[longest]);
        if len <= 12 {
            break;
        }
        let over = total(&out) - budget;
        let cut = over.clamp(1, 8);
        out[longest] = sanitize_component(&out[longest], len - cut);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(f: impl FnOnce(&mut TrackTags)) -> TrackTags {
        let mut t = TrackTags::default();
        f(&mut t);
        t
    }

    #[test]
    fn template_errors() {
        assert_eq!(template_error(DEFAULT_TEMPLATE), None);
        assert_eq!(template_error(RIP_TEMPLATE), None);
        assert!(template_error("  ").is_some());
        assert!(template_error("{album}/[[{year}]]").unwrap().contains("one level"));
        assert!(template_error("{album}/[{year}").unwrap().contains("closing"));
        assert_eq!(template_error("{album}/{nope}").as_deref(), Some("Unknown token: {nope}"));
        assert!(template_error("{album}:{title}").unwrap().contains("allowed"));
        assert!(template_error("/{album}/{title}").unwrap().contains("slashes"));
        assert!(template_error("{album}//{title}").unwrap().contains("slashes"));
    }

    #[test]
    fn renders_default_template() {
        let t = tags(|t| {
            t.title = Some("One More Time".into());
            t.artist = Some("Daft Punk".into());
            t.album = Some("Discovery".into());
            t.date = Some("2001-03-12".into());
        });
        assert_eq!(render_rel_stem(DEFAULT_TEMPLATE, &t), "Daft Punk/Discovery (2001)/One More Time");
        let t = tags(|t| {
            t.title = Some("Back in Black".into());
            t.artist = Some("AC/DC".into());
            t.album = Some("Back in Black".into());
        });
        assert_eq!(render_rel_stem(DEFAULT_TEMPLATE, &t), "AC-DC/Back in Black/Back in Black");
        let t = tags(|t| {
            t.title = Some("Song".into());
            t.artist = Some("Someone".into());
            t.albumartist = Some("Various Artists".into());
            t.album = Some("Hits".into());
        });
        assert_eq!(render_rel_stem(DEFAULT_TEMPLATE, &t), "Various Artists/Hits/Song");
        let t = tags(|t| {
            t.title = Some("Solo".into());
            t.artist = Some("Music".into());
        });
        assert_eq!(render_rel_stem(DEFAULT_TEMPLATE, &t), "Music (Artist)/Solo/Solo");
    }

    #[test]
    fn long_paths_fit() {
        let long = "x".repeat(150);
        let t = tags(|t| {
            t.title = Some(long.clone());
            t.artist = Some(long.clone());
            t.album = Some(long.clone());
        });
        let stem = render_rel_stem(DEFAULT_TEMPLATE, &t);
        assert!(js::utf16_len(&stem) <= MAX_REL_PATH - 6, "{}", stem.len());
    }
}
