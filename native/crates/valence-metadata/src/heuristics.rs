//! Loose-file heuristics: tag sanity, title clean-up, mojibake repair, folder/filename parsing
//! (port of `heuristics.ts`). JS regex semantics are kept: `\d` is ASCII (`[0-9]`) and `\b` is
//! an ASCII word boundary.

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;
use valence_core::model::TrackTags;
use valence_core::shared::sanitize::{clean_text, match_key};

use crate::util::str_sim;

fn re(s: &str) -> Regex {
    Regex::new(s).unwrap_or_else(|e| panic!("bad regex {s}: {e}"))
}

// ---------- cleanTitle ----------

static EXPLICIT_MARKS: LazyLock<[Regex; 3]> =
    LazyLock::new(|| [re(r"\s*\x{1F174}\x{FE0F}?"), re(r"(?i)\s*[(\[]\s*explicit(?:\s+version)?\s*[)\]]"), re(r"\s*\[E\]\s*$")]);
static TITLE_JUNK: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"(?i)\s*[(\[]\s*official\s+(?:music\s+)?(?:video|audio)\s*[)\]]",
        r"(?i)\s*[(\[]\s*(?:official\s+)?lyrics?\s+video\s*[)\]]",
        r"(?i)\s*[(\[]\s*lyrics?\s*[)\]]",
        r"(?i)\s*[(\[]\s*(?:official\s+)?visuali[sz]er\s*[)\]]",
        r"(?i)\s*[(\[]\s*(?:hq|hd)\s*[)\]]",
        r"(?i)\s*[(\[]\s*free\s+download\s*[)\]]",
    ]
    .into_iter()
    .map(re)
    .collect()
});
static YT_ID: LazyLock<Regex> = LazyLock::new(|| re(r"\s*\[([A-Za-z0-9_-]{11})\]"));
static TRAILING_SEP: LazyLock<Regex> = LazyLock::new(|| re(r"\s*[-–|]\s*$"));

fn looks_like_yt_id(id: &str) -> bool {
    id.chars().any(|c| c.is_ascii_digit() || c == '_' || c == '-')
        || (id.chars().filter(char::is_ascii_uppercase).count() >= 2 && id.chars().filter(char::is_ascii_lowercase).count() >= 2)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanTitle {
    pub title: String,
    pub explicit: bool,
}

/// Strips explicit markers, video/lyric junk and YouTube ids from a title.
pub fn clean_title(title: &str) -> CleanTitle {
    let mut t = clean_text(title);
    let mut explicit = false;
    for r in EXPLICIT_MARKS.iter() {
        let next = r.replace_all(&t, "").into_owned();
        if next != t {
            explicit = true;
            t = next;
        }
    }
    for r in TITLE_JUNK.iter() {
        t = r.replace_all(&t, "").into_owned();
    }
    t = YT_ID.replace_all(&t, |c: &regex::Captures| if looks_like_yt_id(&c[1]) { String::new() } else { c[0].to_string() }).into_owned();
    t = TRAILING_SEP.replace(&clean_text(&t), "").into_owned();
    CleanTitle { title: if t.is_empty() { clean_text(title) } else { t }, explicit }
}

// ---------- fixMojibake ----------

/// Unicode chars cp1252 puts in 0x80..0x9F, and the byte they stand for.
const CP1252: [(char, u8); 27] = [
    ('\u{20ac}', 0x80),
    ('\u{201a}', 0x82),
    ('\u{0192}', 0x83),
    ('\u{201e}', 0x84),
    ('\u{2026}', 0x85),
    ('\u{2020}', 0x86),
    ('\u{2021}', 0x87),
    ('\u{02c6}', 0x88),
    ('\u{2030}', 0x89),
    ('\u{0160}', 0x8a),
    ('\u{2039}', 0x8b),
    ('\u{0152}', 0x8c),
    ('\u{017d}', 0x8e),
    ('\u{2018}', 0x91),
    ('\u{2019}', 0x92),
    ('\u{201c}', 0x93),
    ('\u{201d}', 0x94),
    ('\u{2022}', 0x95),
    ('\u{2013}', 0x96),
    ('\u{2014}', 0x97),
    ('\u{02dc}', 0x98),
    ('\u{2122}', 0x99),
    ('\u{0161}', 0x9a),
    ('\u{203a}', 0x9b),
    ('\u{0153}', 0x9c),
    ('\u{017e}', 0x9e),
    ('\u{0178}', 0x9f),
];

fn is_cont(c: char) -> bool {
    ('\u{80}'..='\u{BF}').contains(&c) || CP1252.iter().any(|(u, _)| *u == c)
}

fn is_lead(c: char) -> bool {
    ('\u{C2}'..='\u{F4}').contains(&c)
}

fn to_byte(c: char) -> Option<u8> {
    let cp = c as u32;
    if cp < 0x100 { Some(cp as u8) } else { CP1252.iter().find(|(u, _)| *u == c).map(|(_, b)| *b) }
}

/// Non-overlapping `[lead][cont]` pairs, as `s.match(SUSPICIOUS)` counted them.
fn suspicious(s: &str) -> usize {
    let cs: Vec<char> = s.chars().collect();
    let (mut n, mut i) = (0, 0);
    while i + 1 < cs.len() {
        if is_lead(cs[i]) && is_cont(cs[i + 1]) {
            n += 1;
            i += 2;
        } else {
            i += 1;
        }
    }
    n
}

/// Decodes valid UTF-8 byte sequences inside a latin1/cp1252 run, leaving other chars as-is.
fn decode_run(chars: &[char]) -> String {
    let bytes: Vec<Option<u8>> = chars.iter().map(|c| to_byte(*c)).collect();
    let mut out = String::new();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i].unwrap_or(0);
        let len = match b {
            0xc2..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf4 => 4,
            _ => 0,
        };
        if len > 0 && i + len <= bytes.len() && bytes[i + 1..i + len].iter().all(|x| matches!(x, Some(0x80..=0xbf))) {
            let seq: Vec<u8> = bytes[i..i + len].iter().map(|x| x.unwrap_or(0)).collect();
            if let Ok(s) = std::str::from_utf8(&seq) {
                out.push_str(s);
                i += len;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// One pass: every `[lead][cont]+` run decoded.
fn decode_runs(s: &str) -> String {
    let cs: Vec<char> = s.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < cs.len() {
        if is_lead(cs[i]) && i + 1 < cs.len() && is_cont(cs[i + 1]) {
            let mut j = i + 1;
            while j < cs.len() && is_cont(cs[j]) {
                j += 1;
            }
            out.push_str(&decode_run(&cs[i..j]));
            i = j;
        } else {
            out.push(cs[i]);
            i += 1;
        }
    }
    out
}

/// Repairs UTF-8 text that was decoded as latin1/cp1252 ("CafÃ©" → "Café"), only when it helps.
pub fn fix_mojibake(s: &str) -> String {
    let mut cur = s.to_string();
    for _ in 0..2 {
        let before = suspicious(&cur);
        if before == 0 {
            break;
        }
        let next = decode_runs(&cur);
        if suspicious(&next) >= before {
            break;
        }
        cur = next;
    }
    cur
}

// ---------- garbage detection ----------

static URLISH: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)https?://|(?-u:\b)www\.[A-Za-z0-9_]"));
static GARBAGE_TITLE: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)^(?:track|piste|pista|titel|audio\s*track|audiotrack)\s*#?\s*[0-9]*$|^unknown\s+(?:title|track)$|^<unknown>$")
});
static GARBAGE_ARTIST: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)^(?:unknown(?:\s+artist)?|<unknown>|artist|no artist|unbekannter künstler|artiste inconnu|artista desconocido)$")
});
static GARBAGE_ALBUMARTIST: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^(?:unknown(?:\s+artist)?|<unknown>|artist|no artist)$"));
static GARBAGE_ALBUM: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^(?:unknown(?:\s+album)?|<unknown>|album|no album|untitled album)$"));

