//! Filename sanitizing that keeps library paths valid and readable on Windows, macOS, Linux and
//! Android (FAT/exFAT SD cards included), and friendly to Syncthing. Port of
//! `src/shared/sanitize.ts`; every function must agree with it byte for byte (these strings are
//! folder names and join keys on every device).

use std::sync::LazyLock;

use regex::Regex;
use unicode_normalization::UnicodeNormalization;
use unicode_segmentation::UnicodeSegmentation;

use crate::js;

pub const MAX_COMPONENT: usize = 80;
pub const MAX_REL_PATH: usize = 180;

/// Zero-width, bidi embedding/isolate controls, BOM, soft hyphen, Mongolian vowel separator.
fn is_zero_width(c: char) -> bool {
    matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}' | '\u{00AD}' | '\u{180E}')
}

fn is_control(c: char) -> bool {
    matches!(c, '\u{0000}'..='\u{001F}' | '\u{007F}'..='\u{009F}')
}

/// Normalizes display text: NFC, strips zero-width/control characters, collapses whitespace.
pub fn clean_text(input: &str) -> String {
    if input.is_empty() {
        return String::new();
    }
    let mut s = String::with_capacity(input.len());
    for c in input.nfc() {
        if is_zero_width(c) {
            continue;
        }
        s.push(if is_control(c) { ' ' } else { c });
    }
    js::trim(&js::collapse_spaces(&s)).to_string()
}

/// `clean_text` for optional input (`cleanText(undefined)` is "").
pub fn clean_opt(input: Option<&str>) -> String {
    input.map(clean_text).unwrap_or_default()
}

/// Truncates to at most `max` UTF-16 code units without splitting a grapheme cluster.
pub fn truncate_graphemes(s: &str, max: usize) -> String {
    if js::utf16_len(s) <= max {
        return s.to_string();
    }
    let mut out = String::new();
    let mut len = 0;
    for g in s.graphemes(true) {
        let gl = js::utf16_len(g);
        if len + gl > max {
            break;
        }
        out.push_str(g);
        len += gl;
    }
    out
}

static COLON_SPACED: LazyLock<Regex> = LazyLock::new(|| {
    // `\s*:\s+` with JS's \s set.
    let ws = r"[\t\n\x0B\x0C\r \u{00A0}\u{1680}\u{2000}-\u{200A}\u{2028}\u{2029}\u{202F}\u{205F}\u{3000}\u{FEFF}]";
    Regex::new(&format!("{ws}*:{ws}+")).expect("static regex")
});

fn trim_trailing_dots_spaces(s: &str) -> &str {
    s.trim_end_matches(['.', ' '])
}

/// `/^(con|prn|aux|nul|com[0-9¹²³]|lpt[0-9¹²³])(\..*)?$/i` (ASCII-only case folding, like a
/// non-unicode JS regex).
fn is_windows_reserved(s: &str) -> bool {
    let base = s.split('.').next().unwrap_or("");
    let lower = base.to_ascii_lowercase();
    match lower.as_str() {
        "con" | "prn" | "aux" | "nul" => true,
        _ => {
            let mut chars = lower.chars();
            let prefix: String = chars.by_ref().take(3).collect();
            let rest: Vec<char> = chars.collect();
            (prefix == "com" || prefix == "lpt") && rest.len() == 1 && matches!(rest[0], '0'..='9' | '¹' | '²' | '³')
        }
    }
}

/// Makes a single path component (folder or file stem) safe on every target filesystem.
pub fn sanitize_component(input: &str, max_len: usize) -> String {
    let s = clean_text(input);
    let s = COLON_SPACED.replace_all(&s, " - "); // "Fast & Furious: The Fast Saga" -> "... - The Fast Saga"
    let mut mapped = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            ':' | '/' | '\\' => mapped.push('-'), // "Re:Zero" -> "Re-Zero"
            '?' | '*' => {}
            '"' => mapped.push('\''),
            '<' | '>' | '|' => mapped.push('_'),
            _ => mapped.push(c),
        }
    }
    let s = js::collapse_spaces(&mapped);
    let s = js::trim(&s);
    // Leading dots hide files on Unix; trailing dots/spaces are stripped by Windows.
    let s = trim_trailing_dots_spaces(s.trim_start_matches('.'));
    let mut s = s.to_string();
    if is_windows_reserved(&s) {
        s = format!("_{s}");
    }
    let s = truncate_graphemes(&s, max_len);
    let s = trim_trailing_dots_spaces(&s);
    if s.is_empty() { "_".to_string() } else { s.to_string() }
}

