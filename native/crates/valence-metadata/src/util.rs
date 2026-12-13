//! String / number similarity helpers shared by the scorer and heuristics (port of `util.ts`).

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;
use sha1::{Digest, Sha1};
use valence_core::shared::artist_credit::split_credit;
use valence_core::shared::sanitize::{clean_text, match_key};

pub fn sha1_hex(s: &str) -> String {
    hex::encode(Sha1::digest(s.as_bytes()))
}

pub fn jaro(a: &str, b: &str) -> f64 {
    if a == b {
        return 1.0;
    }
    let s: Vec<char> = a.chars().collect();
    let t: Vec<char> = b.chars().collect();
    if s.is_empty() || t.is_empty() {
        return 0.0;
    }
    let range = (s.len().max(t.len()) / 2).saturating_sub(1);
    let mut sm = vec![false; s.len()];
    let mut tm = vec![false; t.len()];
    let mut m = 0usize;
    for i in 0..s.len() {
        let lo = i.saturating_sub(range);
        let hi = (i + range).min(t.len() - 1);
        for j in lo..=hi {
            if tm[j] || s[i] != t[j] {
                continue;
            }
            sm[i] = true;
            tm[j] = true;
            m += 1;
            break;
        }
    }
    if m == 0 {
        return 0.0;
    }
    let mut k = 0;
    let mut trans = 0usize;
    for i in 0..s.len() {
        if !sm[i] {
            continue;
        }
        while !tm[k] {
            k += 1;
        }
        if s[i] != t[k] {
            trans += 1;
        }
        k += 1;
    }
    let m = m as f64;
    (m / s.len() as f64 + m / t.len() as f64 + (m - trans as f64 / 2.0) / m) / 3.0
}

pub fn jaro_winkler(a: &str, b: &str) -> f64 {
    let j = jaro(a, b);
    if j <= 0.7 {
        return j;
    }
    let p = a.chars().zip(b.chars()).take(4).take_while(|(x, y)| x == y).count();
    j + p as f64 * 0.1 * (1.0 - j)
}

/// Jaro-Winkler over matchKey-normalized text; 0 when either side is empty.
pub fn str_sim(a: &str, b: &str) -> f64 {
    let ka = match_key(a);
    let kb = match_key(b);
    if ka.is_empty() || kb.is_empty() {
        return 0.0;
    }
    jaro_winkler(&ka, &kb)
}

pub fn str_sim_opt(a: Option<&str>, b: Option<&str>) -> f64 {
    str_sim(a.unwrap_or(""), b.unwrap_or(""))
}

static FEAT_PAREN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\s*[(\[](?:feat|ft|featuring|with)\.?\s[^)\]]*[)\]]").unwrap());
static FEAT_TAIL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\s+(?:feat|ft|featuring)\.?\s.+$").unwrap());

pub fn strip_feat(s: &str) -> String {
    let a = FEAT_PAREN.replace_all(s, "");
    clean_text(&FEAT_TAIL.replace(&a, ""))
}

pub fn title_sim(a: Option<&str>, b: Option<&str>) -> f64 {
    let (Some(a), Some(b)) = (a.filter(|x| !x.is_empty()), b.filter(|x| !x.is_empty())) else { return 0.0 };
    str_sim(a, b).max(str_sim(&strip_feat(a), &strip_feat(b)))
}

static EDITION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\s*[(\[][^)\]]*(?-u:\b)(?:edition|version|deluxe|remaster(?:ed)?|expanded|anniversary|bonus|reissue|special)(?-u:\b)[^)\]]*[)\]]\s*$|\s+[-–]?\s*(?-u:\b)(?:deluxe|expanded|remastered)(?:\s+(?:edition|version))?\s*$").unwrap()
});

/// Removes a trailing edition qualifier: "X (Deluxe Edition)" → "X".
pub fn strip_edition(s: &str) -> String {
    let mut out = clean_text(s);
    let mut prev = String::new();
    while out != prev {
        prev = out.clone();
        let next = clean_text(&EDITION.replace(&out, ""));
        out = if next.is_empty() { prev.clone() } else { next };
    }
    out
}

pub fn album_sim(a: Option<&str>, b: Option<&str>, disambiguation: Option<&str>) -> f64 {
    let (Some(a), Some(b)) = (a.filter(|x| !x.is_empty()), b.filter(|x| !x.is_empty())) else { return 0.0 };
    let mut s = str_sim(a, b);
    if let Some(d) = disambiguation.filter(|d| !d.is_empty()) {
        s = s.max(str_sim(a, &format!("{b} {d}")));
    }
    let sa = strip_edition(a);
    let sb = strip_edition(b);
    if sa != a || sb != b {
        s = s.max(0.95 * str_sim(&sa, &sb));
    }
    s
}