/// Placeholder or URL values in a text field ("Track 01", "Unknown Artist", "www.…").
pub fn is_garbage_value(field: &str, v: &str) -> bool {
    let s = clean_text(v);
    if s.is_empty() || URLISH.is_match(&s) {
        return true;
    }
    match field {
        "title" => GARBAGE_TITLE.is_match(&s),
        "artist" => GARBAGE_ARTIST.is_match(&s),
        "albumartist" => GARBAGE_ALBUMARTIST.is_match(&s),
        "album" => GARBAGE_ALBUM.is_match(&s),
        _ => false,
    }
}

/// The text fields sanitizing looks at.
const TEXT_FIELDS: [&str; 13] = [
    "title",
    "artist",
    "album",
    "albumartist",
    "artistsort",
    "albumartistsort",
    "titlesort",
    "albumsort",
    "genre",
    "label",
    "comment",
    "copyright",
    "catalognumber",
];

pub(crate) fn text_field_mut<'a>(t: &'a mut TrackTags, k: &str) -> Option<&'a mut Option<String>> {
    Some(match k {
        "title" => &mut t.title,
        "artist" => &mut t.artist,
        "album" => &mut t.album,
        "albumartist" => &mut t.albumartist,
        "artistsort" => &mut t.artistsort,
        "albumartistsort" => &mut t.albumartistsort,
        "titlesort" => &mut t.titlesort,
        "albumsort" => &mut t.albumsort,
        "genre" => &mut t.genre,
        "label" => &mut t.label,
        "comment" => &mut t.comment,
        "copyright" => &mut t.copyright,
        "catalognumber" => &mut t.catalognumber,
        _ => return None,
    })
}

/// Mojibake repair, title clean-up and garbage removal for one file's tags.
pub fn sanitize_tags(tags: &TrackTags) -> TrackTags {
    let mut t = tags.clone();
    for k in TEXT_FIELDS {
        let Some(slot) = text_field_mut(&mut t, k) else { continue };
        if let Some(v) = slot.as_deref() {
            let fixed = clean_text(&fix_mojibake(v));
            *slot = if fixed.is_empty() || is_garbage_value(k, &fixed) { None } else { Some(fixed) };
        }
    }
    for list in [&mut t.artists, &mut t.albumartists] {
        if let Some(v) = list.as_ref() {
            let fixed: Vec<String> =
                v.iter().map(|x| clean_text(&fix_mojibake(x))).filter(|x| !x.is_empty() && !is_garbage_value("artist", x)).collect();
            *list = (!fixed.is_empty()).then_some(fixed);
        }
    }
    if let Some(title) = t.title.clone() {
        let c = clean_title(&title);
        t.title = Some(c.title);
        if c.explicit {
            t.explicit = Some(true);
        }
    }
    t
}

// ---------- folder parsing ----------

static JUNK_TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)^(?:flac|mp3|aac|alac|ogg|opus|wav|aiff?|m4a|web|web-?dl|webrip|cd|cdr|cdrip|vinyl|lp|vbr|cbr|[0-9]{3}(?:k|kbps)?|v[0-2]|[0-9]{2}-[0-9]{2,3}(?:[.,][0-9])?|[0-9]{2}\s?bits?|[0-9]{2,3}(?:[.,][0-9])?\s?khz|hi-?res|lossless|kbps|khz|bits?|24|16|mqa|dsd|sacd|remux)$",
    )
});

fn is_year(t: &str) -> bool {
    t.len() == 4 && (t.starts_with("19") || t.starts_with("20")) && t.chars().all(|c| c.is_ascii_digit())
}

/// Scene-style "Artist_Name-Album_Title-(CAT01)-WEB-2019-GROUP" → "Artist Name - Album Title (2019)".
fn scene_name(s: &str) -> String {
    if s.chars().any(char::is_whitespace) || s.split('-').count() < 3 {
        return s.to_string();
    }
    let mut toks: Vec<String> = s.split('-').map(str::to_string).collect();
    if let Some(last) = toks.last() {
        let n = last.chars().count();
        if (2..=12).contains(&n)
            && last.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
            && last.chars().any(|c| c.is_ascii_uppercase())
        {
            toks.pop();
        }
    }
    let year = toks.iter().enumerate().position(|(i, t)| i > 0 && is_year(t));
    let y = year.map(|i| toks.remove(i));
    let keep: Vec<&String> = toks
        .iter()
        .enumerate()
        .filter(|(i, t)| *i == 0 || !(JUNK_TOKEN.is_match(t) || (t.starts_with('(') && t.ends_with(')'))))
        .map(|(_, t)| t)
        .collect();
    if keep.len() < 2 {
        return s.to_string();
    }
    let sp = |t: &str| t.replace(['_', '.'], " ").trim().to_string();
    let rest = keep[1..].iter().map(|t| sp(t)).collect::<Vec<_>>().join(" ");
    format!("{} - {rest}{}", sp(keep[0]), y.map(|y| format!(" ({y})")).unwrap_or_default())
}

