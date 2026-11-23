//! Determines the primary artist of a credit string (port of `src/shared/artist-credit.ts`).
//! Structured credits (MusicBrainz artist-credit, TIDAL artists[], Bandcamp band) are
//! authoritative; free-text credits are only split on joiners that never appear inside a real
//! artist name, so duos like "Kaos & Ethos" survive.

use std::sync::LazyLock;

use regex::Regex;

use super::sanitize::clean_text;

pub const VARIOUS_ARTISTS: &str = "Various Artists";
pub const UNKNOWN_ARTIST: &str = "Unknown Artist";

// JS `/i` without the `u` flag folds ASCII only, hence `(?i-u:...)` around the words.
static FEAT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+(?i-u:feat\.?|ft\.?|featuring|with)\s+").expect("static regex"));
static SEMI: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*;\s*").expect("static regex"));
static X_JOIN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+(?i-u:x)\s+").expect("static regex"));
static VS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+(?i-u:vs\.?)\s+").expect("static regex"));
static COMMA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*,\s*").expect("static regex"));
static LEADING_COMMA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*,\s*").expect("static regex"));

/// Real names that contain commas.
const COMMA_NAMES: [&str; 8] = [
    "tyler, the creator",
    "earth, wind & fire",
    "crosby, stills, nash & young",
    "crosby, stills & nash",
    "emerson, lake & palmer",
    "peter, paul and mary",
    "blood, sweat & tears",
    "me, myself and i",
];

pub fn is_various_artists(name: &str) -> bool {
    let n = clean_text(name).to_lowercase();
    matches!(n.as_str(), "various artists" | "various" | "va" | "v.a." | "verschiedene interpreten")
}

pub fn is_various_artists_opt(name: Option<&str>) -> bool {
    is_various_artists(name.unwrap_or(""))
}

/// `s.slice(0, n)` where `n` counts UTF-16 units of an ASCII prefix (the comma names are ASCII,
/// and `starts_with` already matched them case-insensitively on the lower-cased string).
fn split_at_prefix(s: &str, prefix_len: usize) -> (&str, &str) {
    // Lower-casing can change byte lengths for non-ASCII; the protected names are ASCII and the
    // match was on the lower-cased text, so the first `prefix_len` chars line up.
    let idx = s.char_indices().nth(prefix_len).map(|(i, _)| i).unwrap_or(s.len());
    s.split_at(idx)
}

/// Splits a free-text credit into its member artists using only unambiguous joiners.
pub fn split_credit(credit: &str) -> Vec<String> {
    let s = clean_text(credit);
    if s.is_empty() {
        return Vec::new();
    }
    let lower = s.to_lowercase();
    let protected = COMMA_NAMES.iter().find(|n| lower.starts_with(*n)).copied();
    let mut parts: Vec<String> = vec![s];
    for re in [&*FEAT, &*SEMI, &*X_JOIN, &*VS] {
        parts = parts.iter().flat_map(|p| re.split(p).map(str::to_string).collect::<Vec<_>>()).collect();
    }
    let mut out: Vec<String> = Vec::new();
    for p in parts {
        if let Some(name) = protected
            && p.to_lowercase().starts_with(name)
        {
            let (head, tail) = split_at_prefix(&p, name.chars().count());
            let rest = LEADING_COMMA.replace(tail, "");
            if rest.is_empty() {
                out.push(p.clone());
            } else {
                out.push(head.to_string());
                out.extend(COMMA.split(&rest).map(str::to_string));
            }
            continue;
        }
        out.extend(COMMA.split(&p).map(str::to_string));
    }
    out.into_iter().map(|p| crate::js::trim(&p).to_string()).filter(|p| !p.is_empty()).collect()
}

/// Primary (first credited) artist; structured member lists win over string parsing.
pub fn primary_artist(credit: &str, structured: Option<&[String]>) -> String {
    if let Some(list) = structured {
        for a in list {
            let c = clean_text(a);
            if !c.is_empty() {
                return c;
            }
        }
    }
    split_credit(credit).into_iter().next().unwrap_or_else(|| clean_text(credit))
}

/// Joins artist names into a display credit like "A, B & C".
pub fn join_credit(names: &[String]) -> String {
    let clean: Vec<String> = names.iter().map(|n| clean_text(n)).filter(|n| !n.is_empty()).collect();
    match clean.len() {
        0 => String::new(),
        1 => clean[0].clone(),
        n => format!("{} & {}", clean[..n - 1].join(", "), clean[n - 1]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_only_on_unambiguous_joiners() {
        assert_eq!(split_credit("Kaos & Ethos"), vec!["Kaos & Ethos"]);
        assert_eq!(split_credit("A feat. B"), vec!["A", "B"]);
        assert_eq!(split_credit("A x B, C"), vec!["A", "B", "C"]);
        assert_eq!(split_credit("Tyler, The Creator, Frank Ocean"), vec!["Tyler, The Creator", "Frank Ocean"]);
        assert_eq!(split_credit("Earth, Wind & Fire"), vec!["Earth, Wind & Fire"]);
        assert_eq!(primary_artist("A vs. B", None), "A");
        assert_eq!(primary_artist("A vs. B", Some(&["Z".to_string()])), "Z");
        assert_eq!(join_credit(&["A".into(), "B".into(), "C".into()]), "A, B & C");
        assert!(is_various_artists(" V.A. "));
    }
}
