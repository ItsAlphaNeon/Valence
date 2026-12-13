//! Extended M3U (UTF-8 `.m3u8`) with paths relative to the playlist file, readable by Android
//! players (Poweramp, Musicolet, Symfonium), foobar2000, MusicBee, VLC, etc. Port of
//! `src/main/sync/m3u.ts`; the phone reads and writes the same files.

use super::posix;
use crate::js;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct M3uEntry {
    /// Library-relative path ("/"-separated).
    pub rel_path: String,
    pub duration_sec: Option<f64>,
    pub title: Option<String>,
}

pub fn write_m3u(playlist_rel_path: &str, entries: &[M3uEntry]) -> String {
    let from = posix::dirname(playlist_rel_path);
    let mut lines = vec!["#EXTM3U".to_string()];
    for e in entries {
        let dur = e.duration_sec.map(js::round_i64).unwrap_or(-1);
        if let Some(title) = e.title.as_deref().filter(|t| !t.is_empty()) {
            lines.push(format!("#EXTINF:{dur},{}", single_line(title)));
        }
        lines.push(posix::relative(&from, &e.rel_path));
    }
    lines.join("\n") + "\n"
}

/// `title.replace(/[\r\n]+/g, ' ')`.
fn single_line(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_run = false;
    for c in s.chars() {
        if c == '\r' || c == '\n' {
            if !in_run {
                out.push(' ');
            }
            in_run = true;
        } else {
            out.push(c);
            in_run = false;
        }
    }
    out
}

/// `/^#EXTINF:(-?\d+(?:\.\d+)?)\s*(?:[^,]*)?,(.*)$/` -> (number, title).
fn extinf(line: &str) -> Option<(f64, String)> {
    let rest = line.strip_prefix("#EXTINF:")?;
    let b = rest.as_bytes();
    let mut j = 0;
    if j < b.len() && b[j] == b'-' {
        j += 1;
    }
    let digits = j;
    while j < b.len() && b[j].is_ascii_digit() {
        j += 1;
    }
    if j == digits {
        return None;
    }
    if j + 1 < b.len() && b[j] == b'.' && b[j + 1].is_ascii_digit() {
        j += 2;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
    }
    let num: f64 = rest[..j].parse().ok()?;
    let comma = rest[j..].find(',')? + j;
    let title = &rest[comma + 1..];
    // `.` in `(.*)$` doesn't match line terminators.
    if title.contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
        return None;
    }
    Some((num, title.to_string()))
}

fn is_windows_absolute(p: &str) -> bool {
    let b = p.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'/'
}

/// `decodeURIComponent`, or None where it would throw.
fn decode_uri_component(s: &str) -> Option<String> {
    if !s.contains('%') {
        return Some(s.to_string());
    }
    // Reject malformed escapes the way decodeURIComponent does (it throws URIError).
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            if i + 2 >= b.len() || !b[i + 1].is_ascii_hexdigit() || !b[i + 2].is_ascii_hexdigit() {
                return None;
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    percent_encoding::percent_decode_str(s).decode_utf8().ok().map(|c| c.into_owned())
}

/// Parses an m3u/m3u8 into library-relative paths. Absolute paths are mapped if they fall under
/// `library_root`. A `file://` line with a malformed percent escape is skipped (the TypeScript
/// threw for the whole file).
pub fn parse_m3u(text: &str, playlist_rel_path: &str, library_root: Option<&str>) -> Vec<M3uEntry> {
    let from = posix::dirname(playlist_rel_path);
    let mut out = Vec::new();
    let mut pending: (Option<f64>, Option<String>) = (None, None);
    let root_norm = library_root.map(|r| r.replace('\\', "/").trim_end_matches('/').to_lowercase());
    let body = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    for raw in body.split('\n') {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let line = js::trim(raw);
        if line.is_empty() {
            continue;
        }
        if line.starts_with('#') {
            if let Some((n, title)) = extinf(line) {
                let t = js::trim(&title).to_string();
                pending = ((n >= 0.0).then_some(n), (!t.is_empty()).then_some(t));
            }
            continue;
        }
        let mut p = line.replace('\\', "/");
        let mut ok = true;
        if p.len() >= 7 && p.as_bytes()[..7].eq_ignore_ascii_case(b"file://") {
            let stripped = if p.as_bytes().get(7) == Some(&b'/') { &p[8..] } else { &p[7..] };
            match decode_uri_component(stripped) {
                Some(d) => p = d,
                None => ok = false,
            }
        }
        let rel = if !ok {
            None
        } else if is_windows_absolute(&p) || p.starts_with('/') {
            match &root_norm {
                Some(root) if p.to_lowercase().starts_with(&format!("{root}/")) => {
                    // Lower-casing can change lengths for non-ASCII roots; cut by characters.
                    let skip = root.chars().count() + 1;
                    Some(p.chars().skip(skip).collect::<String>())
                }
                _ => None,
            }
        } else {
            let r = posix::normalize(&posix::join(&[&from, &p]));
            (!r.starts_with("../")).then_some(r)
        };
        if let Some(rel) = rel.filter(|r| !r.is_empty()) {
            out.push(M3uEntry { rel_path: rel, duration_sec: pending.0, title: pending.1.clone() });
        }
        pending = (None, None);
    }
    out
}

/// Union merge used when Syncthing produced a conflict copy of a playlist: keep the order of `a`,
/// append new items of `b`.
pub fn union_merge(a: &[M3uEntry], b: &[M3uEntry]) -> Vec<M3uEntry> {
    let seen: std::collections::HashSet<String> = a.iter().map(|e| e.rel_path.to_lowercase()).collect();
    let mut out = a.to_vec();
    out.extend(b.iter().filter(|e| !seen.contains(&e.rel_path.to_lowercase())).cloned());
    out
}
