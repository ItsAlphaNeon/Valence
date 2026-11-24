//! Pure parsers for Bandcamp pages and API responses (no I/O; fixture-tested). Field names follow
//! what Bandcamp serves today, as used by bandcampsync and batchcamp.

use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use valence_core::shared::sanitize::match_key;
use valence_import::source::{SourceError, SourceErrorKind};

use super::ipc::{BandcampItemType, TralbumType};

// ---------------------------------------------------------------- HTML helpers

fn named_entity(e: &str) -> Option<&'static str> {
    Some(match e {
        "quot" => "\"",
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "apos" => "'",
        "nbsp" => "\u{a0}",
        "ndash" => "–",
        "mdash" => "—",
        "lsquo" => "‘",
        "rsquo" => "’",
        "ldquo" => "“",
        "rdquo" => "”",
        "hellip" => "…",
        "copy" => "©",
        "reg" => "®",
        "trade" => "™",
        _ => return None,
    })
}

static ENTITY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"&(#[xX][0-9a-fA-F]+|#\d+|[a-zA-Z][a-zA-Z0-9]*);").expect("static regex"));

/// Decodes named (common) and numeric HTML entities in one pass, so `&amp;quot;` stays `&quot;`.
pub fn decode_entities(s: &str) -> String {
    ENTITY
        .replace_all(s, |c: &regex::Captures| {
            let e = &c[1];
            if let Some(num) = e.strip_prefix('#') {
                let cp =
                    if let Some(hex) = num.strip_prefix(['x', 'X']) { u32::from_str_radix(hex, 16).ok() } else { num.parse::<u32>().ok() };
                return match cp.filter(|cp| *cp > 0).and_then(char::from_u32) {
                    Some(ch) => ch.to_string(),
                    None => c[0].to_string(),
                };
            }
            named_entity(e).or_else(|| named_entity(&e.to_lowercase())).map(str::to_string).unwrap_or_else(|| c[0].to_string())
        })
        .into_owned()
}

#[derive(Debug, Clone, PartialEq)]
pub struct HtmlTag {
    pub name: String,
    pub attrs: HashMap<String, String>,
}

// Quoted attribute values may contain '>' so tags are matched attribute by attribute.
static TAG_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"<([a-zA-Z][\w:-]*)((?:\s+[^\s"'>/=]+(?:\s*=\s*(?:"[^"]*"|'[^']*'|[^\s"'=<>`]+))?)*)\s*/?>"#).expect("static regex")
});
static ATTR_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"([^\s"'>/=]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`]+)))?"#).expect("static regex"));

pub fn scan_tags(html: &str) -> impl Iterator<Item = HtmlTag> + '_ {
    TAG_RE.captures_iter(html).map(|m| {
        let mut attrs = HashMap::new();
        if let Some(src) = m.get(2) {
            for a in ATTR_RE.captures_iter(src.as_str()) {
                let key = a[1].to_lowercase();
                let v = a.get(2).or(a.get(3)).or(a.get(4)).map(|x| x.as_str()).unwrap_or("");
                attrs.entry(key).or_insert_with(|| decode_entities(v));
            }
        }
        HtmlTag { name: m[1].to_lowercase(), attrs }
    })
}

/// Decoded value of `attr` on the first element carrying it (optionally the element with `id`).
pub fn find_attr(html: &str, attr: &str, id: Option<&str>) -> Option<String> {
    let key = attr.to_lowercase();
    for t in scan_tags(html) {
        if let Some(id) = id
            && t.attrs.get("id").map(String::as_str) != Some(id)
        {
            continue;
        }
        if let Some(v) = t.attrs.get(&key) {
            return Some(v.clone());
        }
        if id.is_some() {
            return None;
        }
    }
    None
}

/// Parses a JSON data attribute (`data-blob`, `data-tralbum`, `data-embed`…); None if absent/invalid.
pub fn data_blob(html: &str, attr: &str, id: Option<&str>) -> Option<Value> {
    let raw = find_attr(html, attr, id).filter(|r| !r.is_empty())?;
    serde_json::from_str(&raw).ok()
}

static LD_JSON: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)<script\b[^>]*type\s*=\s*["']application/ld\+json["'][^>]*>(.*?)</script>"#).expect("static regex")
});

/// All `application/ld+json` blocks, flattened (a block may hold an array).
pub fn ld_json(html: &str) -> Vec<Value> {
    let mut out = Vec::new();
    for m in LD_JSON.captures_iter(html) {
        match serde_json::from_str::<Value>(m[1].trim()) {
            Ok(Value::Array(a)) => out.extend(a),
            Ok(v) => out.push(v),
            Err(_) => {}
        }
    }
    out
}

fn meta_content(html: &str, property: &str) -> Option<String> {
    scan_tags(html)
        .find(|t| {
            t.name == "meta"
                && (t.attrs.get("property").map(String::as_str) == Some(property)
                    || t.attrs.get("name").map(String::as_str) == Some(property))
        })
        .and_then(|t| t.attrs.get("content").cloned())
}

// ---------------------------------------------------------------- small coercions

/// Finite number from a number or a non-empty numeric string.
pub fn num(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) if !s.trim().is_empty() => valence_core::js::to_number(s).is_finite().then(|| valence_core::js::to_number(s)),
        _ => None,
    }
    .filter(|n| n.is_finite())
}