/// Similarity of two artist credits, tolerant of extra/missing collaborators.
pub fn artist_sim(a: Option<&str>, b: Option<&str>, a_names: Option<&[String]>, b_names: Option<&[String]>) -> f64 {
    let (Some(a), Some(b)) = (a.filter(|x| !x.is_empty()), b.filter(|x| !x.is_empty())) else { return 0.0 };
    let full = str_sim(a, b);
    if full >= 0.97 {
        return full;
    }
    let names = |given: Option<&[String]>, credit: &str| -> Vec<String> {
        let list: Vec<String> = match given {
            Some(n) if !n.is_empty() => n.to_vec(),
            _ => split_credit(credit),
        };
        list.iter().map(|x| match_key(x)).filter(|x| !x.is_empty()).collect()
    };
    let na = names(a_names, a);
    let nb = names(b_names, b);
    if na.is_empty() || nb.is_empty() {
        return full;
    }
    let hit = na.iter().filter(|x| nb.iter().any(|y| *x == y || jaro_winkler(x, y) >= 0.92)).count();
    full.max(0.95 * hit as f64 / na.len().min(nb.len()) as f64)
}

/// 1 within ±2 s, linear to 0 at 15 s; 0.5 when either duration is unknown.
pub fn dur_sim(a_ms: Option<f64>, b_ms: Option<f64>) -> f64 {
    let (Some(a), Some(b)) = (a_ms.filter(|x| *x != 0.0), b_ms.filter(|x| *x != 0.0)) else { return 0.5 };
    let d = (a - b).abs() / 1000.0;
    if d <= 2.0 {
        1.0
    } else if d >= 15.0 {
        0.0
    } else {
        1.0 - (d - 2.0) / 13.0
    }
}

pub fn year_of(date: Option<&str>) -> Option<i32> {
    let d = date?;
    let head: String = d.chars().take(4).collect();
    (head.len() == 4 && head.chars().all(|c| c.is_ascii_digit())).then(|| head.parse().ok()).flatten()
}

pub fn norm_barcode(s: Option<&str>) -> String {
    let digits: String = s.unwrap_or("").chars().filter(|c| c.is_ascii_digit()).collect();
    digits.trim_start_matches('0').to_string()
}

/// The most frequent non-empty value (first seen wins ties).
pub fn most_common<T: Clone>(values: impl IntoIterator<Item = Option<T>>, key: impl Fn(&T) -> String) -> Option<T> {
    let mut order: Vec<(String, T, usize)> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    for v in values.into_iter().flatten() {
        let k = key(&v);
        if k.is_empty() {
            continue;
        }
        match at.get(&k) {
            Some(&i) => order[i].2 += 1,
            None => {
                at.insert(k.clone(), order.len());
                order.push((k, v, 1));
            }
        }
    }
    let mut best: Option<&(String, T, usize)> = None;
    for e in &order {
        if best.is_none_or(|b| e.2 > b.2) {
            best = Some(e);
        }
    }
    best.map(|b| b.1.clone())
}

/// Maximum-weight assignment (Hungarian, O(n²m)); returns the column for each row or -1.
pub fn assign(sim: &[Vec<f64>]) -> Vec<i64> {
    let n = sim.len();
    let m = if n > 0 { sim[0].len() } else { 0 };
    if n == 0 || m == 0 {
        return vec![-1; n];
    }
    if n > m {
        let t: Vec<Vec<f64>> = (0..m).map(|j| sim.iter().map(|row| row[j]).collect()).collect();
        let cols = assign(&t);
        let mut out = vec![-1; n];
        for (j, &i) in cols.iter().enumerate() {
            if i >= 0 {
                out[i as usize] = j as i64;
            }
        }
        return out;
    }
    if (n * n * m) as f64 > 4e7 {
        return greedy(sim);
    }
    const INF: f64 = f64::MAX;
    let mut u = vec![0f64; n + 1];
    let mut v = vec![0f64; m + 1];
    let mut p = vec![0usize; m + 1];
    let mut way = vec![0usize; m + 1];
    for i in 1..=n {
        p[0] = i;
        let mut j0 = 0usize;
        let mut minv = vec![INF; m + 1];
        let mut used = vec![false; m + 1];
        loop {
            used[j0] = true;
            let i0 = p[j0];
            let mut delta = INF;
            let mut j1 = 0usize;
            for j in 1..=m {
                if used[j] {
                    continue;
                }
                let cur = 1.0 - sim[i0 - 1][j - 1] - u[i0] - v[j];
                if cur < minv[j] {
                    minv[j] = cur;
                    way[j] = j0;
                }
                if minv[j] < delta {
                    delta = minv[j];
                    j1 = j;
                }
            }
            for j in 0..=m {
                if used[j] {
                    u[p[j]] += delta;
                    v[j] -= delta;
                } else {
                    minv[j] -= delta;
                }
            }
            j0 = j1;
            if p[j0] == 0 {
                break;
            }
        }
        loop {
            let j1 = way[j0];
            p[j0] = p[j1];
            j0 = j1;
            if j0 == 0 {
                break;
            }
        }
    }
    let mut out = vec![-1i64; n];
    for j in 1..=m {
        if p[j] != 0 {
            out[p[j] - 1] = (j - 1) as i64;
        }
    }
    out
}