static WWW: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\s*[\[(]?\s*www\.[^\s\])]+\s*[\])]?"));
static BRACES: LazyLock<Regex> = LazyLock::new(|| re(r"\s*\{[^}]*\}"));
static BRACKETED: LazyLock<Regex> = LazyLock::new(|| re(r"\s*[\[(]([^\])]*)[\])]"));
static TOKEN_SPLIT: LazyLock<Regex> = LazyLock::new(|| re(r"[\s,_+/|]+"));
static GROUP_SUFFIX: LazyLock<Regex> = LazyLock::new(|| re(r"(\S)-([A-Z0-9]{2,12})$"));
static TRAILING_DASH: LazyLock<Regex> = LazyLock::new(|| re(r"\s*[-–]\s*$"));
static SUBST_UNDERSCORE: LazyLock<Regex> = LazyLock::new(|| re(r"_(\s|$)"));

/// Underscores standing in for illegal characters ("Lofi_ Gravity Falls", "come from_") are dropped.
fn drop_subst(s: &str) -> String {
    clean_text(&SUBST_UNDERSCORE.replace_all(s, "$1"))
}

fn strip_folder_junk(name: &str) -> String {
    let mut s = scene_name(&clean_text(name));
    s = WWW.replace_all(&s, " ").into_owned();
    s = BRACES.replace_all(&s, " ").into_owned();
    s = BRACKETED
        .replace_all(&s, |c: &regex::Captures| {
            let toks: Vec<&str> = TOKEN_SPLIT.split(&c[1]).filter(|t| !t.is_empty()).collect();
            if !toks.is_empty() && toks.iter().all(|t| JUNK_TOKEN.is_match(t)) { " ".to_string() } else { c[0].to_string() }
        })
        .into_owned();
    s = clean_text(&s);
    s = if s.chars().any(char::is_whitespace) { drop_subst(&s) } else { s.replace('_', " ") };
    // "-GROUP" release-group suffix (the TS used a lookbehind for the non-space before it)
    let dashes = s.split('-').count();
    s = GROUP_SUFFIX
        .replace(
            &s,
            |c: &regex::Captures| {
                if c[2].chars().any(|x| x.is_ascii_uppercase()) && dashes > 2 { c[1].to_string() } else { c[0].to_string() }
            },
        )
        .into_owned();
    TRAILING_DASH.replace(&clean_text(&s), "").into_owned()
}

static GENERIC_FOLDER: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)^(?:music|my music|downloads?|desktop|documents|albums?|loose|singles|misc|various|new folder(?: \([0-9]+\))?|unknown|unsorted|incoming|import|rips?|mp3s?|flac|audio|songs|tracks|test-data|real|staging|inbox|tmp|temp)$",
    )
});

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FolderInfo {
    pub artist: Option<String>,
    pub album: Option<String>,
    pub year: Option<String>,
    pub strong: bool,
}

fn plausible_year(y: &str) -> bool {
    let n: i32 = y.parse().unwrap_or(0);
    let now =
        1970 + (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) / 31_556_952) as i32;
    n >= 1900 && n <= now + 1
}

const YEAR: &str = "((?:19|20)[0-9]{2})";
static FOLDER_TRIES: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    vec![
        re(&format!(r"^(.+?)\s+-\s+{YEAR}\s+-\s+(.+)$")),
        re(&format!(r"^(.+?)\s+-\s+(.+?)\s*[(\[]{YEAR}[)\]]$")),
        re(&format!(r"^[(\[]{YEAR}[)\]]\s*[-–.]?\s*(.+)$")),
        re(&format!(r"^{YEAR}\s+[-–]\s+(.+)$")),
        re(&format!(r"^(.+?)\s*[(\[]{YEAR}[)\]]$")),
    ]
});
static ARTIST_DASH: LazyLock<Regex> = LazyLock::new(|| re(r"^(.+?)\s+-\s+(.+)$"));

/// Parses an album folder name ("Artist - Album (Year)", "`[Year] Album`", …); the parent folder
/// is the fallback artist.
pub fn parse_album_folder(name: Option<&str>, parent: Option<&str>, known_artists: &[String]) -> FolderInfo {
    let par = parent.filter(|p| !GENERIC_FOLDER.is_match(&clean_text(p))).map(strip_folder_junk);
    let name = match name {
        Some(n) if !GENERIC_FOLDER.is_match(&clean_text(n)) => n,
        _ => return FolderInfo { artist: par, ..Default::default() },
    };
    let s = strip_folder_junk(name);
    for (k, r) in FOLDER_TRIES.iter().enumerate() {
        let Some(m) = r.captures(&s) else { continue };
        let g = |i: usize| m.get(i).map(|x| x.as_str().to_string());
        let info = match k {
            0 => FolderInfo { artist: g(1), year: g(2), album: g(3), strong: true },
            1 => FolderInfo { artist: g(1), album: g(2), year: g(3), strong: true },
            2 => FolderInfo { artist: par.clone(), year: g(1), album: g(2), strong: true },
            3 => FolderInfo { artist: par.clone(), year: g(1), album: g(2), strong: true },
            _ => FolderInfo { artist: par.clone(), album: g(1), year: g(2), strong: true },
        };
        if info.year.as_deref().is_some_and(|y| !plausible_year(y)) {
            continue;
        }
        return FolderInfo { artist: info.artist.map(|a| clean_text(&a)), album: info.album.map(|a| clean_text(&a)), ..info };
    }
    if let Some(m) = ARTIST_DASH.captures(&s) {
        let a = &m[1];
        let known: Vec<&str> =
            par.iter().map(String::as_str).chain(known_artists.iter().map(String::as_str)).filter(|k| !k.is_empty()).collect();
        if known.iter().any(|k| str_sim(k, a) >= 0.9) {
            return FolderInfo { artist: Some(clean_text(a)), album: Some(clean_text(&m[2])), year: None, strong: true };
        }
    }
    FolderInfo { artist: par, album: Some(s), year: None, strong: false }
}

// ---------- filename parsing ----------

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileParse {
    pub title: String,
    pub artist: Option<String>,
    pub tracknumber: Option<u32>,
    pub discnumber: Option<u32>,
    /// Parse shape, compared across the cluster for track-number plausibility.
    pub kind: String,
}

static DISC_TRACK: LazyLock<Regex> = LazyLock::new(|| re(r"^([0-9])[-.]([0-9]{2})(?:\s*[-–.)_]\s*|\s+)(.+)$"));
static NUM_REST: LazyLock<Regex> = LazyLock::new(|| re(r"^([0-9]{1,3})(\s*[-–.)_]\s*|\s+)(.+)$"));
static ARTIST_TITLE: LazyLock<Regex> = LazyLock::new(|| re(r"^(.+?)\s+[-–]\s+(.+)$"));