/// `num(v) || null`: zero counts as missing.
pub fn id_of(v: Option<&Value>) -> Option<i64> {
    num(v).filter(|n| *n != 0.0).map(|n| n as i64)
}

/// Trimmed non-empty string.
pub fn str_of(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        _ => None,
    }
}

fn month(m: &str) -> Option<u32> {
    let i =
        ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"].iter().position(|x| *x == m.to_lowercase())?;
    Some(i as u32 + 1)
}

static BC_DATE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:[A-Za-z]{3},?\s+)?(\d{1,2})\s+([A-Za-z]{3})[A-Za-z]*\.?\s+(\d{4})").expect("static regex"));
static ISO_DAY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\d{4})-(\d{2})-(\d{2})").expect("static regex"));

/// A JS `Date.parse` subset: RFC 3339, RFC 2822 and Bandcamp's "07 Jul 2023 01:34:59 GMT".
pub fn parse_date_ms(s: &str) -> Option<i64> {
    let s = s.trim();
    if let Ok(d) = chrono::DateTime::parse_from_rfc3339(s) {
        return Some(d.timestamp_millis());
    }
    if let Ok(d) = chrono::DateTime::parse_from_rfc2822(s) {
        return Some(d.timestamp_millis());
    }
    let no_zone = s.trim_end_matches(" GMT").trim_end_matches(" UTC");
    for f in ["%d %b %Y %H:%M:%S", "%a, %d %b %Y %H:%M:%S", "%Y-%m-%d %H:%M:%S", "%d %B %Y %H:%M:%S"] {
        if let Ok(d) = chrono::NaiveDateTime::parse_from_str(no_zone, f) {
            return Some(d.and_utc().timestamp_millis());
        }
    }
    chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok().and_then(|d| d.and_hms_opt(0, 0, 0)).map(|d| d.and_utc().timestamp_millis())
}

fn iso_from_ms(ms: i64) -> Option<String> {
    chrono::DateTime::from_timestamp_millis(ms).map(|d| d.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
}

/// Bandcamp dates ("22 Apr 2022 00:00:00 GMT", ISO…) → YYYY-MM-DD.
pub fn bc_date(v: Option<&Value>) -> Option<String> {
    let s = str_of(v)?;
    if let Some(m) = BC_DATE.captures(&s)
        && let Some(mo) = month(&m[2])
    {
        return Some(format!("{}-{:02}-{:02}", &m[3], mo, m[1].parse::<u32>().unwrap_or(1)));
    }
    if let Some(m) = ISO_DAY.captures(&s) {
        return Some(format!("{}-{}-{}", &m[1], &m[2], &m[3]));
    }
    parse_date_ms(&s).and_then(iso_from_ms).map(|i| i[..10].to_string())
}

/// A browser user agent minus `Electron/…` and app tokens, with Chrome's reduced version.
pub fn chrome_user_agent(ua: &str) -> String {
    static TOKENS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\([^)]*\)|\S+").expect("static regex"));
    static KEEP: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(Mozilla|AppleWebKit|Chrome|Safari|Mobile|Version)/").expect("static regex"));
    static CHROME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"Chrome/(\d+)[\d.]*").expect("static regex"));
    let kept: Vec<&str> = TOKENS.find_iter(ua).map(|m| m.as_str()).filter(|t| t.starts_with('(') || KEEP.is_match(t)).collect();
    CHROME.replace(&kept.join(" "), "Chrome/${1}.0.0.0").into_owned()
}

// ---------------------------------------------------------------- identity

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FanIdentity {
    pub fan_id: Option<i64>,
    pub username: Option<String>,
    /// Fan page URL, used as a last-resort fan_id source.
    pub fan_url: Option<String>,
    pub verified: Option<bool>,
}

/// fan_id from the homepage `#HomepageApp` blob, else `#pagedata` identities / fan_data (fan page).
pub fn parse_identity(html: &str) -> Option<FanIdentity> {
    let mut out = FanIdentity::default();
    let home = data_blob(html, "data-blob", Some("HomepageApp"));
    if let Some(hid) = home.as_ref().and_then(|h| h.pointer("/pageContext/identity")).filter(|v| v.is_object()) {
        out.fan_id = id_of(hid.get("fanId"));
        out.username =
            str_of(hid.get("username")).or_else(|| str_of(hid.get("fanUsername"))).or_else(|| str_of(hid.pointer("/fan/username")));
        out.fan_url = str_of(hid.get("fanUrl")).or_else(|| str_of(hid.pointer("/fan/url")));
        out.verified = hid.get("isFanVerified").and_then(Value::as_bool);
    }
    let page = data_blob(html, "data-blob", Some("pagedata"));
    if let Some(fan) = page.as_ref().and_then(|p| p.pointer("/identities/fan")).filter(|v| v.is_object()) {
        out.fan_id = out.fan_id.or_else(|| id_of(fan.get("id")));
        out.username = out.username.or_else(|| str_of(fan.get("username")));
        out.fan_url = out.fan_url.or_else(|| str_of(fan.get("url")));
        if out.verified.is_none() {
            out.verified = fan.get("verified").and_then(Value::as_bool);
        }
    }
    if let Some(fd) = page.as_ref().and_then(|p| p.get("fan_data")).filter(|v| v.is_object()) {
        out.fan_id = out.fan_id.or_else(|| id_of(fd.get("fan_id")));
        out.username = out.username.or_else(|| str_of(fd.get("username")));
    }
    (out.fan_id.is_some() || out.username.is_some() || out.fan_url.is_some()).then_some(out)
}

