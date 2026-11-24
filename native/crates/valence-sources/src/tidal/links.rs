//! Parses TIDAL web/app/share links (and bare ids) into `{ kind, id }`.

use std::sync::LazyLock;

use regex::Regex;

use super::ipc::{TidalLink, TidalLinkKind};

fn kind_of(s: &str) -> Option<TidalLinkKind> {
    Some(match s.to_lowercase().as_str() {
        "album" | "albums" => TidalLinkKind::Album,
        "track" | "tracks" => TidalLinkKind::Track,
        "playlist" | "playlists" => TidalLinkKind::Playlist,
        "artist" | "artists" => TidalLinkKind::Artist,
        "mix" | "mixes" => TidalLinkKind::Mix,
        "video" | "videos" => TidalLinkKind::Video,
        _ => return None,
    })
}

pub static UUID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$").expect("static regex"));
pub static NUMERIC_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{1,12}$").expect("static regex"));
static MIX_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[0-9a-z]{10,64}$").expect("static regex"));
static HOST_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:(?:www|listen|embed|desktop|play)\.)?tidal\.com$").expect("static regex"));
static SHORT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:tidal:)?(album|track|playlist|artist|mix|video)[:/]([^/?#\s]+)$").expect("static regex"));
static APP_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^tidal://(.+)$").expect("static regex"));
static SCHEME_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[a-z][a-z0-9+.-]*://").expect("static regex"));

fn valid_id(kind: TidalLinkKind, id: &str) -> bool {
    match kind {
        TidalLinkKind::Playlist => UUID_RE.is_match(id),
        TidalLinkKind::Mix => MIX_RE.is_match(id),
        _ => NUMERIC_RE.is_match(id),
    }
}

fn link(kind: TidalLinkKind, id: &str) -> TidalLink {
    TidalLink { kind, id: if kind == TidalLinkKind::Playlist { id.to_lowercase() } else { id.to_string() } }
}

/// Finds the deepest kind/id pair in path segments (e.g. album/1/track/2 → track 2).
fn from_segments(segments: &[String]) -> Option<TidalLink> {
    let mut found = None;
    for w in segments.windows(2) {
        if let Some(kind) = kind_of(&w[0])
            && valid_id(kind, &w[1])
        {
            found = Some(link(kind, &w[1]));
        }
    }
    found
}

/// Accepts tidal.com/browse/…, listen.tidal.com/…, tidal.com/{album|track}/…, share links (`?u`,
/// trailing `/u`), tidal:// app links, "album:123"-style shorthands, bare UUIDs (playlists) and
/// bare numeric ids (`bare_kind`, default album).
pub fn parse_tidal_link(input: &str, bare_kind: TidalLinkKind) -> Option<TidalLink> {
    let s = input.trim();
    if s.is_empty() {
        return None;
    }
    if UUID_RE.is_match(s) {
        return Some(link(TidalLinkKind::Playlist, s));
    }
    if NUMERIC_RE.is_match(s) {
        return Some(TidalLink { kind: bare_kind, id: s.to_string() });
    }
    if let Some(m) = SHORT_RE.captures(s) {
        let kind = kind_of(&m[1])?;
        return valid_id(kind, &m[2]).then(|| link(kind, &m[2]));
    }
    if let Some(m) = APP_RE.captures(s) {
        let path = m[1].split(['?', '#']).next().unwrap_or("");
        let segs: Vec<String> = path.split('/').filter(|p| !p.is_empty()).map(str::to_string).collect();
        return from_segments(&segs);
    }
    let full = if SCHEME_RE.is_match(s) { s.to_string() } else { format!("https://{s}") };
    let url = url::Url::parse(&full).ok()?;
    if !matches!(url.scheme(), "http" | "https") || !HOST_RE.is_match(url.host_str().unwrap_or("")) {
        return None;
    }
    let segs: Vec<String> = url
        .path()
        .split('/')
        .map(|p| percent_encoding::percent_decode_str(p).decode_utf8().map(|c| c.into_owned()).unwrap_or_else(|_| p.to_string()))
        .filter(|p| !p.is_empty())
        .collect();
    from_segments(&segs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use TidalLinkKind::*;

    const UUID: &str = "0f0b1c2d-3e4f-5a6b-7c8d-9e0fa1b2c3d4";

    #[test]
    fn parses_links() {
        let mix = "0123456789abcdef0123456789abcd";
        let cases: Vec<(String, TidalLinkKind, &str)> = vec![
            ("https://tidal.com/browse/album/12345".into(), Album, "12345"),
            ("https://tidal.com/browse/album/12345?u".into(), Album, "12345"),
            ("https://tidal.com/browse/track/67890/u".into(), Track, "67890"),
            ("https://tidal.com/browse/track/67890?u=1&utm_source=x".into(), Track, "67890"),
            ("http://www.tidal.com/browse/artist/7804#top".into(), Artist, "7804"),
            ("https://listen.tidal.com/album/12345".into(), Album, "12345"),
            ("https://listen.tidal.com/album/12345/track/67890".into(), Track, "67890"),
            ("https://listen.tidal.com/artist/7804/albums".into(), Artist, "7804"),
            ("https://tidal.com/album/12345".into(), Album, "12345"),
            ("https://tidal.com/track/67890/".into(), Track, "67890"),
            (format!("https://tidal.com/browse/playlist/{UUID}"), Playlist, UUID),
            (format!("https://listen.tidal.com/playlist/{}?u", UUID.to_uppercase()), Playlist, UUID),
            (format!("https://tidal.com/browse/mix/{mix}"), Mix, mix),
            ("https://embed.tidal.com/tracks/67890".into(), Track, "67890"),
            ("https://tidal.com/browse/video/555".into(), Video, "555"),
            ("tidal.com/browse/album/12345".into(), Album, "12345"),
            ("  https://tidal.com/browse/album/12345  ".into(), Album, "12345"),
            ("tidal://album/12345".into(), Album, "12345"),
            ("tidal:track:67890".into(), Track, "67890"),
            ("album:12345".into(), Album, "12345"),
            ("12345".into(), Album, "12345"),
            (UUID.into(), Playlist, UUID),
        ];
        for (input, kind, id) in cases {
            assert_eq!(parse_tidal_link(&input, Album), Some(TidalLink { kind, id: id.into() }), "{input}");
        }
        assert_eq!(parse_tidal_link("67890", Track), Some(TidalLink { kind: Track, id: "67890".into() }));
    }

    #[test]
    fn rejects_non_links() {
        for input in [
            "",
            "https://example.com/browse/album/12345",
            "https://bandcamp.com/album/123",
            "https://tidal.com/browse/album/not-a-number",
            "https://tidal.com/browse/playlist/12345",
            "https://tidal.com/browse",
            "https://link.tidal.com/AbCdE",
            "ftp://tidal.com/album/1",
            "hello world",
            "https://evil.tidal.com.example.net/album/1",
        ] {
            assert_eq!(parse_tidal_link(input, Album), None, "{input}");
        }
    }
}
