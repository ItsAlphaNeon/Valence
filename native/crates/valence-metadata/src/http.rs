//! HTTP plumbing (port of `http.ts` and `cache.ts`): a swappable transport, a TTL response
//! cache, and `fetch_json` with rate limiting and retry/backoff.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use parking_lot::Mutex;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::limiter::RateLimiter;
use crate::util::sha1_hex;

pub const DAY: u64 = 86_400;

#[derive(Debug, thiserror::Error)]
pub enum MetaError {
    #[error("HTTP {status} for {url}")]
    Http { status: u16, url: String },
    #[error("network: {0}")]
    Network(String),
    #[error("bad response from {url}: {msg}")]
    Parse { url: String, msg: String },
    #[error("cancelled")]
    Cancelled,
}

pub type Result<T> = std::result::Result<T, MetaError>;

/// Cooperative cancellation (the TS AbortSignal): checked before every request.
#[derive(Clone, Default, Debug)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

impl From<Arc<AtomicBool>> for Cancel {
    /// Shares another cancel flag (the import queue's).
    fn from(flag: Arc<AtomicBool>) -> Self {
        Cancel(flag)
    }
}

pub fn check(c: Option<&Cancel>) -> Result<()> {
    if c.is_some_and(Cancel::is_cancelled) { Err(MetaError::Cancelled) } else { Ok(()) }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
}

#[derive(Debug, Clone)]
pub struct HttpRequest {
    pub method: Method,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
}

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl HttpResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

/// Sends a request. Swapped for recorded responses in tests.
pub trait Transport: Send + Sync {
    fn send(&self, req: &HttpRequest) -> std::result::Result<HttpResponse, String>;
}

/// The real network.
pub struct ReqwestTransport {
    client: reqwest::blocking::Client,
}

impl Default for ReqwestTransport {
    fn default() -> Self {
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::blocking::Client::new());
        Self { client }
    }
}

impl Transport for ReqwestTransport {
    fn send(&self, req: &HttpRequest) -> std::result::Result<HttpResponse, String> {
        let mut b = match req.method {
            Method::Get => self.client.get(&req.url),
            Method::Post => self.client.post(&req.url),
        };
        for (k, v) in &req.headers {
            b = b.header(k, v);
        }
        if let Some(body) = &req.body {
            b = b.body(body.clone());
        }
        let res = b.send().map_err(|e| e.to_string())?;
        let status = res.status().as_u16();
        let headers = res.headers().iter().filter_map(|(k, v)| v.to_str().ok().map(|v| (k.to_string(), v.to_string()))).collect();
        let body = res.text().map_err(|e| e.to_string())?;
        Ok(HttpResponse { status, headers, body })
    }
}

/// Response cache with per-entry TTL.
pub trait HttpCache: Send + Sync {
    fn get(&self, key: &str) -> Option<String>;
    fn set(&self, key: &str, body: &str, ttl_sec: u64);
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

#[derive(Default)]
pub struct MemoryCache {
    map: Mutex<std::collections::HashMap<String, (String, u64)>>,
}

impl MemoryCache {
    pub fn new() -> Self {
        Self::default()
    }
}

impl HttpCache for MemoryCache {
    fn get(&self, key: &str) -> Option<String> {
        let mut m = self.map.lock();
        match m.get(key) {
            Some((_, exp)) if *exp < now_ms() => {
                m.remove(key);
                None
            }
            Some((body, _)) => Some(body.clone()),
            None => None,
        }
    }
    fn set(&self, key: &str, body: &str, ttl_sec: u64) {
        self.map.lock().insert(key.to_string(), (body.to_string(), now_ms() + ttl_sec * 1000));
    }
}

#[derive(Serialize, Deserialize)]
struct FileEntry {
    key: String,
    body: String,
    exp: u64,
}

/// One JSON file per entry, named sha1(key).json, holding { key, body, exp } — the same files
/// the Electron build wrote, so an existing cache keeps working.
pub struct FileCache {
    dir: PathBuf,
}

impl FileCache {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }
    fn file(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{}.json", sha1_hex(key)))
    }
}