fn sep_kind(sep: &str) -> &'static str {
    if sep.contains(['-', '–']) {
        "dash"
    } else if sep.contains('.') {
        "dot"
    } else if sep.contains(')') {
        "paren"
    } else if sep.contains('_') {
        "us"
    } else {
        "space"
    }
}

/// Filename stem → title/artist/number candidates. `accept_artist` decides whether "X - Title"
/// names an artist.
pub fn parse_filename(stem: &str, accept_artist: &dyn Fn(&str) -> bool, numbers: bool) -> FileParse {
    let mut s = clean_text(stem);
    s = if s.chars().any(char::is_whitespace) { drop_subst(&s) } else { s.replace('_', " ").trim().to_string() };
    let split_artist = |rest: &str| -> (Option<String>, String) {
        if let Some(m) = ARTIST_TITLE.captures(rest)
            && accept_artist(&m[1])
        {
            return (Some(clean_text(&m[1])), m[2].to_string());
        }
        (None, rest.to_string())
    };
    // Known artist prefix wins over a leading number ("3 Doors Down - Kryptonite").
    if s.starts_with(|c: char| c.is_ascii_digit())
        && let Some(m) = ARTIST_TITLE.captures(&s)
        && accept_artist(&m[1])
    {
        return FileParse { artist: Some(clean_text(&m[1])), title: clean_text(&m[2]), kind: "artist".into(), ..Default::default() };
    }
    let plain = |rest: &str| {
        let (artist, title) = split_artist(rest);
        let kind = if artist.is_some() { "artist" } else { "plain" };
        FileParse { artist, title: clean_text(&title), kind: kind.into(), ..Default::default() }
    };
    if !numbers {
        return plain(&s);
    }
    if let Some(m) = DISC_TRACK.captures(&s) {
        let (artist, title) = split_artist(&m[3]);
        return FileParse {
            artist,
            title: clean_text(&title),
            discnumber: m[1].parse().ok(),
            tracknumber: m[2].parse().ok(),
            kind: "disc".into(),
        };
    }
    if let Some(m) = NUM_REST.captures(&s) {
        let (artist, title) = split_artist(&m[3]);
        return FileParse {
            artist,
            title: clean_text(&title),
            tracknumber: m[1].parse().ok(),
            discnumber: None,
            kind: format!("num:{}", sep_kind(&m[2])),
        };
    }
    plain(&s)
}

// ---------- clustering ----------

#[derive(Debug, Clone, Default, PartialEq)]
pub struct LooseFile {
    pub rel_path: String,
    pub tags: TrackTags,
    pub duration_ms: u64,
}

static DISC_DIR: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^(?:cd|dis[ck]|part)\s*0*([0-9]+)(?-u:\b)"));

struct PathParts {
    dirs: Vec<String>,
    file: String,
    stem: String,
}

fn split_path(rel: &str) -> PathParts {
    let mut parts: Vec<String> = rel.split(['\\', '/']).filter(|p| !p.is_empty()).map(str::to_string).collect();
    let file = parts.pop().unwrap_or_default();
    let stem = match file.rfind('.') {
        Some(d) if d > 0 => file[..d].to_string(),
        _ => file.clone(),
    };
    PathParts { dirs: parts, file, stem }
}

struct AlbumDir {
    key: String,
    dirs: Vec<String>,
    disc: Option<u32>,
}

/// Album folder (disc subfolders merged into their parent) and the disc number they imply.
fn album_dir(dirs: &[String]) -> AlbumDir {
    if let Some(last) = dirs.last()
        && dirs.len() > 1
        && let Some(m) = DISC_DIR.captures(&clean_text(last))
    {
        let parent = &dirs[..dirs.len() - 1];
        return AlbumDir { key: parent.join("/"), dirs: parent.to_vec(), disc: m[1].parse().ok() };
    }
    AlbumDir { key: dirs.join("/"), dirs: dirs.to_vec(), disc: None }
}

/// Insertion-ordered grouping (the TS used Maps).
fn group_by(keys: impl IntoIterator<Item = (String, usize)>) -> Vec<(String, Vec<usize>)> {
    let mut out: Vec<(String, Vec<usize>)> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    for (k, i) in keys {
        match at.get(&k) {
            Some(&g) => out[g].1.push(i),
            None => {
                at.insert(k.clone(), out.len());
                out.push((k, vec![i]));
            }
        }
    }
    out
}

/// Groups files by album folder; a folder is split by album tag only when ≥ 2 albums each have
/// ≥ 2 files.
pub fn cluster_files(files: &[(String, TrackTags)]) -> Vec<Vec<usize>> {
    let by_dir = group_by(files.iter().enumerate().map(|(i, (p, _))| (album_dir(&split_path(p).dirs).key, i)));
    let mut out = Vec::new();
    for (_, idx) in by_dir {
        let by_album = group_by(idx.iter().map(|&i| (match_key(&fix_mojibake(files[i].1.album.as_deref().unwrap_or(""))), i)));
        let big = by_album.iter().filter(|(k, v)| !k.is_empty() && v.len() >= 2).count();
        if big < 2 {
            out.push(idx);
            continue;
        }
        for (k, v) in by_album {
            if !k.is_empty() && v.len() >= 2 {
                out.push(v);
            } else {
                for i in v {
                    out.push(vec![i]);
                }
            }
        }
    }
    out
}

// ---------- inferLooseCluster ----------

const ID3V1_LEN: usize = 30;

fn untruncate(tag: Option<String>, candidate: Option<&str>) -> Option<String> {
    let (Some(t), Some(c)) = (tag.as_deref(), candidate) else { return tag };
    if c.is_empty() || t.encode_utf16().count() != ID3V1_LEN {
        return tag;
    }
    let a = match_key(t);
    let b = match_key(c);
    if b.len() > a.len() && b.starts_with(&a) { Some(c.to_string()) } else { tag }
}

/// Per-file best-guess tags for loose files: sanitized existing tags (mojibake, garbage, title
/// junk) with gaps filled from folder and filename patterns. Files are clustered with
/// [`cluster_files`].
pub fn infer_loose_cluster(files: &[LooseFile]) -> Vec<TrackTags> {
    let mut out: Vec<TrackTags> = files.iter().map(|f| sanitize_tags(&f.tags)).collect();
    let pairs: Vec<(String, TrackTags)> = files.iter().map(|f| (f.rel_path.clone(), f.tags.clone())).collect();
    for cluster in cluster_files(&pairs) {
        infer_cluster(files, &mut out, &cluster);
    }
    out
}

