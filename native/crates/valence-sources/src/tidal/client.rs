//! Authenticated TIDAL API client: adds auth/client headers and countryCode/locale, classifies
//! failures into source error kinds, refreshes once on token expiry, backs off on 429/5xx, and keeps
//! a short in-memory cache for browse calls.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use parking_lot::Mutex;
use serde::de::DeserializeOwned;
use serde_json::Value;
use valence_import::source::{CancelToken, SourceError, SourceErrorKind};

use super::config::TidalConfig;
use crate::clock::SharedClock;
use crate::http::{Http, Request, Response};

/// What the client needs from the auth layer ([`super::auth::TidalAuth`] in the app).
pub trait AuthProvider: Send + Sync {
    fn access_token(&self) -> Result<String, SourceError>;
    /// Returns the new access token.
    fn refresh(&self, stale: Option<&str>) -> Result<String, SourceError>;
    /// `(user id, country code)`
    fn session(&self) -> Option<(String, String)>;
}

impl AuthProvider for super::auth::TidalAuth {
    fn access_token(&self) -> Result<String, SourceError> {
        super::auth::TidalAuth::access_token(self)
    }
    fn refresh(&self, stale: Option<&str>) -> Result<String, SourceError> {
        super::auth::TidalAuth::refresh(self, stale).map(|t| t.access_token)
    }
    fn session(&self) -> Option<(String, String)> {
        super::auth::TidalAuth::session(self)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Classified {
    Expired(String),
    Retry { message: String, retry_after_ms: Option<u64> },
    Unavailable(String),
    Abuse(String),
}

impl Classified {
    pub fn name(&self) -> &'static str {
        match self {
            Classified::Expired(_) => "expired",
            Classified::Retry { .. } => "retry",
            Classified::Unavailable(_) => "unavailable",
            Classified::Abuse(_) => "abuse",
        }
    }
}

pub const MAX_TRIES: u32 = 4;
pub const MAX_RETRY_AFTER_MS: u64 = 120_000;
pub const CACHE_TTL_MS: u64 = 5 * 60_000;
const CACHE_MAX: usize = 300;

/// Retry-After as ms (delta-seconds or HTTP-date), capped at 120 s.
pub fn parse_retry_after(value: Option<&str>, now_ms: u64) -> Option<u64> {
    let v = value?.trim();
    if v.is_empty() {
        return None;
    }
    let ms: f64 = if v.chars().all(|c| c.is_ascii_digit() || c == '.') && v.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        v.parse::<f64>().ok()? * 1000.0
    } else {
        let at = chrono::DateTime::parse_from_rfc2822(v).ok()?.timestamp_millis();
        at as f64 - now_ms as f64
    };
    Some((ms.max(0.0) as u64).min(MAX_RETRY_AFTER_MS))
}

static UNAVAILABLE_RE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"not (?:be )?available|not ready for playback|not streamable").expect("static regex"));

fn js_string(v: &Value) -> Option<String> {
    match v {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        other => Some(other.to_string()),
    }
}

/// Maps a failed TIDAL response to what the client should do about it.
pub fn classify_error(status: u16, body: &str, retry_after: Option<&str>, now_ms: u64) -> Classified {
    let j: Value = serde_json::from_str(body).ok().filter(Value::is_object).unwrap_or(Value::Object(Default::default()));
    let sub =
        j.get("subStatus").or_else(|| j.get("sub_status")).and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok())).unwrap_or(0.0)
            as i64;
    let detail = j
        .get("userMessage")
        .and_then(js_string)
        .or_else(|| j.get("error_description").and_then(js_string))
        .or_else(|| j.pointer("/errors/0/detail").and_then(js_string))
        .or_else(|| j.get("error").and_then(js_string))
        .unwrap_or_else(|| body.to_string());
    let detail: String = detail.chars().take(300).collect();
    let message = format!(
        "TIDAL HTTP {status}{}: {}",
        if sub != 0 { format!("/{sub}") } else { String::new() },
        if detail.is_empty() { "no details" } else { &detail }
    );
    let text = format!("{detail} {body}").to_lowercase();

    if status == 404 {
        return Classified::Unavailable(message);
    }
    if status == 429 || status >= 500 {
        return Classified::Retry { message, retry_after_ms: parse_retry_after(retry_after, now_ms) };
    }
    if sub == 4005 || UNAVAILABLE_RE.is_match(&text) {
        return Classified::Unavailable(message);
    }
    if status == 401 || text.contains("token has expired") || (11000..=11999).contains(&sub) {
        return Classified::Expired(message);
    }
    // Anything else TIDAL forbids without a known reason is treated as an anti-abuse signal.
    if status == 403 {
        return Classified::Abuse(message);
    }
    Classified::Unavailable(message)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Base {
    #[default]
    V1,
    V2,
}

