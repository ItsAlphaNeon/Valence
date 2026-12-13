//! Text formatting shared by the views (port of `src/renderer/lib/format.ts`) and LRC parsing
//! (`lib/lrc.ts`).

use valence_core::model::TrackRow;

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// `3:07`, `1:02:03`.
pub fn duration(ms: u64) -> String {
    if ms == 0 {
        return "0:00".into();
    }
    let s = (ms as f64 / 1000.).round() as u64;
    let (h, m, ss) = (s / 3600, (s % 3600) / 60, s % 60);
    if h > 0 { format!("{h}:{m:02}:{ss:02}") } else { format!("{m}:{ss:02}") }
}

pub fn long_duration(ms: u64) -> String {
    let min = (ms as f64 / 60000.).round() as u64;
    if min < 60 {
        return format!("{min} min");
    }
    let h = min / 60;
    let d = h / 24;
    if d >= 2 {
        return format!("{d} days");
    }
    format!("{h} hr {} min", min % 60)
}

pub fn bytes(n: u64) -> String {
    if n < 1024 {
        return format!("{n} B");
    }
    let units = ["KB", "MB", "GB", "TB"];
    let mut v = n as f64 / 1024.;
    let mut i = 0;
    while v >= 1024. && i < units.len() - 1 {
        v /= 1024.;
        i += 1;
    }
    if v < 10. { format!("{v:.1} {}", units[i]) } else { format!("{v:.0} {}", units[i]) }
}