static PREFIX: LazyLock<Regex> = LazyLock::new(|| re(r"^(?:[0-9]{1,3}\s*[-–.)_]?\s*)?(.+?)\s+[-–]\s+.+$"));

/// Decides whether "X - Title" in a filename names an artist.
type Accept<'a> = Box<dyn Fn(&str) -> bool + 'a>;

fn infer_cluster(files: &[LooseFile], out: &mut [TrackTags], idx: &[usize]) {
    let paths: Vec<PathParts> = idx.iter().map(|&i| split_path(&files[i].rel_path)).collect();
    let ad = album_dir(&paths[0].dirs);
    let discs: Vec<Option<u32>> = paths.iter().map(|p| album_dir(&p.dirs).disc).collect();
    let tag_artists: Vec<String> =
        idx.iter().flat_map(|&i| [out[i].albumartist.clone(), out[i].artist.clone()]).flatten().filter(|s| !s.is_empty()).collect();
    let folder_name = ad.dirs.last().map(String::as_str);
    let parent_name = if ad.dirs.len() >= 2 { Some(ad.dirs[ad.dirs.len() - 2].as_str()) } else { None };
    let folder = parse_album_folder(folder_name, parent_name, &tag_artists);
    let in_folder = files.iter().filter(|f| album_dir(&split_path(&f.rel_path).dirs).key == ad.key).count();
    let multi_folder = idx.len() < in_folder;

    // Artist prefixes shared by ≥ 2 files of the cluster count as artists.
    let mut prefix_count: HashMap<String, usize> = HashMap::new();
    for p in &paths {
        if let Some(m) = PREFIX.captures(&clean_text(&p.stem)) {
            *prefix_count.entry(match_key(&m[1])).or_default() += 1;
        }
    }
    let known_for: Vec<Vec<String>> = idx
        .iter()
        .map(|&i| {
            let t = &out[i];
            folder
                .artist
                .iter()
                .chain(t.artist.iter())
                .chain(t.albumartist.iter())
                .chain(t.artists.iter().flatten())
                .filter(|s| !s.is_empty())
                .cloned()
                .collect()
        })
        .collect();
    let multi = idx.len() > 1;
    let accepts: Vec<Accept<'_>> = known_for
        .iter()
        .map(|known| {
            let pc = &prefix_count;
            Box::new(move |a: &str| {
                known.iter().any(|k| str_sim(k, a) >= 0.9) || (multi && pc.get(&match_key(a)).copied().unwrap_or(0) >= 2)
            }) as Box<dyn Fn(&str) -> bool>
        })
        .collect();
    let raw: Vec<FileParse> = (0..idx.len()).map(|n| parse_filename(&paths[n].stem, &*accepts[n], true)).collect();

    // Track-number plausibility: dominant parse shape ≥ 70 %, unique numbers within 1..N+2.
    let kinds = group_by(raw.iter().enumerate().filter(|(_, p)| p.tracknumber.is_some()).map(|(i, p)| (p.kind.clone(), i)));
    let (dom_kind, dom_count) =
        kinds.iter().fold((String::new(), 0usize), |best, (k, v)| if v.len() > best.1 { (k.clone(), v.len()) } else { best });
    let max_total = idx.iter().map(|&i| out[i].totaltracks.unwrap_or(0) as usize).max().unwrap_or(0).max(idx.len());
    let dom: Vec<usize> = (0..raw.len()).filter(|&n| raw[n].kind == dom_kind).collect();
    let dom_nums: Vec<String> =
        dom.iter().map(|&n| format!("{}:{}", raw[n].discnumber.or(discs[n]).unwrap_or(1), raw[n].tracknumber.unwrap_or(0))).collect();
    let unique = dom_nums.iter().collect::<std::collections::HashSet<_>>().len() == dom_nums.len();
    let cluster_ok = dom_count as f64 / idx.len() as f64 >= 0.7
        && unique
        && dom.iter().all(|&n| raw[n].tracknumber.is_some_and(|t| t >= 1 && t as usize <= max_total + 2));
    // A rejected number belongs to the title ("99 Problems", "22", "1979").
    let parses: Vec<FileParse> = raw
        .iter()
        .enumerate()
        .map(|(n, p)| {
            if p.tracknumber.is_none() || (cluster_ok && p.kind == dom_kind) || files[idx[n]].tags.tracknumber == p.tracknumber {
                p.clone()
            } else {
                parse_filename(&paths[n].stem, &*accepts[n], false)
            }
        })
        .collect();

    // Cluster consensus album / albumartist / date (only when the cluster agrees).
    let albums: std::collections::HashSet<String> =
        idx.iter().map(|&i| match_key(out[i].album.as_deref().unwrap_or(""))).filter(|k| !k.is_empty()).collect();
    let consensus_album = if albums.len() == 1 { idx.iter().find_map(|&i| out[i].album.clone()) } else { None };
    let consensus_aa = consensus_album.as_ref().and_then(|_| idx.iter().find_map(|&i| out[i].albumartist.clone()));
    let consensus_date = consensus_album.as_ref().and_then(|_| idx.iter().find_map(|&i| out[i].date.clone()));
    let artist_match = folder.artist.as_deref().is_some_and(|fa| !fa.is_empty() && tag_artists.iter().any(|a| str_sim(a, fa) >= 0.9));
    let use_folder =
        !multi_folder && folder.album.as_deref().is_some_and(|a| !a.is_empty()) && (folder.strong || idx.len() >= 2 || artist_match);

    for (n, &i) in idx.iter().enumerate() {
        let p = &parses[n];
        let t = &mut out[i];
        let file_name = &paths[n].file;
        let parsed = clean_title(&p.title);
        // A title that is just the filename (with extension, or with a number/artist prefix) is garbage.
        if let Some(title) = t.title.as_deref() {
            let k = match_key(title);
            if k == match_key(file_name) || (k == match_key(&paths[n].stem) && p.kind != "plain") {
                t.title = None;
            }
        }
        t.title = untruncate(t.title.take(), Some(&parsed.title));
        if t.title.is_none() && !parsed.title.is_empty() {
            t.title = Some(parsed.title.clone());
            if parsed.explicit {
                t.explicit = Some(true);
            }
        }
        if t.artist.is_none() {
            t.artist = p.artist.clone().or_else(|| t.albumartist.clone()).or_else(|| if use_folder { folder.artist.clone() } else { None });
        }
        if t.album.is_none() {
            t.album = consensus_album.clone().or_else(|| if use_folder { folder.album.clone() } else { None });
        } else if use_folder {
            t.album = untruncate(t.album.take(), folder.album.as_deref());
        }
        if t.albumartist.is_none() && t.album.is_some() {
            t.albumartist = consensus_aa.clone().or_else(|| if use_folder { folder.artist.clone() } else { None });
        }
        if t.date.is_none() {
            t.date = consensus_date.clone().or_else(|| if use_folder { folder.year.clone() } else { None });
        }
        if t.tracknumber.is_none() && p.tracknumber.is_some() {
            t.tracknumber = p.tracknumber;
        }
        if t.discnumber.is_none() {
            t.discnumber = discs[n].or(if t.tracknumber == p.tracknumber { p.discnumber } else { None });
        }
    }
}

