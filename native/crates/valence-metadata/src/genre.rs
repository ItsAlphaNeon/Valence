//! Single-genre selection restricted to the official MusicBrainz genre list (port of `genre.ts`).

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;
use valence_core::shared::sanitize::clean_text;

static GENRES: LazyLock<HashSet<String>> = LazyLock::new(|| {
    let list: Vec<String> = serde_json::from_str(include_str!("../data/mb-genres.json")).unwrap_or_default();
    list.into_iter().map(|g| g.to_lowercase()).collect()
});

const ACRONYMS: [&str; 21] = [
    "uk", "us", "edm", "idm", "ebm", "r&b", "mpb", "aor", "asmr", "nrg", "opm", "rkt", "tbm", "eai", "c86", "uk82", "fm", "mor", "dj",
    "mc", "nyc",
];
const MINOR: [&str; 23] = [
    "and", "of", "the", "in", "on", "de", "del", "da", "do", "du", "des", "la", "le", "y", "e", "en", "à", "for", "n", "'n'", "or", "with",
    "a",
];

fn norm(s: &str) -> String {
    clean_text(s).to_lowercase().chars().map(|c| if ('\u{2010}'..='\u{2015}').contains(&c) { '-' } else { c }).collect()
}

pub fn is_known_genre(name: Option<&str>) -> bool {
    name.is_some_and(|n| !n.is_empty() && GENRES.contains(&norm(n)))
}

fn capitalize(p: &str) -> String {
    let mut cs = p.chars();
    match cs.next() {
        Some(c) if c.is_alphabetic() => c.to_uppercase().chain(cs).collect(),
        _ => p.to_string(),
    }
}

/// Title Case for genre names: "drum and bass" → "Drum and Bass", "uk garage" → "UK Garage",
/// "j-pop" → "J-Pop".
pub fn genre_title_case(name: &str) -> String {
    let n = norm(name);
    n.split(' ')
        .enumerate()
        .map(|(i, w)| {
            let minor = i > 0 && MINOR.contains(&w);
            if ACRONYMS.contains(&w) && !minor {
                return w.to_uppercase();
            }
            if minor {
                return w.to_string();
            }
            w.split('-').map(|p| if ACRONYMS.contains(&p) { p.to_uppercase() } else { capitalize(p) }).collect::<Vec<_>>().join("-")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

static SPLIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*[;,/|]\s*").unwrap());

fn split_existing(s: Option<&str>) -> Vec<String> {
    let c = clean_text(s.unwrap_or(""));
    SPLIT.split(&c).map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()
}

/// A genre vote (MusicBrainz genre/tag, Bandcamp tag…).
#[derive(Debug, Clone, PartialEq)]
pub struct GenreVote {
    pub name: String,
    pub count: Option<f64>,
}

impl GenreVote {
    pub fn new(name: &str, count: Option<f64>) -> Self {
        Self { name: name.to_string(), count }
    }
}

/// Most-voted genre among names in the MusicBrainz genre list (duplicates add up; ties prefer
/// `existing`, then first seen). Without a valid candidate, falls back to the first component of
/// `existing` (title-cased when it is a known genre).
pub fn pick_genre(candidates: &[GenreVote], existing: Option<&str>) -> Option<String> {
    let mut totals: Vec<(String, f64)> = Vec::new();
    for c in candidates {
        let n = norm(&c.name);
        if !GENRES.contains(&n) {
            continue;
        }
        let add = c.count.unwrap_or(1.0).max(0.0);
        match totals.iter_mut().find(|(k, _)| *k == n) {
            Some(e) => e.1 += add,
            None => totals.push((n, add)),
        }
    }
    let ex = split_existing(existing);
    let ex_keys: HashSet<String> = ex.iter().map(|e| norm(e)).collect();
    let mut best: Option<&str> = None;
    let mut best_n = -1.0;
    for (n, count) in &totals {
        if *count > best_n || (*count == best_n && ex_keys.contains(n) && best.is_some_and(|b| !ex_keys.contains(b))) {
            best = Some(n);
            best_n = *count;
        }
    }
    if let Some(b) = best {
        return Some(genre_title_case(b));
    }
    if let Some(known) = ex.iter().find(|e| GENRES.contains(&norm(e))) {
        return Some(genre_title_case(known));
    }
    ex.into_iter().next()
}

#[cfg(test)]
mod tests {
    // Port of the pickGenre / genreTitleCase cases in tests/unit/meta-merge.test.ts.
    use super::*;

    fn v(name: &str, count: Option<f64>) -> GenreVote {
        GenreVote::new(name, count)
    }

    #[test]
    fn most_voted_from_the_mb_list() {
        assert_eq!(
            pick_genre(&[v("rock", Some(9.0)), v("nu metal", Some(24.0)), v("rap rock", Some(16.0))], None).as_deref(),
            Some("Nu Metal")
        );
        assert_eq!(pick_genre(&[v("rock", Some(5.0)), v("pop", Some(4.0)), v("pop", Some(3.0))], None).as_deref(), Some("Pop"));
    }

    #[test]
    fn ignores_names_outside_the_list() {
        assert_eq!(
            pick_genre(&[v("seen live", Some(50.0)), v("awesome", Some(40.0)), v("breakcore", Some(1.0))], None).as_deref(),
            Some("Breakcore")
        );
        assert_eq!(pick_genre(&[v("electronic", None), v("brighton", None), v("speedcore", None)], None).as_deref(), Some("Electronic"));
    }

    #[test]
    fn ties_prefer_existing() {
        assert_eq!(pick_genre(&[v("house", Some(2.0)), v("techno", Some(2.0))], Some("Techno")).as_deref(), Some("Techno"));
    }

    #[test]
    fn falls_back_to_existing() {
        assert_eq!(pick_genre(&[], Some("electronic, hip hop")).as_deref(), Some("Electronic"));
        assert_eq!(pick_genre(&[], Some("Bandes originales de films")).as_deref(), Some("Bandes originales de films"));
        assert_eq!(pick_genre(&[], None), None);
    }

    #[test]
    fn title_case() {
        assert_eq!(genre_title_case("uk garage"), "UK Garage");
        assert_eq!(genre_title_case("edm"), "EDM");
        assert_eq!(genre_title_case("drum and bass"), "Drum and Bass");
        assert_eq!(genre_title_case("dancefloor drum and bass"), "Dancefloor Drum and Bass");
        assert_eq!(genre_title_case("j-pop"), "J-Pop");
        assert_eq!(genre_title_case("r&b"), "R&B");
        assert_eq!(genre_title_case("hi-nrg"), "Hi-NRG");
        assert_eq!(genre_title_case("rock 'n' roll"), "Rock 'n' Roll");
        assert_eq!(genre_title_case("lo-fi hip hop"), "Lo-Fi Hip Hop");
    }

    #[test]
    fn bundles_the_list() {
        for g in ["plunderphonics", "hyperpop", "chiptune", "uk garage", "Drum And Bass"] {
            assert!(is_known_genre(Some(g)), "{g}");
        }
        assert!(!is_known_genre(Some("seen live")));
    }
}