// ---------------------------------------------------------------- collection API

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BcTrack {
    pub track_id: i64,
    pub track_num: u32,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CollectionPage {
    pub items: Vec<Value>,
    pub redownload_urls: BTreeMap<String, String>,
    pub tracklists: Map<String, Value>,
    pub last_token: Option<String>,
    pub more_available: bool,
}

pub fn parse_collection_page(json: &Value) -> Result<CollectionPage, SourceError> {
    let parse = |m: String| SourceError::new(SourceErrorKind::Parse, m);
    let Value::Object(j) = json else { return Err(parse("Bandcamp collection response is not JSON".into())) };
    if j.get("error").is_some_and(|e| !matches!(e, Value::Null | Value::Bool(false))) {
        return Err(parse(format!("Bandcamp collection API: {}", str_of(j.get("error_message")).unwrap_or_else(|| "error".into()))));
    }
    let Some(Value::Array(items)) = j.get("items") else { return Err(parse("Bandcamp collection response has no items".into())) };
    let mut urls = BTreeMap::new();
    if let Some(Value::Object(m)) = j.get("redownload_urls") {
        for (k, v) in m {
            if let Value::String(s) = v
                && !s.is_empty()
            {
                urls.insert(k.clone(), s.clone());
            }
        }
    }
    Ok(CollectionPage {
        items: items.clone(),
        redownload_urls: urls,
        tracklists: j.get("tracklists").and_then(Value::as_object).cloned().unwrap_or_default(),
        last_token: str_of(j.get("last_token")),
        more_available: j.get("more_available").is_some_and(truthy),
    })
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

pub fn to_track(t: &Value, i: usize) -> Option<BcTrack> {
    let id = id_of(t.get("track_id").or_else(|| t.get("id")))?;
    Some(BcTrack {
        track_id: id,
        track_num: num(t.get("track_num").or_else(|| t.get("track_number"))).map(|n| n as u32).unwrap_or(i as u32 + 1),
        title: str_of(t.get("title")).unwrap_or_else(|| format!("Track {}", i + 1)),
        artist: str_of(t.get("artist")),
        duration_ms: (num(t.get("duration")).unwrap_or(0.0) * 1000.0).round().max(0.0) as u64,
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct BcCollectionItem {
    /// `${sale_item_type}${sale_item_id}`, the redownload_urls key.
    pub key: String,
    pub sale_item_type: String,
    pub sale_item_id: i64,
    pub item_id: i64,
    pub item_type: BandcampItemType,
    pub tralbum_type: TralbumType,
    pub tralbum_id: i64,
    pub title: String,
    pub artist: String,
    pub item_url: Option<String>,
    pub art_id: Option<i64>,
    pub redownload_url: Option<String>,
    pub hidden: bool,
    pub preorder: bool,
    pub physical_only: bool,
    pub downloadable: bool,
    pub purchased: Option<String>,
    pub track_count: Option<u32>,
    pub tracks: Option<Vec<BcTrack>>,
}

fn item_type_of(v: Option<&Value>) -> BandcampItemType {
    let s = match v {
        Some(Value::String(s)) => s.to_lowercase(),
        _ => String::new(),
    };
    match s.as_str() {
        "track" | "t" => BandcampItemType::Track,
        "package" | "p" => BandcampItemType::Package,
        _ => BandcampItemType::Album,
    }
}

fn type_letter(t: BandcampItemType) -> &'static str {
    match t {
        BandcampItemType::Album => "a",
        BandcampItemType::Track => "t",
        BandcampItemType::Package => "p",
    }
}

/// Normalizes one collection entry; None for entries without an id/title (e.g. subscriptions).
pub fn to_collection_item(
    raw: &Value,
    redownload_urls: &BTreeMap<String, String>,
    tracklists: &Map<String, Value>,
    hidden: bool,
) -> Option<BcCollectionItem> {
    let item_id = id_of(raw.get("item_id"))?;
    let title = str_of(raw.get("item_title")).or_else(|| str_of(raw.get("album_title")))?;
    let item_type = item_type_of(raw.get("item_type"));
    let sale_item_type = str_of(raw.get("sale_item_type")).unwrap_or_else(|| type_letter(item_type).into());
    let sale_item_id = num(raw.get("sale_item_id")).map(|n| n as i64).unwrap_or(item_id);
    let key = format!("{sale_item_type}{sale_item_id}");
    let tralbum_type = match str_of(raw.get("tralbum_type")) {
        Some(tt) => {
            if tt == "t" {
                TralbumType::Track
            } else {
                TralbumType::Album
            }
        }
        None if item_type == BandcampItemType::Track => TralbumType::Track,
        None => TralbumType::Album,
    };
    let tralbum_id = num(raw.get("tralbum_id"))
        .map(|n| n as i64)
        .or_else(|| if item_type == BandcampItemType::Package { num(raw.get("album_id")).map(|n| n as i64) } else { None })
        .unwrap_or(item_id);
    let redownload_url = redownload_urls.get(&key).cloned();
    let preorder = raw.get("is_preorder").is_some_and(truthy);
    let t_letter = if tralbum_type == TralbumType::Track { "t" } else { "a" };
    let raw_tracks =
        tracklists.get(&format!("{}{item_id}", type_letter(item_type))).or_else(|| tracklists.get(&format!("{t_letter}{tralbum_id}")));
    let tracks: Option<Vec<BcTrack>> =
        raw_tracks.and_then(Value::as_array).map(|a| a.iter().enumerate().filter_map(|(i, t)| to_track(t, i)).collect());
    let purchased = str_of(raw.get("purchased")).and_then(|s| parse_date_ms(&s)).and_then(iso_from_ms);
    let track_count = tracks
        .as_ref()
        .map(|t| t.len() as u32)
        .filter(|n| *n != 0)
        .or_else(|| num(raw.get("num_streamable_tracks")).map(|n| n as u32).filter(|n| *n != 0));
    Some(BcCollectionItem {
        key,
        sale_item_type,
        sale_item_id,
        item_id,
        item_type,
        tralbum_type,
        tralbum_id,
        title,
        artist: str_of(raw.get("band_name")).or_else(|| str_of(raw.get("artist"))).unwrap_or_else(|| "Unknown Artist".into()),
        item_url: str_of(raw.get("item_url")),
        art_id: id_of(raw.get("item_art_id").or_else(|| raw.pointer("/item_art/art_id"))),
        physical_only: item_type == BandcampItemType::Package && redownload_url.is_none(),
        downloadable: redownload_url.is_some() && !preorder,
        redownload_url,
        hidden: hidden || raw.get("hidden").is_some_and(truthy),
        preorder,
        purchased,
        track_count,
        tracks: tracks.filter(|t| !t.is_empty()),
    })
}

// ---------------------------------------------------------------- download page

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BcDownload {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_mb: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BcDigitalItem {
    pub sale_id: Option<i64>,
    pub item_id: i64,
    /// 'a' | 't' | 'p'
    pub item_type: String,
    pub tralbum_type: TralbumType,
    pub tralbum_id: Option<i64>,
    pub title: String,
    pub artist: String,
    pub art_id: Option<i64>,
    pub page_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_date: Option<String>,
    pub preorder: bool,
    #[serde(skip_serializing)]
    pub downloads: BTreeMap<String, BcDownload>,
    #[serde(skip_serializing)]
    pub flac_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DownloadPage {
    pub items: Vec<BcDigitalItem>,
    pub fan_verified: Option<bool>,
    /// Bandcamp wants the fan to re-confirm their email before downloads work.
    pub email_reauth: bool,
}

static REAUTH_CLASS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(^|\s)email-reauth-error(\s|$)").expect("static regex"));
static DISPLAY_NONE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)display\s*:\s*none").expect("static regex"));

/// `#pagedata` of a redownload page → digital items with their per-format URLs; None if no pagedata.
pub fn parse_download_page(html: &str) -> Option<DownloadPage> {
    let page = data_blob(html, "data-blob", Some("pagedata")).filter(Value::is_object)?;
    let list = page
        .get("digital_items")
        .and_then(Value::as_array)
        .or_else(|| page.get("download_items").and_then(Value::as_array))
        .cloned()
        .unwrap_or_default();
    let mut items = Vec::new();
    for d in &list {
        let Some(item_id) = id_of(d.get("item_id")) else { continue };
        let mut downloads = BTreeMap::new();
        if let Some(Value::Object(m)) = d.get("downloads") {
            for (enc, v) in m {
                if let Some(Value::String(url)) = v.get("url") {
                    downloads.insert(enc.clone(), BcDownload { url: url.clone(), size_mb: str_of(v.get("size_mb")) });
                }
            }
        }
        let dt = str_of(d.get("download_type")).or_else(|| str_of(d.get("item_type")));
        items.push(BcDigitalItem {
            sale_id: num(d.get("sale_id")).map(|n| n as i64),
            item_id,
            item_type: str_of(d.get("item_type")).unwrap_or_else(|| "a".into()),
            tralbum_type: if dt.as_deref() == Some("t") { TralbumType::Track } else { TralbumType::Album },
            tralbum_id: num(d.get("tralbum_id").or_else(|| d.get("download_id"))).map(|n| n as i64),
            title: str_of(d.get("title")).unwrap_or_default(),
            artist: str_of(d.get("artist")).or_else(|| str_of(d.get("band_name"))).unwrap_or_default(),
            art_id: id_of(d.get("art_id")),
            page_url: str_of(d.get("page_url")),
            release_date: bc_date(d.get("release_date").or_else(|| d.get("package_release_date"))),
            preorder: d.get("is_preorder").is_some_and(truthy),
            flac_url: downloads.get("flac").map(|x| x.url.clone()),
            downloads,
        });
    }
    // The live page always renders this block and toggles it client-side (`data-bind="visible: …"`),
    // so its presence only means a reauth when no item offers a download either.
    let mut email_reauth = false;
    for t in scan_tags(html) {
        if !REAUTH_CLASS.is_match(t.attrs.get("class").map(String::as_str).unwrap_or("")) {
            continue;
        }
        email_reauth = !DISPLAY_NONE.is_match(t.attrs.get("style").map(String::as_str).unwrap_or(""))
            && !items.iter().any(|d| !d.downloads.is_empty());
        break;
    }
    let fan_verified = page.pointer("/identities/fan/verified").and_then(Value::as_bool);
    Some(DownloadPage { items, fan_verified, email_reauth })
}

/// The digital item for a purchase: by sale id, then tralbum id, then the first with downloads.
pub fn pick_digital_item(page: &DownloadPage, sale_item_id: Option<i64>, tralbum_id: Option<i64>) -> Option<BcDigitalItem> {
    page.items
        .iter()
        .find(|d| sale_item_id.is_some_and(|s| s != 0 && d.sale_id == Some(s)))
        .or_else(|| page.items.iter().find(|d| tralbum_id.is_some_and(|t| t != 0 && d.tralbum_id == Some(t))))
        .or_else(|| page.items.iter().find(|d| !d.downloads.is_empty()))
        .or(page.items.first())
        .cloned()
}

// ---------------------------------------------------------------- statdownload

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatOutcome {
    Ok,
    Err,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatResult {
    pub result: StatOutcome,
    pub download_url: Option<String>,
    pub retry_url: Option<String>,
    pub error_type: Option<String>,
}

/// `/download/…` → `/statdownload/…` with cache-busting `.rand` and `.vrs=1`; None for others.
pub fn to_stat_url(download_url: &str, rand: f64) -> Option<String> {
    let mut u = url::Url::parse(download_url).ok()?;
    if !u.path().starts_with("/download/") {
        return None;
    }
    let path = u.path().replacen("/download/", "/statdownload/", 1);
    u.set_path(&path);
    let mut pairs: Vec<(String, String)> = u.query_pairs().into_owned().filter(|(k, _)| k != ".rand" && k != ".vrs").collect();
    pairs.push((".rand".into(), ((rand * 1e12).floor() as u64).to_string()));
    pairs.push((".vrs".into(), "1".into()));
    u.query_pairs_mut().clear().extend_pairs(pairs);
    Some(u.to_string())
}

static STAT_JSONP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"statResult\s*\(\s*(\{[\s\S]*\})\s*\)").expect("static regex"));
static ANY_OBJECT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\{[\s\S]*\})").expect("static regex"));

/// Parses the statdownload JSONP (`Downloads.statResult({...})`, or legacy `var _statDL_result = {...}`).
pub fn parse_stat_response(body: &str) -> Option<StatResult> {
    let text = STAT_JSONP.captures(body).or_else(|| ANY_OBJECT.captures(body))?.get(1)?.as_str().to_string();
    let obj: Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(_) => {
            // Legacy JS-object form: unquoted keys, single-quoted values.
            let pick = |k: &str| {
                Regex::new(&format!(r#"["']?{k}["']?\s*:\s*["']([^"']*)["']"#))
                    .ok()
                    .and_then(|re| re.captures(&text).map(|c| c[1].replace("\\/", "/")))
                    .map(Value::String)
                    .unwrap_or(Value::Null)
            };
            serde_json::json!({ "result": pick("result"), "download_url": pick("download_url"), "retry_url": pick("retry_url"), "errortype": pick("errortype") })
        }
    };
    let result = match obj.get("result")? {
        Value::Null => return None,
        Value::String(s) if s.is_empty() => return None,
        Value::String(s) => s.to_lowercase(),
        other => other.to_string().to_lowercase(),
    };
    Some(StatResult {
        result: match result.as_str() {
            "ok" => StatOutcome::Ok,
            "err" | "error" => StatOutcome::Err,
            _ => StatOutcome::Unknown,
        },
        download_url: str_of(obj.get("download_url")).or_else(|| str_of(obj.get("url"))),
        retry_url: str_of(obj.get("retry_url")),
        error_type: str_of(obj.get("errortype")),
    })
}

// ---------------------------------------------------------------- album / track page

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BcTralbum {
    pub id: i64,
    pub item_type: TralbumType,
    pub title: String,
    pub artist: String,
    pub art_id: Option<i64>,
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_date: Option<String>,
    pub preorder: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upc: Option<String>,
    pub tracks: Vec<BcTrack>,
    /// Name of the page owner (artist or label account).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub band_name: Option<String>,
    /// Set when the page belongs to a label rather than the release's artist.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Track pages: the album the track belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album_track_count: Option<u32>,
    pub tags: Vec<String>,
}

fn keywords_of(ld: &Value) -> Vec<String> {
    let list: Vec<String> = match ld.get("keywords") {
        Some(Value::Array(a)) => a.iter().map(|x| x.as_str().map(|s| s.trim().to_string()).unwrap_or_default()).collect(),
        Some(Value::String(s)) => s.split(',').map(|x| x.trim().to_string()).collect(),
        _ => Vec::new(),
    };
    list.into_iter().filter(|s| !s.is_empty()).collect()
}

static MUSIC_TYPE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"Music(Album|Recording)").expect("static regex"));
static TAG_LINK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"<a\b[^>]*class\s*=\s*"[^"]*\btag\b[^"]*"[^>]*>([^<]+)</a>"#).expect("static regex"));
static UPC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{8,14}$").expect("static regex"));

/// Album/track page: `data-tralbum` (+ `data-embed`, `data-band`, ld+json) → release metadata.
pub fn parse_tralbum(html: &str, page_url: Option<&str>) -> Option<BcTralbum> {
    let tr = data_blob(html, "data-tralbum", None).filter(Value::is_object)?;
    let embed = data_blob(html, "data-embed", None).unwrap_or(Value::Null);
    let band = data_blob(html, "data-band", None).unwrap_or(Value::Null);
    let ld = ld_json(html)
        .into_iter()
        .find(|x| {
            let t = match x.get("@type") {
                Some(Value::String(s)) => s.clone(),
                Some(v) => v.to_string(),
                None => String::new(),
            };
            MUSIC_TYPE.is_match(&t)
        })
        .unwrap_or(Value::Null);
    let cur = tr.get("current").cloned().unwrap_or(Value::Null);
    let id = id_of(tr.get("id").or_else(|| cur.get("id")))?;
    let type_str = str_of(tr.get("item_type")).or_else(|| str_of(cur.get("type"))).unwrap_or_default().to_lowercase();
    let item_type = if type_str.starts_with('t') { TralbumType::Track } else { TralbumType::Album };
    let artist = str_of(tr.get("artist"))
        .or_else(|| str_of(embed.get("artist")))
        .or_else(|| str_of(ld.pointer("/byArtist/name")))
        .unwrap_or_else(|| "Unknown Artist".into());
    let tracks: Vec<BcTrack> = tr
        .get("trackinfo")
        .and_then(Value::as_array)
        .map(|a| a.iter().enumerate().filter_map(|(i, t)| to_track(t, i)).collect())
        .unwrap_or_default();
    let band_name = str_of(band.get("name"))
        .or_else(|| str_of(ld.pointer("/publisher/name")))
        .or_else(|| meta_content(html, "og:site_name").filter(|s| !s.trim().is_empty()).map(|s| s.trim().to_string()));
    let bk = match_key(band_name.as_deref().unwrap_or(""));
    let ak = match_key(&artist);
    let is_label =
        band.get("is_label") == Some(&Value::Bool(true)) || (!bk.is_empty() && !ak.is_empty() && !ak.contains(&bk) && !bk.contains(&ak));
    let mut tags = keywords_of(&ld);
    if tags.is_empty() {
        for m in TAG_LINK.captures_iter(html) {
            tags.push(decode_entities(&m[1]).trim().to_string());
        }
    }
    let mut uniq: Vec<String> = Vec::new();
    for t in tags {
        if !uniq.contains(&t) {
            uniq.push(t);
        }
    }
    let upc = str_of(cur.get("upc")).filter(|u| UPC.is_match(u));
    let in_album = ld.get("inAlbum").cloned().unwrap_or(Value::Null);
    let is_track = item_type == TralbumType::Track;
    Some(BcTralbum {
        id,
        item_type,
        title: str_of(cur.get("title"))
            .or_else(|| str_of(embed.get("album_title")))
            .or_else(|| str_of(ld.get("name")))
            .unwrap_or_else(|| "Untitled".into()),
        artist,
        art_id: id_of(tr.get("art_id").or_else(|| cur.get("art_id")).or_else(|| embed.get("art_id"))),
        url: str_of(tr.get("url"))
            .or_else(|| str_of(embed.get("linkback")))
            .or_else(|| str_of(ld.get("@id")))
            .or_else(|| page_url.map(str::to_string)),
        release_date: bc_date(cur.get("release_date"))
            .or_else(|| bc_date(tr.get("album_release_date")))
            .or_else(|| bc_date(ld.get("datePublished"))),
        preorder: tr.get("is_preorder").is_some_and(truthy) || tr.get("album_is_preorder").is_some_and(truthy),
        upc,
        tracks,
        label: if is_label { band_name.clone() } else { None },
        band_name,
        album_title: if is_track { str_of(in_album.get("name")).or_else(|| str_of(embed.get("album_title"))) } else { None },
        album_track_count: if is_track { num(in_album.get("numTracks")).map(|n| n as u32) } else { None },
        tags: uniq,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bandcamp::testdata::{fixture, fixture_json, stat_jsonp};
    use serde_json::json;

    #[test]
    fn decodes_entities_in_one_pass() {
        assert_eq!(decode_entities("a &amp; b &lt;c&gt; &quot;d&quot; &#39;e&#39; &#x2019; &#8212;"), "a & b <c> \"d\" 'e' ’ —");
        assert_eq!(decode_entities("&amp;quot; stays &quot;"), "&quot; stays \"");
        assert_eq!(decode_entities("&bogus; &#0; &"), "&bogus; &#0; &");
    }

    #[test]
    fn reads_attributes_and_blobs() {
        let page = r#"<div class="x" data-vars="{&quot;x&quot;:&quot;a &gt; b&quot;}"></div><div id='pagedata' data-blob='{"ok":true}'>"#;
        assert_eq!(find_attr(page, "data-vars", None).as_deref(), Some(r#"{"x":"a > b"}"#));
        assert_eq!(data_blob(page, "data-vars", None), Some(json!({ "x": "a > b" })));
        assert_eq!(data_blob(page, "data-blob", Some("pagedata")), Some(json!({ "ok": true })));
        assert_eq!(data_blob(page, "data-blob", Some("missing")), None);
        assert_eq!(data_blob(r#"<div id="pagedata" data-blob="{nope"></div>"#, "data-blob", Some("pagedata")), None);
        let t = data_blob(&fixture("album-page.html"), "data-tralbum", None).unwrap();
        assert_eq!(t["trackinfo"][0]["title"], "Opening & \"Intro\"");
        assert_eq!(t["trackinfo"][1]["title"], "Café Noir");
    }

    #[test]
    fn fan_identity() {
        assert_eq!(
            parse_identity(&fixture("homepage.html")),
            Some(FanIdentity { fan_id: Some(5550001), username: Some("synthfan".into()), fan_url: None, verified: Some(true) })
        );
        let p = parse_identity(&fixture("homepage-pagedata.html")).unwrap();
        assert_eq!(
            (p.fan_id, p.username.as_deref(), p.fan_url.as_deref()),
            (Some(5550001), Some("synthfan"), Some("https://bandcamp.com/synthfan"))
        );
        let f = parse_identity(&fixture("fan-page.html")).unwrap();
        assert_eq!((f.fan_id, f.username.as_deref()), (Some(5550001), Some("synthfan")));
        assert_eq!(parse_identity(&fixture("homepage-logged-out.html")), None);
    }

    #[test]
    fn collection_pages_and_item_kinds() {
        let p1 = parse_collection_page(&fixture_json("collection-1.json")).unwrap();
        let p2 = parse_collection_page(&fixture_json("collection-2.json")).unwrap();
        assert!(p1.more_available);
        assert_eq!(p1.last_token.as_deref(), Some("1700000000:2002:t::"));
        let mut urls = p1.redownload_urls.clone();
        urls.extend(p2.redownload_urls.clone());
        let mut tl = p1.tracklists.clone();
        tl.extend(p2.tracklists.clone());
        let items: Vec<BcCollectionItem> =
            p1.items.iter().chain(&p2.items).map(|r| to_collection_item(r, &urls, &tl, false).unwrap()).collect();
        let by: HashMap<&str, &BcCollectionItem> = items.iter().map(|i| (i.key.as_str(), i)).collect();
        assert_eq!(items.iter().map(|i| i.key.as_str()).collect::<Vec<_>>(), vec!["a9001", "t9002", "p9003", "p9004", "a9005"]);
        let a = by["a9001"];
        assert_eq!(
            (a.item_type, a.tralbum_type, a.tralbum_id, a.downloadable, a.art_id, a.track_count),
            (BandcampItemType::Album, TralbumType::Album, 1001, true, Some(111), Some(3))
        );
        assert_eq!(a.tracks.as_ref().unwrap().iter().map(|t| t.track_id).collect::<Vec<_>>(), vec![7001, 7002, 7003]);
        assert!(a.redownload_url.as_ref().unwrap().contains("sitem_id=9001"));
        assert_eq!(a.purchased.as_deref(), Some("2023-07-07T01:34:59.000Z"));
        let t = by["t9002"];
        assert_eq!((t.item_type, t.tralbum_type, t.tralbum_id, t.downloadable), (BandcampItemType::Track, TralbumType::Track, 2002, true));
        let p = by["p9003"];
        assert_eq!((p.item_type, p.physical_only, p.downloadable, p.tralbum_id), (BandcampItemType::Package, true, false, 3100));
        let p4 = by["p9004"];
        assert_eq!((p4.physical_only, p4.downloadable, p4.tralbum_id, p4.track_count), (false, true, 4100, Some(2)));
        assert_eq!((by["a9005"].preorder, by["a9005"].downloadable), (true, false));
        assert!(parse_collection_page(&json!({ "error": true, "error_message": "No such fan" })).is_err());
        assert!(parse_collection_page(&json!("nope")).unwrap_err().message.contains("not JSON"));
    }

    #[test]
    fn download_pages() {
        let page = parse_download_page(&fixture("download-page.html")).unwrap();
        assert!(!page.email_reauth);
        assert_eq!(page.fan_verified, Some(true));
        assert_eq!(page.items.len(), 2);
        let d = pick_digital_item(&page, Some(9001), None).unwrap();
        assert_eq!((d.item_id, d.tralbum_id, d.tralbum_type), (1001, Some(1001), TralbumType::Album));
        assert_eq!(
            (d.title.as_str(), d.artist.as_str(), d.art_id, d.release_date.as_deref()),
            ("Synthetic Album", "Synth Artist", Some(111), Some("2023-09-05"))
        );
        assert_eq!(d.flac_url.as_deref(), Some("https://popplers5.bandcamp.com/download/album?enc=flac&id=1001&sig=abc&sitem_id=9001"));
        assert!(d.downloads.contains_key("mp3-320"));
        assert_eq!(pick_digital_item(&page, None, Some(1001)).unwrap().item_id, 1001);

        let pk = pick_digital_item(&parse_download_page(&fixture("download-page-package.html")).unwrap(), Some(9004), None).unwrap();
        assert_eq!((pk.item_type.as_str(), pk.item_id, pk.tralbum_id, pk.tralbum_type), ("p", 4004, Some(4100), TralbumType::Album));
        assert!(pk.flac_url.unwrap().contains("id=4100"));

        let re = parse_download_page(&fixture("download-reauth.html")).unwrap();
        assert!(re.email_reauth);
        assert_eq!(re.items[0].flac_url, None);

        let re_bound = Regex::new(r#"<div class="email-reauth-error"[^>]*>"#).unwrap();
        let html = re_bound
            .replace(&fixture("download-page.html"), r#"<div class="email-reauth-error" data-bind="visible: expiredError()">"#)
            .into_owned();
        assert!(html.contains(r#"data-bind="visible: expiredError()""#));
        let page = parse_download_page(&html).unwrap();
        assert!(!page.email_reauth);
        assert!(pick_digital_item(&page, Some(9001), None).unwrap().flac_url.unwrap().contains("enc=flac"));
        assert_eq!(parse_download_page("<html><body>Log in</body></html>"), None);
    }

    #[test]
    fn statdownload() {
        let url = "https://popplers5.bandcamp.com/download/album?enc=flac&id=1&sig=abc&sitem_id=2";
        let u = url::Url::parse(&to_stat_url(url, 0.5).unwrap()).unwrap();
        let q: HashMap<String, String> = u.query_pairs().into_owned().collect();
        assert_eq!(u.path(), "/statdownload/album");
        assert_eq!(q[".rand"], "500000000000");
        assert_eq!(q[".vrs"], "1");
        assert_eq!(q["sig"], "abc");
        assert_eq!(to_stat_url("https://p4.bcbits.com/stream/x", 0.5), None);
        assert_eq!(to_stat_url("not a url", 0.5), None);

        assert_eq!(
            parse_stat_response(&stat_jsonp(&json!({ "result": "ok", "download_url": "https://p4.bcbits.com/x" }))),
            Some(StatResult {
                result: StatOutcome::Ok,
                download_url: Some("https://p4.bcbits.com/x".into()),
                retry_url: None,
                error_type: None
            })
        );
        let r = parse_stat_response(&stat_jsonp(
            &json!({ "result": "err", "retry_url": "https://popplers5.bandcamp.com/download/album?x=1", "errortype": "NotReady" }),
        ))
        .unwrap();
        assert_eq!(
            (r.result, r.retry_url.as_deref(), r.error_type.as_deref()),
            (StatOutcome::Err, Some("https://popplers5.bandcamp.com/download/album?x=1"), Some("NotReady"))
        );
        let r = parse_stat_response(&stat_jsonp(&json!({ "result": "err", "errortype": "ExpirationError", "retry_url": "" }))).unwrap();
        assert_eq!((r.retry_url, r.error_type.as_deref()), (None, Some("ExpirationError")));
        assert_eq!(parse_stat_response("var _statDL_result = { result: 'ok'};").unwrap().result, StatOutcome::Ok);
        let r = parse_stat_response(r#"var _statDL_result = { result: 'ok', "download_url":"https:\/\/p4.bcbits.com\/y" };"#).unwrap();
        assert_eq!(r.download_url.as_deref(), Some("https://p4.bcbits.com/y"));
        assert_eq!(parse_stat_response("<html>oops</html>"), None);
    }

    #[test]
    fn album_and_track_pages() {
        let t = parse_tralbum(&fixture("album-page.html"), None).unwrap();
        assert_eq!(
            (t.id, t.item_type, t.title.as_str(), t.artist.as_str(), t.art_id),
            (1001, TralbumType::Album, "Synthetic Album", "Synth Artist", Some(111))
        );
        assert_eq!(t.release_date.as_deref(), Some("2023-09-05"));
        assert_eq!(t.upc.as_deref(), Some("0123456789012"));
        assert_eq!(t.band_name.as_deref(), Some("Synth Label"));
        assert_eq!(t.label.as_deref(), Some("Synth Label"));
        assert_eq!(t.url.as_deref(), Some("https://synthlabel.bandcamp.com/album/synthetic-album"));
        assert_eq!(t.tags, vec!["electronic", "ambient", "Berlin"]);
        assert!(!t.preorder);
        assert_eq!(
            t.tracks,
            vec![
                BcTrack { track_id: 7001, track_num: 1, title: "Opening & \"Intro\"".into(), artist: None, duration_ms: 2000 },
                BcTrack {
                    track_id: 7002, track_num: 2, title: "Café Noir".into(), artist: Some("Guest Singer".into()), duration_ms: 2000
                },
                BcTrack { track_id: 7003, track_num: 3, title: "Closing Theme".into(), artist: None, duration_ms: 2000 },
            ]
        );
        let tr = parse_tralbum(&fixture("track-page.html"), None).unwrap();
        assert_eq!(
            (tr.id, tr.item_type, tr.title.as_str(), tr.artist.as_str(), tr.label.clone()),
            (2002, TralbumType::Track, "Lone Track", "Other Band", None)
        );
        assert_eq!(tr.tags, vec!["rock", "indie"]);
        assert_eq!(tr.tracks, vec![BcTrack { track_id: 2002, track_num: 1, title: "Lone Track".into(), artist: None, duration_ms: 3500 }]);
        assert_eq!(parse_tralbum(&fixture("homepage.html"), None), None);
    }

    #[test]
    fn dates_and_user_agent() {
        let d = |s: &str| bc_date(Some(&json!(s)));
        assert_eq!(d("05 Sep 2023 00:00:00 GMT").as_deref(), Some("2023-09-05"));
        assert_eq!(d("Tue, 5 Sep 2023 10:00:00 GMT").as_deref(), Some("2023-09-05"));
        assert_eq!(d("2021-02-03T00:00:00Z").as_deref(), Some("2021-02-03"));
        assert_eq!(d(""), None);
        assert_eq!(bc_date(None), None);
        let ua = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) valence/0.1.0 Chrome/156.0.7712.31 Electron/45.2.1 Safari/537.36";
        assert_eq!(
            chrome_user_agent(ua),
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/156.0.0.0 Safari/537.36"
        );
    }
}