#[cfg(test)]
mod tests {
    // Port of tests/unit/meta-heuristics.test.ts.
    use super::*;

    fn f(rel: &str, tags: TrackTags) -> LooseFile {
        LooseFile { rel_path: rel.into(), tags, duration_ms: 200_000 }
    }

    fn t() -> TrackTags {
        TrackTags::default()
    }

    #[test]
    fn clean_title_cases() {
        assert_eq!(
            clean_title("Toy Shop ((OMN Album Mix)) \u{1F174}"),
            CleanTitle { title: "Toy Shop ((OMN Album Mix))".into(), explicit: true }
        );
        let cases = [
            ("Song (Explicit)", "Song", true),
            ("Song [Explicit]", "Song", true),
            ("Song [E]", "Song", true),
            ("Song (Official Music Video)", "Song", false),
            ("Song (Official Video)", "Song", false),
            ("Song (Official Audio)", "Song", false),
            ("Song (Lyric Video)", "Song", false),
            ("Song [Lyrics]", "Song", false),
            ("Song (Visualizer)", "Song", false),
            ("Song (HQ)", "Song", false),
            ("Song (HD) [Free Download]", "Song", false),
            ("Never Gonna Give You Up [dQw4w9WgXcQ]", "Never Gonna Give You Up", false),
            ("SUBWAY SURFERS [TRAP REMIX]", "SUBWAY SURFERS [TRAP REMIX]", false),
            ("Thing [Remastered]", "Thing [Remastered]", false),
            ("Danger Close (feat. PrinceWhateverer & Namii)", "Danger Close (feat. PrinceWhateverer & Namii)", false),
            ("Exile Is A Habit (Original Acoustic Demo)", "Exile Is A Habit (Original Acoustic Demo)", false),
        ];
        for (input, title, explicit) in cases {
            assert_eq!(clean_title(input), CleanTitle { title: title.into(), explicit }, "{input}");
        }
    }

    #[test]
    fn mojibake() {
        assert_eq!(fix_mojibake("CafÃ© del Mar"), "Café del Mar");
        assert_eq!(fix_mojibake("Donâ€™t Stop"), "Don’t Stop");
        assert_eq!(fix_mojibake("BeyoncÃ© â€“ Halo"), "Beyoncé – Halo");
        assert_eq!(fix_mojibake("SENSACIÃ“N DE CALOR"), "SENSACIÓN DE CALOR");
        assert_eq!(fix_mojibake("ç‰›å°¾æ†²è¼”"), "牛尾憲輔");
        assert_eq!(fix_mojibake("CafÃƒÂ©"), "Café");
        for s in [
            "Café",
            "Ærøskøbing",
            "São Paulo",
            "ÀÉÎÕÜ",
            "牛尾憲輔",
            "María Escarmiento",
            "Ancient Artifact ARGÓS-CCCIII",
            "K² + Darius",
            "MEGA×5 ～ Ⅴᵗʰ Anniversary",
        ] {
            assert_eq!(fix_mojibake(s), s);
        }
    }

    #[test]
    fn garbage() {
        assert!(is_garbage_value("title", "Track 01"));
        assert!(is_garbage_value("title", "AudioTrack 05"));
        assert!(is_garbage_value("artist", "Unknown Artist"));
        assert!(is_garbage_value("album", "www.mp3-download.example"));
        assert!(is_garbage_value("artist", "https://foo.bandcamp.com"));
        assert!(!is_garbage_value("title", "22"));
        assert!(!is_garbage_value("title", "Track Star"));
        let s = sanitize_tags(&TrackTags {
            title: Some("Ã‰tÃ© (Official Video) \u{1F174}".into()),
            artist: Some("Unknown Artist".into()),
            album: Some("www.example.com".into()),
            genre: Some("Pop".into()),
            ..t()
        });
        assert_eq!(s, TrackTags { title: Some("Été".into()), explicit: Some(true), genre: Some("Pop".into()), ..t() });
    }