pub type Params<'a> = &'a [(&'a str, Option<String>)];

pub struct TidalClientDeps {
    pub cfg: TidalConfig,
    pub auth: Arc<dyn AuthProvider>,
    pub http: Http,
    pub clock: SharedClock,
    pub cache_ttl_ms: u64,
    /// Called once per abuse classification (e.g. to pause the download queue).
    pub on_abuse: Option<crate::context::MessageCallback>,
}

#[derive(Default)]
struct Cache {
    map: HashMap<String, (u64, Value)>,
    order: VecDeque<String>,
}

pub struct TidalClient {
    deps: TidalClientDeps,
    cache: Mutex<Cache>,
}

fn kind_err(kind: SourceErrorKind, m: impl Into<String>) -> SourceError {
    SourceError::new(kind, m)
}

impl TidalClient {
    pub fn new(deps: TidalClientDeps) -> Self {
        TidalClient { deps, cache: Mutex::new(Cache::default()) }
    }

    pub fn cfg(&self) -> &TidalConfig {
        &self.deps.cfg
    }

    pub fn url(&self, path: &str, params: Params<'_>, base: Base) -> String {
        let root = match base {
            Base::V2 => &self.deps.cfg.api_v2,
            Base::V1 => &self.deps.cfg.api_v1,
        };
        let mut q = url::form_urlencoded::Serializer::new(String::new());
        let mut has_country = false;
        let mut has_locale = false;
        for (k, v) in params {
            if let Some(v) = v {
                q.append_pair(k, v);
                has_country |= *k == "countryCode";
                has_locale |= *k == "locale";
            }
        }
        if !has_country {
            let cc = self.deps.auth.session().map(|s| s.1).filter(|c| !c.is_empty()).unwrap_or_else(|| "US".into());
            q.append_pair("countryCode", &cc);
        }
        if !has_locale {
            q.append_pair("locale", &self.deps.cfg.locale);
        }
        format!("{}/{}?{}", root.trim_end_matches('/'), path.trim_start_matches('/'), q.finish())
    }

    /// GET returning parsed JSON. `cache` uses the ~5 minute browse cache.
    pub fn get<T: DeserializeOwned>(
        &self,
        path: &str,
        params: Params<'_>,
        base: Base,
        cache: bool,
        cancel: &CancelToken,
    ) -> Result<T, SourceError> {
        let v = self.get_value(path, params, base, cache, cancel)?;
        serde_json::from_value(v).map_err(|e| kind_err(SourceErrorKind::Parse, format!("TIDAL returned invalid JSON for {path}: {e}")))
    }

    pub fn get_value(&self, path: &str, params: Params<'_>, base: Base, cache: bool, cancel: &CancelToken) -> Result<Value, SourceError> {
        let url = self.url(path, params, base);
        let ttl = if self.deps.cache_ttl_ms == 0 { CACHE_TTL_MS } else { self.deps.cache_ttl_ms };
        if cache
            && let Some((at, v)) = self.cache.lock().map.get(&url)
            && self.deps.clock.now_ms().saturating_sub(*at) < ttl
        {
            return Ok(v.clone());
        }
        let res = self.request(&url, cancel)?;
        let text = res.text().map_err(|e| kind_err(SourceErrorKind::Network, format!("TIDAL request failed: {e}")))?;
        let value: Value = serde_json::from_str(&text)
            .map_err(|e| kind_err(SourceErrorKind::Parse, format!("TIDAL returned invalid JSON for {path}: {e}")))?;
        if cache {
            let mut c = self.cache.lock();
            if c.map.len() >= CACHE_MAX
                && let Some(oldest) = c.order.pop_front()
            {
                c.map.remove(&oldest);
            }
            if c.map.insert(url.clone(), (self.deps.clock.now_ms(), value.clone())).is_none() {
                c.order.push_back(url);
            }
        }
        Ok(value)
    }

    pub fn clear_cache(&self) {
        let mut c = self.cache.lock();
        c.map.clear();
        c.order.clear();
    }

    fn backoff(&self, tries: u32, status: u16) -> u64 {
        let base = if status == 429 { 15_000.0 } else { 1_000.0 };
        let ms = base * 2f64.powi(tries as i32 - 1) * (1.0 + self.deps.clock.random() * 0.25);
        (ms as u64).min(MAX_RETRY_AFTER_MS)
    }

    /// Sends one logical GET, handling refresh-and-retry and backoff. Returns an ok response.
    pub fn request(&self, url: &str, cancel: &CancelToken) -> Result<Response, SourceError> {
        let cfg = &self.deps.cfg;
        let mut refreshed = false;
        let mut tries = 0;
        loop {
            cancel.check()?;
            let token = self.deps.auth.access_token()?;
            let req = Request::get(url)
                .header("accept", "application/json")
                .header("authorization", format!("Bearer {token}"))
                .header("x-tidal-client-version", cfg.client_version.clone())
                .header("User-Agent", cfg.user_agent.clone());
            let res = match self.deps.http.send(req) {
                Ok(r) => r,
                Err(e) => {
                    cancel.check()?;
                    tries += 1;
                    if tries >= MAX_TRIES {
                        return Err(kind_err(SourceErrorKind::Network, format!("TIDAL request failed: {e}")));
                    }
                    self.deps.clock.sleep(self.backoff(tries, 0), cancel)?;
                    continue;
                }
            };
            if res.ok() {
                return Ok(res);
            }
            let status = res.status;
            let retry_after = res.header("retry-after").map(str::to_string);
            let body = res.text().unwrap_or_default();
            match classify_error(status, &body, retry_after.as_deref(), self.deps.clock.now_ms()) {
                Classified::Expired(message) => {
                    if refreshed {
                        return Err(kind_err(SourceErrorKind::Auth, message));
                    }
                    refreshed = true;
                    if let Err(e) = self.deps.auth.refresh(Some(&token)) {
                        if matches!(e.kind, SourceErrorKind::Network | SourceErrorKind::RateLimit | SourceErrorKind::Cancelled) {
                            return Err(e);
                        }
                        return Err(kind_err(
                            SourceErrorKind::Auth,
                            format!("TIDAL session expired and could not be refreshed: {}", e.message),
                        ));
                    }
                }
                Classified::Retry { message, retry_after_ms } => {
                    tries += 1;
                    let wait = retry_after_ms.unwrap_or_else(|| self.backoff(tries, status)).min(MAX_RETRY_AFTER_MS);
                    if tries >= MAX_TRIES {
                        return Err(SourceError::rate_limit(message, Some(retry_after_ms.unwrap_or(60_000))));
                    }
                    self.deps.clock.sleep(wait, cancel)?;
                }
                Classified::Abuse(message) => {
                    if let Some(cb) = &self.deps.on_abuse {
                        cb(&message);
                    }
                    return Err(kind_err(SourceErrorKind::Abuse, message));
                }
                Classified::Unavailable(message) => return Err(kind_err(SourceErrorKind::Unavailable, message)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::manual::ManualClock;
    use crate::http::fake::{FakeHttp, json, with_headers};
    use serde_json::json;

    pub struct StaticAuth(pub String, pub String);
    impl AuthProvider for StaticAuth {
        fn access_token(&self) -> Result<String, SourceError> {
            Ok(self.0.clone())
        }
        fn refresh(&self, _stale: Option<&str>) -> Result<String, SourceError> {
            Ok(self.0.clone())
        }
        fn session(&self) -> Option<(String, String)> {
            Some(("42".into(), self.1.clone()))
        }
    }

    fn cfg() -> TidalConfig {
        TidalConfig { api_v1: "https://api.test/v1".into(), api_v2: "https://api.test/v2".into(), ..Default::default() }
    }

    fn client(http: Arc<FakeHttp>, clock: Arc<ManualClock>, on_abuse: Option<crate::context::MessageCallback>) -> TidalClient {
        TidalClient::new(TidalClientDeps {
            cfg: cfg(),
            auth: Arc::new(StaticAuth("abc".into(), "DE".into())),
            http,
            clock,
            cache_ttl_ms: 0,
            on_abuse,
        })
    }

    #[test]
    fn classifies_errors() {
        let b = |v: Value| v.to_string();
        let expired = json!({ "status": 401, "subStatus": 11003, "userMessage": "The token has expired. (Expired on time)" });
        let cases: Vec<(u16, String, &str)> = vec![
            (404, b(json!({ "status": 404, "subStatus": 2001, "userMessage": "Album not found" })), "unavailable"),
            (401, b(json!({ "status": 401, "subStatus": 4005, "userMessage": "Asset is not ready for playback" })), "unavailable"),
            (403, b(json!({ "status": 403, "userMessage": "This track is not available in your region" })), "unavailable"),
            (401, b(expired), "expired"),
            (401, String::new(), "expired"),
            (400, b(json!({ "status": 400, "subStatus": 11002, "userMessage": "Invalid token" })), "expired"),
            (403, b(json!({ "userMessage": "The token has expired." })), "expired"),
            (429, String::new(), "retry"),
            (500, "oops".into(), "retry"),
            (503, b(json!({ "userMessage": "Service not available" })), "retry"),
            (403, "Request blocked: abuse detected".into(), "abuse"),
            (403, b(json!({ "userMessage": "Your account has been suspended" })), "abuse"),
            (403, String::new(), "abuse"),
            (400, b(json!({ "userMessage": "Bad request" })), "unavailable"),
        ];
        for (status, body, kind) in cases {
            assert_eq!(classify_error(status, &body, None, 0).name(), kind, "HTTP {status} {body}");
        }
    }

    #[test]
    fn parses_retry_after() {
        assert_eq!(
            classify_error(429, "", Some("7"), 0),
            Classified::Retry { message: "TIDAL HTTP 429: no details".into(), retry_after_ms: Some(7000) }
        );
        assert_eq!(parse_retry_after(Some("999"), 0), Some(120_000));
        let now = chrono::DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z").unwrap().timestamp_millis() as u64;
        assert_eq!(parse_retry_after(Some("Thu, 01 Jan 2026 00:00:30 GMT"), now), Some(30_000));
        assert_eq!(parse_retry_after(Some("soon"), now), None);
        assert_eq!(parse_retry_after(None, now), None);
    }

    #[test]
    fn adds_auth_headers_country_and_locale() {
        let http = FakeHttp::one(|c| (c.path() == "/v1/albums/1").then(|| json(200, &json!({ "id": 1 }))));
        let c = client(http.clone(), ManualClock::new(0), None);
        let v: Value = c.get("albums/1", &[("limit", Some("5".into())), ("skip", None)], Base::V1, false, &CancelToken::new()).unwrap();
        assert_eq!(v, json!({ "id": 1 }));
        let call = &http.calls()[0];
        assert_eq!(call.header("authorization"), Some("Bearer abc"));
        assert_eq!(call.header("x-tidal-client-version"), Some(cfg().client_version.as_str()));
        assert!(call.header("user-agent").unwrap().contains("Android"));
        assert_eq!(call.query("countryCode").as_deref(), Some("DE"));
        assert_eq!(call.query("locale").as_deref(), Some("en_US"));
        assert_eq!(call.query("limit").as_deref(), Some("5"));
        assert_eq!(call.query("skip"), None);
    }

    #[test]
    fn caches_browse_calls_only_when_asked() {
        let http = FakeHttp::one(|c| (c.path() == "/v1/albums/1").then(|| json(200, &json!({ "id": 1 }))));
        let clock = ManualClock::new(1_000);
        let c = client(http.clone(), clock.clone(), None);
        let cancel = CancelToken::new();
        let get = |cache| c.get_value("albums/1", &[], Base::V1, cache, &cancel).unwrap();
        get(true);
        get(true);
        assert_eq!(http.count(), 1);
        get(false);
        assert_eq!(http.count(), 2);
        clock.advance(5 * 60_000 + 1);
        get(true);
        assert_eq!(http.count(), 3);
        c.clear_cache();
        get(true);
        assert_eq!(http.count(), 4);
    }

    #[test]
    fn backs_off_on_429_honouring_retry_after() {
        let n = Mutex::new(0);
        let http = FakeHttp::one(move |_| {
            let mut n = n.lock();
            *n += 1;
            Some(if *n == 1 { with_headers(429, &[("retry-after", "2")], "") } else { json(200, &json!({ "id": 1 })) })
        });
        let clock = ManualClock::new(0);
        let c = client(http, clock.clone(), None);
        let v = c.get_value("albums/1", &[], Base::V1, false, &CancelToken::new()).unwrap();
        assert_eq!(v, json!({ "id": 1 }));
        assert_eq!(clock.slept(), vec![2000]);
    }

    #[test]
    fn gives_up_after_four_tries_on_5xx() {
        let http = FakeHttp::one(|_| Some(with_headers(503, &[("retry-after", "600")], "down")));
        let clock = ManualClock::new(0);
        let c = client(http.clone(), clock.clone(), None);
        let e = c.get_value("albums/1", &[], Base::V1, false, &CancelToken::new()).unwrap_err();
        assert_eq!(e.kind, SourceErrorKind::RateLimit);
        assert_eq!(e.retry_after_ms, Some(120_000));
        assert_eq!(http.count(), 4);
        assert_eq!(clock.slept(), vec![120_000, 120_000, 120_000]);
    }

    #[test]
    fn retries_network_errors_then_reports_network() {
        let http = FakeHttp::new(vec![Box::new(|_| Some(Err("fetch failed".into())))]);
        let c = client(http.clone(), ManualClock::new(0), None);
        assert_eq!(c.get_value("albums/1", &[], Base::V1, false, &CancelToken::new()).unwrap_err().kind, SourceErrorKind::Network);
        assert_eq!(http.count(), 4);
    }

    #[test]
    fn maps_404_4005_and_403() {
        let hits = Arc::new(Mutex::new(0));
        let h = hits.clone();
        let http = FakeHttp::one(|c| {
            Some(if c.path().ends_with("/404") {
                json(404, &json!({ "status": 404 }))
            } else if c.path().ends_with("/4005") {
                json(401, &json!({ "status": 401, "subStatus": 4005, "userMessage": "Asset is not ready for playback" }))
            } else {
                with_headers(403, &[], "Forbidden")
            })
        });
        let c = client(http, ManualClock::new(0), Some(Arc::new(move |_| *h.lock() += 1)));
        let cancel = CancelToken::new();
        assert_eq!(c.get_value("x/404", &[], Base::V1, false, &cancel).unwrap_err().kind, SourceErrorKind::Unavailable);
        assert_eq!(c.get_value("x/4005", &[], Base::V1, false, &cancel).unwrap_err().kind, SourceErrorKind::Unavailable);
        assert_eq!(c.get_value("x/403", &[], Base::V1, false, &cancel).unwrap_err().kind, SourceErrorKind::Abuse);
        assert_eq!(*hits.lock(), 1);
    }

    #[test]
    fn reports_cancelled_when_already_cancelled() {
        let http = FakeHttp::one(|_| Some(json(200, &json!({}))));
        let c = client(http, ManualClock::new(0), None);
        let cancel = CancelToken::new();
        cancel.cancel();
        assert_eq!(c.get_value("albums/1", &[], Base::V1, false, &cancel).unwrap_err().kind, SourceErrorKind::Cancelled);
    }
}