/// `sanitize_component` with the default 80-unit limit.
pub fn sanitize(input: &str) -> String {
    sanitize_component(input, MAX_COMPONENT)
}

/// Case-folded key used to detect folders that collide on case-insensitive filesystems.
pub fn fold_key(s: &str) -> String {
    s.nfc().collect::<String>().to_lowercase()
}

static NON_LETTER_NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^\p{L}\p{N}]+").expect("static regex"));

fn is_ascii_word(c: Option<char>) -> bool {
    matches!(c, Some('a'..='z' | 'A'..='Z' | '0'..='9' | '_'))
}

/// `s.replace(/\b(the|a|an)\b/g, ' ')` with JS's ASCII-only word boundary.
fn strip_articles(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let boundary = |at: usize| -> bool {
        let before = at > 0 && is_ascii_word(Some(chars[at - 1]));
        let after = at < chars.len() && is_ascii_word(Some(chars[at]));
        before != after
    };
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < chars.len() {
        let mut matched = 0;
        if boundary(i) {
            for w in ["the", "a", "an"] {
                let wl = w.len();
                if i + wl <= chars.len() && chars[i..i + wl].iter().copied().eq(w.chars()) && boundary(i + wl) {
                    matched = wl;
                    break;
                }
            }
        }
        if matched > 0 {
            out.push(' ');
            i += matched;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

/// Normalizes text for fuzzy matching (artist/title/album comparisons).
pub fn match_key(s: &str) -> String {
    let cleaned = clean_text(s);
    let no_marks: String = cleaned.nfkd().filter(|c| !matches!(c, '\u{0300}'..='\u{036F}')).collect();
    let lowered = no_marks.to_lowercase().replace('&', " and ");
    let no_articles = strip_articles(&lowered);
    let spaced = NON_LETTER_NUMBER.replace_all(&no_articles, " ");
    js::trim(&js::collapse_spaces(&spaced)).to_string()
}

pub fn match_key_opt(s: Option<&str>) -> String {
    match_key(s.unwrap_or(""))
}

/// Top-level library folder names reserved for Valence, the phone, or other music apps.
const RESERVED_TOP_LEVEL: [&str; 10] =
    ["playlists", ".valence", "music", "itunes", "garageband", "audio music apps", "logic", "podcasts", "android", "lost.dir"];

pub fn is_reserved_top_level(name: &str) -> bool {
    let k = fold_key(name);
    RESERVED_TOP_LEVEL.contains(&k.as_str())
}

/// An artist folder that would collide with a reserved name gets a suffix: "Music (Artist)".
pub fn safe_top_level(name: &str) -> String {
    if is_reserved_top_level(name) { format!("{name} (Artist)") } else { name.to_string() }
}

/// Names Valence must never index or touch: Syncthing internals, conflict copies, our temp files.
pub fn is_ignored_name(name: &str) -> bool {
    let n = name.to_lowercase();
    n.contains(".sync-conflict-")
        || n.ends_with(".valence-tmp")
        || n.starts_with("~syncthing~")
        || n.starts_with(".syncthing.")
        || n == ".stfolder"
        || n == ".stversions"
        || n == ".stignore"
        || n == ".trashed"
        || n.starts_with("._")
        || n == "desktop.ini"
        || n == "thumbs.db"
        || n == ".ds_store"
}

pub fn is_sync_conflict(name: &str) -> bool {
    name.to_lowercase().contains(".sync-conflict-")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_unit_cases() {
        for n in ["a.sync-conflict-20250101-120000-ABCDEFG.mp3", "x.valence-tmp", "~syncthing~a.mp3.tmp", ".stfolder", "desktop.ini"] {
            assert!(is_ignored_name(n), "{n}");
        }
        assert!(!is_ignored_name("Song.mp3"));
        assert_eq!(sanitize("A\u{2066}B\u{2069}C\u{180E}"), "ABC");
        assert_eq!(match_key("\u{041A}a"), "\u{043A}");
        assert_eq!(match_key("The Beatles"), "beatles");
        assert_eq!(match_key("Kaos & Ethos"), "kaos and ethos");
        assert_eq!(sanitize("Fast & Furious: The Fast Saga"), "Fast & Furious - The Fast Saga");
        assert_eq!(sanitize("Re:Zero"), "Re-Zero");
        assert_eq!(sanitize("con"), "_con");
        assert_eq!(sanitize("COM1.txt"), "_COM1.txt");
        assert_eq!(sanitize("...hidden..."), "hidden");
    }
}