    #[test]
    fn album_folders() {
        type Case<'a> = (&'a str, Option<&'a str>, (&'a str, &'a str, Option<&'a str>));
        let cases: [Case; 12] = [
            ("Daft Punk - Random Access Memories (2013)", None, ("Daft Punk", "Random Access Memories", Some("2013"))),
            ("Daft Punk - 2013 - Random Access Memories", None, ("Daft Punk", "Random Access Memories", Some("2013"))),
            ("[2013] Random Access Memories", Some("Daft Punk"), ("Daft Punk", "Random Access Memories", Some("2013"))),
            ("(2013) Random Access Memories", Some("Daft Punk"), ("Daft Punk", "Random Access Memories", Some("2013"))),
            ("Random Access Memories (2013)", Some("Daft Punk"), ("Daft Punk", "Random Access Memories", Some("2013"))),
            ("Daft Punk - Random Access Memories (2013) [FLAC 24-96]", None, ("Daft Punk", "Random Access Memories", Some("2013"))),
            ("Random Access Memories (2013) [WEB] {88883716861}", Some("Daft Punk"), ("Daft Punk", "Random Access Memories", Some("2013"))),
            ("Random Access Memories [MP3 320] (2013)", Some("Daft Punk"), ("Daft Punk", "Random Access Memories", Some("2013"))),
            (
                "Random Access Memories (Vinyl) (2013) www.example.org",
                Some("Daft Punk"),
                ("Daft Punk", "Random Access Memories", Some("2013")),
            ),
            ("Daft_Punk-Random_Access_Memories-WEB-2013-GRP", None, ("Daft Punk", "Random Access Memories", Some("2013"))),
            ("Lofi_ Gravity Falls", Some("Brad Breeck"), ("Brad Breeck", "Lofi Gravity Falls", None)),
            ("Hi-Res Stuff (24bit) (Hi-Res)", Some("X"), ("X", "Hi-Res Stuff", None)),
        ];
        for (name, parent, (artist, album, year)) in cases {
            let got = parse_album_folder(Some(name), parent, &[]);
            assert_eq!(got.artist.as_deref(), Some(artist), "{name}: {got:?}");
            assert_eq!(got.album.as_deref(), Some(album), "{name}: {got:?}");
            if year.is_some() {
                assert_eq!(got.year.as_deref(), year, "{name}");
            }
        }
        let m = parse_album_folder(Some("M-Project - Singles"), Some("M-Project"), &[]);
        assert_eq!((m.artist.as_deref(), m.album.as_deref(), m.strong), (Some("M-Project"), Some("Singles"), true));
        let l = parse_album_folder(Some("Live - Throwing Copper"), Some("Music"), &[]);
        assert_eq!((l.album.as_deref(), l.strong), (Some("Live - Throwing Copper"), false));
        assert_eq!(parse_album_folder(Some("Downloads"), None, &[]), FolderInfo::default());
        assert_eq!(parse_album_folder(Some("loose"), Some("real"), &[]), FolderInfo::default());
    }

    #[test]
    fn filenames() {
        let no = |_: &str| false;
        let check = |stem: &str, disc: Option<u32>, track: Option<u32>, title: &str, kind: Option<&str>| {
            let p = parse_filename(stem, &no, true);
            assert_eq!((p.discnumber, p.tracknumber, p.title.as_str()), (disc, track, title), "{stem}: {p:?}");
            if let Some(k) = kind {
                assert_eq!(p.kind, k, "{stem}");
            }
        };
        check("1-03 Title", Some(1), Some(3), "Title", Some("disc"));
        check("2.05 - Title", Some(2), Some(5), "Title", None);
        check("03 Title", None, Some(3), "Title", Some("num:space"));
        check("03. Title", None, Some(3), "Title", Some("num:dot"));
        check("03 - Title", None, Some(3), "Title", Some("num:dash"));
        check("03_-_Some_Title", None, Some(3), "Some Title", None);
        check("1979", None, None, "1979", Some("plain"));
        check("22", None, None, "22", Some("plain"));
        check("Gideon Rises - End Credits", None, None, "Gideon Rises - End Credits", Some("plain"));
        let acc = |a: &str| a == "Daft Punk";
        let p = parse_filename("03 - Daft Punk - Giorgio by Moroder", &acc, true);
        assert_eq!(
            (p.tracknumber, p.artist.as_deref(), p.title.as_str(), p.kind.as_str()),
            (Some(3), Some("Daft Punk"), "Giorgio by Moroder", "num:dash")
        );
        let p = parse_filename("03 - Gideon Rises - End Credits", &acc, true);
        assert_eq!((p.tracknumber, p.title.as_str()), (Some(3), "Gideon Rises - End Credits"));
        let p = parse_filename("3 Doors Down - Kryptonite", &|a: &str| a == "3 Doors Down", true);
        assert_eq!((p.artist.as_deref(), p.title.as_str()), (Some("3 Doors Down"), "Kryptonite"));
    }

    #[test]
    fn clusters() {
        let al = |a: &str| TrackTags { album: Some(a.into()), ..t() };
        let files: Vec<(String, TrackTags)> = vec![
            ("A/Album/CD1/01 a.mp3".into(), t()),
            ("A/Album/CD2/01 b.mp3".into(), t()),
            ("A/Album/Disc 3/01 c.mp3".into(), t()),
            ("mix/x.mp3".into(), al("One")),
            ("mix/y.mp3".into(), al("One")),
            ("mix/z.mp3".into(), al("Two")),
            ("mix/w.mp3".into(), al("Two")),
            ("mix/v.mp3".into(), al("Three")),
            ("flat/p.mp3".into(), al("P")),
            ("flat/q.mp3".into(), al("P")),
            ("flat/r.mp3".into(), al("R")),
        ];
        assert_eq!(cluster_files(&files), vec![vec![0, 1, 2], vec![3, 4], vec![5, 6], vec![7], vec![8, 9, 10]]);
    }

    #[test]
    fn untagged_album_folder() {
        let files: Vec<LooseFile> =
            ["01 - Give Life Back to Music.flac", "02 - The Game of Love.flac", "03 - Giorgio by Moroder.flac", "04 - Within.flac"]
                .iter()
                .map(|n| f(&format!("Daft Punk - Random Access Memories (2013) [FLAC]/{n}"), t()))
                .collect();
        let out = infer_loose_cluster(&files);
        assert_eq!(
            out[2],
            TrackTags {
                title: Some("Giorgio by Moroder".into()),
                artist: Some("Daft Punk".into()),
                album: Some("Random Access Memories".into()),
                albumartist: Some("Daft Punk".into()),
                date: Some("2013".into()),
                tracknumber: Some(3),
                ..t()
            }
        );
    }

    #[test]
    fn shared_artist_prefixes() {
        let files: Vec<LooseFile> = ["01 - Various Guy - Alpha.mp3", "02 - Other Person - Beta.mp3", "03 - Various Guy - Gamma.mp3"]
            .iter()
            .map(|n| f(&format!("Comp (2001)/{n}"), t()))
            .collect();
        let out = infer_loose_cluster(&files);
        assert_eq!(
            (out[0].tracknumber, out[0].artist.as_deref(), out[0].title.as_deref(), out[0].album.as_deref(), out[0].date.as_deref()),
            (Some(1), Some("Various Guy"), Some("Alpha"), Some("Comp"), Some("2001"))
        );
        assert_eq!((out[1].tracknumber, out[1].title.as_deref()), (Some(2), Some("Other Person - Beta")));
    }

    #[test]
    fn numbers_in_titles() {
        let one = |name: &str| infer_loose_cluster(&[f(&format!("loose/{name}"), t())]).remove(0);
        assert_eq!(one("22.mp3"), TrackTags { title: Some("22".into()), ..t() });
        assert_eq!(one("1979.mp3"), TrackTags { title: Some("1979".into()), ..t() });
        assert_eq!(one("99 Problems.mp3"), TrackTags { title: Some("99 Problems".into()), ..t() });
        assert_eq!(one("01 Intro.mp3"), TrackTags { title: Some("Intro".into()), tracknumber: Some(1), ..t() });
    }

    #[test]
    fn rejects_implausible_numbering() {
        let files: Vec<LooseFile> =
            ["01 Alpha.mp3", "Beta.mp3", "Gamma.mp3", "10 Years.mp3"].iter().map(|n| f(&format!("Artist/Album/{n}"), t())).collect();
        let out = infer_loose_cluster(&files);
        let got: Vec<(Option<&str>, Option<u32>)> = out.iter().map(|t| (t.title.as_deref(), t.tracknumber)).collect();
        assert_eq!(got, vec![(Some("01 Alpha"), None), (Some("Beta"), None), (Some("Gamma"), None), (Some("10 Years"), None)]);
        let dup =
            infer_loose_cluster(&["01 A.mp3", "01 B.mp3", "02 C.mp3"].iter().map(|n| f(&format!("X/Y/{n}"), t())).collect::<Vec<_>>());
        assert_eq!(dup.iter().map(|t| t.tracknumber).collect::<Vec<_>>(), vec![None, None, None]);
    }

    #[test]
    fn tag_number_agrees() {
        let out = infer_loose_cluster(&[f("loose/07 Song.mp3", TrackTags { tracknumber: Some(7), ..t() }), f("loose/Other.mp3", t())]);
        assert_eq!((out[0].title.as_deref(), out[0].tracknumber), (Some("Song"), Some(7)));
    }

    #[test]
    fn filename_titles_replace_garbage() {
        let out = infer_loose_cluster(&[
            f(
                "Some Band/Some Record/01 - First.mp3",
                TrackTags { title: Some("Track 01".into()), artist: Some("Unknown Artist".into()), ..t() },
            ),
            f("Some Band/Some Record/02 - Second.mp3", TrackTags { title: Some("02 - Second".into()), ..t() }),
            f("Some Band/Some Record/03 - Third.mp3", TrackTags { title: Some("03 - Third.mp3".into()), ..t() }),
        ]);
        assert_eq!(out.iter().map(|t| t.title.as_deref()).collect::<Vec<_>>(), vec![Some("First"), Some("Second"), Some("Third")]);
        assert_eq!(
            (out[0].artist.as_deref(), out[0].album.as_deref(), out[0].albumartist.as_deref(), out[0].tracknumber),
            (Some("Some Band"), Some("Some Record"), Some("Some Band"), Some(1))
        );
    }

    #[test]
    fn keeps_good_tags() {
        let tags = TrackTags {
            title: Some("Toy Shop ((OMN Album Mix)) \u{1F174}".into()),
            artist: Some("Vau Boy".into()),
            album: Some("M-Project - Singles".into()),
            albumartist: Some("M-Project".into()),
            tracknumber: Some(14),
            ..t()
        };
        let got =
            infer_loose_cluster(&[f("albums/M-Project/M-Project - Singles/Toy Shop ((OMN Album Mix)) 🅴.mp3", tags.clone())]).remove(0);
        assert_eq!(got, TrackTags { title: Some("Toy Shop ((OMN Album Mix))".into()), explicit: Some(true), ..tags });
    }

    #[test]
    fn id3v1_truncation() {
        let long = "A Remarkably Long Song Title That Goes On";
        let got = infer_loose_cluster(&[f(&format!("loose/{long}.mp3"), TrackTags { title: Some(long[..30].into()), ..t() })]).remove(0);
        assert_eq!(got.title.as_deref(), Some(long));
    }

    #[test]
    fn cjk_and_mojibake() {
        let out = infer_loose_cluster(&[
            f("牛尾憲輔/CHAINSAW MAN THE MOVIE (2025)/01 Reze.flac", TrackTags { artist: Some("ç‰›å°¾æ†²è¼”".into()), ..t() }),
            f("牛尾憲輔/CHAINSAW MAN THE MOVIE (2025)/02 she is coming.flac", t()),
        ]);
        assert_eq!(
            (
                out[0].title.as_deref(),
                out[0].artist.as_deref(),
                out[0].album.as_deref(),
                out[0].albumartist.as_deref(),
                out[0].date.as_deref(),
                out[0].tracknumber
            ),
            (Some("Reze"), Some("牛尾憲輔"), Some("CHAINSAW MAN THE MOVIE"), Some("牛尾憲輔"), Some("2025"), Some(1))
        );
        assert_eq!(
            (out[1].title.as_deref(), out[1].artist.as_deref(), out[1].tracknumber),
            (Some("she is coming"), Some("牛尾憲輔"), Some(2))
        );
    }

    #[test]
    fn disc_numbering() {
        let a = infer_loose_cluster(
            &["1-01 A.mp3", "1-02 B.mp3", "2-01 C.mp3"].iter().map(|n| f(&format!("Art/Alb/{n}"), t())).collect::<Vec<_>>(),
        );
        assert_eq!(
            a.iter().map(|t| (t.discnumber, t.tracknumber, t.title.clone().unwrap())).collect::<Vec<_>>(),
            vec![(Some(1), Some(1), "A".into()), (Some(1), Some(2), "B".into()), (Some(2), Some(1), "C".to_string())]
        );
        let b = infer_loose_cluster(
            &["CD1/01 A.mp3", "CD1/02 B.mp3", "CD 2/01 C.mp3"].iter().map(|n| f(&format!("Art/Alb/{n}"), t())).collect::<Vec<_>>(),
        );
        assert_eq!(
            b.iter().map(|t| (t.discnumber, t.tracknumber, t.album.clone().unwrap())).collect::<Vec<_>>(),
            vec![(Some(1), Some(1), "Alb".into()), (Some(1), Some(2), "Alb".into()), (Some(2), Some(1), "Alb".to_string())]
        );
    }

    #[test]
    fn folder_artist_split() {
        let out = infer_loose_cluster(&[
            f("Fox Stevenson/Misc/Fox Stevenson - Curtain Call.mp3", t()),
            f("Fox Stevenson/Misc/Hardware Remove - Windows 7.mp3", t()),
        ]);
        assert_eq!((out[0].artist.as_deref(), out[0].title.as_deref()), (Some("Fox Stevenson"), Some("Curtain Call")));
        assert_eq!(out[1].title.as_deref(), Some("Hardware Remove - Windows 7"));
    }

    #[test]
    fn underscores() {
        let out =
            infer_loose_cluster(&[f("loose/Some_Song_Name.mp3", t()), f("loose/I Saw a Deer Today_ Aerial Faith Plate (4C).mp3", t())]);
        assert_eq!(out[0].title.as_deref(), Some("Some Song Name"));
        assert_eq!(out[1].title.as_deref(), Some("I Saw a Deer Today Aerial Faith Plate (4C)"));
    }
}