fn greedy(sim: &[Vec<f64>]) -> Vec<i64> {
    let mut pairs: Vec<(f64, usize, usize)> = Vec::new();
    for (i, row) in sim.iter().enumerate() {
        for (j, &s) in row.iter().enumerate() {
            pairs.push((s, i, j));
        }
    }
    pairs.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut out = vec![-1i64; sim.len()];
    let mut used = std::collections::HashSet::new();
    for (_, i, j) in pairs {
        if out[i] >= 0 || used.contains(&j) {
            continue;
        }
        out[i] = j as i64;
        used.insert(j);
    }
    out
}

pub fn lucene_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if "+-&|!(){}[]^\"~*?:\\/".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// `encodeURIComponent`: everything but `A-Z a-z 0-9 - _ . ! ~ * ' ( )` percent-encoded as UTF-8.
pub fn encode_uri_component(s: &str) -> String {
    let mut out = String::new();
    for b in s.as_bytes() {
        let c = *b as char;
        if c.is_ascii_alphanumeric() || "-_.!~*'()".contains(c) {
            out.push(c);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `URLSearchParams` serialization (application/x-www-form-urlencoded).
pub fn form_encode(pairs: &[(&str, &str)]) -> String {
    let enc = |s: &str| {
        let mut out = String::new();
        for b in s.as_bytes() {
            let c = *b as char;
            if c.is_ascii_alphanumeric() || "*-._".contains(c) {
                out.push(c);
            } else if c == ' ' {
                out.push('+');
            } else {
                out.push_str(&format!("%{b:02X}"));
            }
        }
        out
    };
    pairs.iter().map(|(k, v)| format!("{}={}", enc(k), enc(v))).collect::<Vec<_>>().join("&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hungarian_beats_greedy() {
        assert_eq!(assign(&[vec![0.9, 0.8], vec![0.85, 0.1]]), vec![1, 0]);
        assert_eq!(assign(&[vec![0.2, 0.9, 0.1]]), vec![1]);
        assert_eq!(assign(&[vec![0.9], vec![0.8]]), vec![0, -1]);
        assert_eq!(assign(&[]), Vec::<i64>::new());
    }

    #[test]
    fn album_and_artist_similarity() {
        assert!(album_sim(Some("Night Drive (Deluxe Edition)"), Some("Night Drive"), None) > 0.9);
        assert_eq!(album_sim(Some("Night Drive"), Some("Night Drive"), Some("deluxe")), 1.0);
        assert_eq!(strip_edition("Hybrid Theory (Bonus Track Version) [Remastered 2020]"), "Hybrid Theory");
        let names = vec!["Hayve".to_string(), "Protostar".to_string()];
        assert!(artist_sim(Some("Hayve; Protostar"), Some("Hayve & Protostar"), None, Some(&names)) > 0.9);
        assert!(artist_sim(Some("Daft Punk"), Some("Justice"), None, None) < 0.7);
    }

    #[test]
    fn encoders_match_the_browser() {
        assert_eq!(encode_uri_component("release:\"Hybrid Theory\" AND x"), "release%3A%22Hybrid%20Theory%22%20AND%20x");
        assert_eq!(
            form_encode(&[("artist_name", "Ärtist"), ("track_name", "Song & Dance")]),
            "artist_name=%C3%84rtist&track_name=Song+%26+Dance"
        );
    }

    #[test]
    fn jaro_winkler_basics() {
        assert!((jaro_winkler("martha", "marhta") - 0.9611).abs() < 1e-3);
        assert_eq!(jaro("", "x"), 0.0);
        assert_eq!(year_of(Some("2020-03-06")), Some(2020));
        assert_eq!(year_of(Some("20")), None);
        assert_eq!(norm_barcode(Some("0 05055199 581583")), "5055199581583");
    }
}