impl HttpCache for FileCache {
    fn get(&self, key: &str) -> Option<String> {
        let text = std::fs::read_to_string(self.file(key)).ok()?;
        let e: FileEntry = serde_json::from_str(&text).ok()?;
        (e.key == key && e.exp >= now_ms()).then_some(e.body)
    }
    fn set(&self, key: &str, body: &str, ttl_sec: u64) {
        // best-effort
        let _ = std::fs::create_dir_all(&self.dir);
        let e = FileEntry { key: key.to_string(), body: body.to_string(), exp: now_ms() + ttl_sec * 1000 };
        if let Ok(text) = serde_json::to_string(&e) {
            let _ = std::fs::write(self.file(key), text);
        }
    }
}

/// What every request needs.
#[derive(Clone)]
pub struct HttpDeps {
    pub transport: Arc<dyn Transport>,
    pub cache: Option<Arc<dyn HttpCache>>,
}

pub struct GetOptions<'a> {
    pub limiter: &'a RateLimiter,
    pub headers: Vec<(String, String)>,
    pub ttl_sec: u64,
    pub not_found_ttl_sec: u64,
    pub method: Method,
    pub body: Option<String>,
    pub cache_key: Option<String>,
    pub retries: u32,
    pub cancel: Option<&'a Cancel>,
}

impl<'a> GetOptions<'a> {
    pub fn new(limiter: &'a RateLimiter) -> Self {
        Self {
            limiter,
            headers: Vec::new(),
            ttl_sec: 30 * DAY,
            not_found_ttl_sec: DAY,
            method: Method::Get,
            body: None,
            cache_key: None,
            retries: 3,
            cancel: None,
        }
    }
}

const RETRY_STATUS: [u16; 5] = [429, 500, 502, 503, 504];

fn retry_after(res: &HttpResponse, attempt: u32) -> Duration {
    let secs = res.header("retry-after").and_then(|h| h.trim().parse::<f64>().ok());
    match secs {
        Some(s) if s.is_finite() && s >= 0.0 => Duration::from_secs_f64((s * 1000.0).min(30_000.0) / 1000.0),
        _ => Duration::from_millis(1000 * 2u64.pow(attempt)),
    }
}