/// Thousands separators, like `toLocaleString()` in en-US.
pub fn num(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub fn plural(n: u64, one: &str) -> String {
    if n == 1 { format!("{} {one}", num(n)) } else { format!("{} {one}s", num(n)) }
}

pub fn relative_time(ts: Option<i64>) -> String {
    let Some(ts) = ts.filter(|t| *t > 0) else { return String::new() };
    let diff = now_ms() - ts;
    let min = (diff as f64 / 60000.).round() as i64;
    if min < 1 {
        return "just now".into();
    }
    if min < 60 {
        return format!("{min} min ago");
    }
    let h = (min as f64 / 60.).round() as i64;
    if h < 24 {
        return format!("{h} hr ago");
    }
    let d = (h as f64 / 24.).round() as i64;
    if d < 30 {
        return format!("{d} day{} ago", if d == 1 { "" } else { "s" });
    }
    date(ts)
}

/// `11/23/2026` (local date, en-US order like the Electron build on this machine).
pub fn date(ts: i64) -> String {
    let days = ts.div_euclid(86_400_000);
    let (y, m, d) = civil_from_days(days);
    format!("{m}/{d}/{y}")
}

/// Days since 1970-01-01 → (year, month, day). Howard Hinnant's algorithm.
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

pub fn quality(t: &TrackRow) -> String {
    let codec = t.codec.to_uppercase();
    if t.lossless {
        let k = t.sample_rate as f64 / 1000.;
        if !t.sample_rate.is_multiple_of(1000) { format!("{codec} {k:.1} kHz") } else { format!("{codec} {k:.0} kHz") }
    } else {
        format!("{codec} {} kbps", (t.bitrate as f64 / 1000.).round())
    }
}

/// Stars (0..=5) from a 0..=100 rating.
pub fn stars(rating: u8) -> u8 {
    if rating <= 5 { rating } else { ((rating as f32) / 20.).round() as u8 }
}

pub fn initial(s: &str) -> String {
    s.trim().chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_else(|| "♪".into())
}

/// A stable hue for placeholder artwork (Artwork's `art-empty` gradient).
pub fn title_hue(s: &str) -> u32 {
    let mut h: u32 = 0;
    for c in s.encode_utf16() {
        h = (h * 31 + c as u32) % 360;
    }
    h
}

// ---- LRC ----

#[derive(Debug, Clone, PartialEq)]
pub struct LyricLine {
    pub t: Option<u64>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Lyrics {
    pub synced: bool,
    pub lines: Vec<LyricLine>,
}

fn stamp(s: &str) -> Option<(u64, usize)> {
    // [mm:ss(.xx)]
    let b = s.strip_prefix('[')?;
    let end = b.find(']')?;
    let inner = &b[..end];
    let (m, rest) = inner.split_once(':')?;
    if m.is_empty() || m.len() > 3 || !m.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let (sec, frac) = match rest.find(['.', ':']) {
        Some(i) => (&rest[..i], Some(&rest[i + 1..])),
        None => (rest, None),
    };
    if sec.is_empty() || sec.len() > 2 || !sec.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let f = match frac {
        Some(f) if !f.is_empty() && f.len() <= 3 && f.chars().all(|c| c.is_ascii_digit()) => {
            let mut p = f.to_string();
            while p.len() < 3 {
                p.push('0');
            }
            p.parse::<u64>().ok()?
        }
        Some(_) => return None,
        None => 0,
    };
    Some((m.parse::<u64>().ok()? * 60_000 + sec.parse::<u64>().ok()? * 1000 + f, end + 2))
}

pub fn parse_lyrics(text: Option<&str>) -> Option<Lyrics> {
    let text = text?;
    if text.trim().is_empty() {
        return None;
    }
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let raw: Vec<&str> = text.split('\n').collect();
    let mut offset: i64 = 0;
    let mut timed = Vec::new();
    let mut stamped = 0;
    let meta = ["ar", "ti", "al", "au", "by", "length", "re", "ve", "offset", "#"];
    for line in &raw {
        let tl = line.trim();
        if let Some(inner) = tl.strip_prefix('[').and_then(|x| x.strip_suffix(']'))
            && let Some((k, v)) = inner.split_once(':')
            && meta.contains(&k.to_ascii_lowercase().as_str())
        {
            if k.eq_ignore_ascii_case("offset") {
                offset = v.trim().parse().unwrap_or(0);
            }
            continue;
        }
        let mut rest: &str = line;
        let mut stamps = Vec::new();
        while let Some((t, len)) = stamp(rest) {
            stamps.push(t);
            rest = &rest[len..];
        }
        if stamps.is_empty() {
            continue;
        }
        stamped += 1;
        // Strip enhanced word timing <mm:ss.xx>.
        let mut body = String::new();
        let mut r = rest;
        while let Some(i) = r.find('<') {
            body.push_str(&r[..i]);
            match r[i..].find('>') {
                Some(j) if r[i + 1..i + j].chars().all(|c| c.is_ascii_digit() || c == ':' || c == '.') => r = &r[i + j + 1..],
                _ => {
                    body.push('<');
                    r = &r[i + 1..];
                }
            }
        }
        body.push_str(r);
        let body = body.trim().to_string();
        for t in stamps {
            timed.push(LyricLine { t: Some((t as i64 - offset).max(0) as u64), text: body.clone() });
        }
    }
    if stamped >= 2 {
        timed.sort_by_key(|l| l.t);
        while timed.first().is_some_and(|l| l.text.is_empty()) {
            timed.remove(0);
        }
        return Some(Lyrics { synced: true, lines: timed });
    }
    let mut lines: Vec<LyricLine> = raw.iter().map(|l| LyricLine { t: None, text: l.trim().to_string() }).collect();
    while lines.last().is_some_and(|l| l.text.is_empty()) {
        lines.pop();
    }
    Some(Lyrics { synced: false, lines })
}

/// Index of the line active at `pos` (-1 before the first cue).
pub fn active_line(lines: &[LyricLine], pos: u64) -> i64 {
    let (mut lo, mut hi, mut ans) = (0i64, lines.len() as i64 - 1, -1i64);
    while lo <= hi {
        let mid = (lo + hi) / 2;
        if lines[mid as usize].t.unwrap_or(u64::MAX) <= pos {
            ans = mid;
            lo = mid + 1;
        } else {
            hi = mid - 1;
        }
    }
    ans
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(duration(187_000), "3:07");
        assert_eq!(duration(3_723_000), "1:02:03");
        assert_eq!(plural(1, "song"), "1 song");
        assert_eq!(plural(12345, "song"), "12,345 songs");
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20415), (2025, 11, 23));
    }

    #[test]
    fn lrc() {
        let l = parse_lyrics(Some("[ti:x]\n[00:01.00]a\n[00:02.5]b\n[00:03.00][00:05.00]c <00:03.50>d\n")).unwrap();
        assert!(l.synced);
        assert_eq!(l.lines.len(), 4);
        assert_eq!(l.lines[1].t, Some(2500));
        assert_eq!(l.lines[2].text, "c d");
        assert_eq!(active_line(&l.lines, 2600), 1);
        assert_eq!(active_line(&l.lines, 0), -1);
        let p = parse_lyrics(Some("hello\nworld\n\n")).unwrap();
        assert!(!p.synced && p.lines.len() == 2);
    }
}