/// GET (or POST) JSON with cache, rate limiting and retry/backoff. 404 → None (cached briefly).
pub fn fetch_json<T: DeserializeOwned>(deps: &HttpDeps, url: &str, o: &GetOptions<'_>) -> Result<Option<T>> {
    let key = o.cache_key.clone().unwrap_or_else(|| url.to_string());
    let parse = |text: &str| -> Result<Option<T>> {
        let v: Option<T> = serde_json::from_str(text).map_err(|e| MetaError::Parse { url: url.to_string(), msg: e.to_string() })?;
        Ok(v)
    };
    if let Some(hit) = deps.cache.as_ref().and_then(|c| c.get(&key)) {
        return parse(&hit);
    }
    let req = HttpRequest { method: o.method, url: url.to_string(), headers: o.headers.clone(), body: o.body.clone() };
    let mut attempt = 0u32;
    loop {
        check(o.cancel)?;
        let res = match o.limiter.schedule(|| deps.transport.send(&req)) {
            Ok(r) => r,
            Err(e) => {
                if o.cancel.is_some_and(Cancel::is_cancelled) {
                    return Err(MetaError::Cancelled);
                }
                if attempt >= o.retries {
                    return Err(MetaError::Network(e));
                }
                tracing::warn!("metadata: network error, retrying {url}: {e}");
                std::thread::sleep(Duration::from_millis(1000 * 2u64.pow(attempt)));
                attempt += 1;
                continue;
            }
        };
        if RETRY_STATUS.contains(&res.status) && attempt < o.retries {
            let wait = retry_after(&res, attempt);
            tracing::warn!("metadata: HTTP {}, backing off {} ms: {url}", res.status, wait.as_millis());
            o.limiter.delay(wait);
            attempt += 1;
            continue;
        }
        if res.status == 404 {
            if let Some(c) = &deps.cache {
                c.set(&key, "null", o.not_found_ttl_sec);
            }
            return Ok(None);
        }
        if !(200..300).contains(&res.status) {
            return Err(MetaError::Http { status: res.status, url: url.to_string() });
        }
        let v = parse(&res.body)?;
        if let Some(c) = &deps.cache {
            c.set(&key, &res.body, o.ttl_sec);
        }
        return Ok(v);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;
    use std::time::Instant;

    struct Scripted<F: Fn(u32) -> HttpResponse + Send + Sync> {
        n: AtomicU32,
        f: F,
        times: Mutex<Vec<Instant>>,
    }
    impl<F: Fn(u32) -> HttpResponse + Send + Sync> Transport for Scripted<F> {
        fn send(&self, _: &HttpRequest) -> std::result::Result<HttpResponse, String> {
            self.times.lock().push(Instant::now());
            Ok((self.f)(self.n.fetch_add(1, Ordering::SeqCst) + 1))
        }
    }

    fn resp(status: u16, body: &str, headers: &[(&str, &str)]) -> HttpResponse {
        HttpResponse { status, body: body.into(), headers: headers.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect() }
    }

    #[test]
    fn retries_503_with_retry_after_then_caches() {
        let t = Arc::new(Scripted {
            n: AtomicU32::new(0),
            f: |n| if n < 3 { resp(503, "busy", &[("Retry-After", "0.1")]) } else { resp(200, r#"{"ok":1}"#, &[]) },
            times: Mutex::new(Vec::new()),
        });
        let deps = HttpDeps { transport: t.clone(), cache: Some(Arc::new(MemoryCache::new())) };
        let lim = RateLimiter::new(0, true);
        let t0 = Instant::now();
        let v: Option<serde_json::Value> = fetch_json(&deps, "https://musicbrainz.org/ws/2/x", &GetOptions::new(&lim)).unwrap();
        assert_eq!(v, Some(serde_json::json!({ "ok": 1 })));
        let times: Vec<u128> = t.times.lock().iter().map(|x| x.duration_since(t0).as_millis()).collect();
        assert_eq!(times.len(), 3);
        assert!(times[1] >= 95 && times[2] >= 195, "{times:?}");
        let again: Option<serde_json::Value> = fetch_json(&deps, "https://musicbrainz.org/ws/2/x", &GetOptions::new(&lim)).unwrap();
        assert_eq!(again, Some(serde_json::json!({ "ok": 1 })));
        assert_eq!(t.n.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn returns_none_on_404_and_caches_the_miss() {
        let t = Arc::new(Scripted { n: AtomicU32::new(0), f: |_| resp(404, "nope", &[]), times: Mutex::new(Vec::new()) });
        let deps = HttpDeps { transport: t.clone(), cache: Some(Arc::new(MemoryCache::new())) };
        let lim = RateLimiter::unlimited();
        let a: Option<serde_json::Value> = fetch_json(&deps, "u", &GetOptions::new(&lim)).unwrap();
        let b: Option<serde_json::Value> = fetch_json(&deps, "u", &GetOptions::new(&lim)).unwrap();
        assert!(a.is_none() && b.is_none());
        assert_eq!(t.n.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn file_cache_round_trips_and_expires() {
        let dir = tempfile::tempdir().unwrap();
        let c = FileCache::new(dir.path().join("mb"));
        assert!(c.get("k").is_none());
        c.set("k", "{\"a\":1}", 60);
        assert_eq!(c.get("k").as_deref(), Some("{\"a\":1}"));
        c.set("old", "x", 0);
        std::thread::sleep(Duration::from_millis(5));
        assert!(c.get("old").is_none());
    }

    #[test]
    fn cancel_stops_before_the_request() {
        let t = Arc::new(Scripted { n: AtomicU32::new(0), f: |_| resp(200, "1", &[]), times: Mutex::new(Vec::new()) });
        let deps = HttpDeps { transport: t.clone(), cache: None };
        let lim = RateLimiter::unlimited();
        let c = Cancel::new();
        c.cancel();
        let mut o = GetOptions::new(&lim);
        o.cancel = Some(&c);
        assert!(matches!(fetch_json::<serde_json::Value>(&deps, "u", &o), Err(MetaError::Cancelled)));
        assert_eq!(t.n.load(Ordering::SeqCst), 0);
    }
}
