//! HTTP for the sources: a small blocking transport trait (the Electron build's injected `Transport`)
//! with streaming bodies, so tests can swap in canned responses and downloads never sit in memory.
//! [`ReqwestHttp`] is the real network, optionally with a cookie jar (Bandcamp).

use std::io::Read;
use std::sync::Arc;
use std::time::Duration;

use valence_import::source::{CancelToken, SourceError, SourceErrorKind};

/// Default whole-request timeout for API calls. Downloads pass a longer one.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
/// Timeout for file downloads (big FLAC zips over slow links).
pub const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(3 * 3600);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
}

#[derive(Debug, Clone)]
pub struct Request {
    pub method: Method,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub timeout: Duration,
}

impl Request {
    pub fn get(url: impl Into<String>) -> Self {
        Request { method: Method::Get, url: url.into(), headers: Vec::new(), body: None, timeout: DEFAULT_TIMEOUT }
    }
    pub fn post(url: impl Into<String>, body: impl Into<Vec<u8>>) -> Self {
        Request { method: Method::Post, url: url.into(), headers: Vec::new(), body: Some(body.into()), timeout: DEFAULT_TIMEOUT }
    }
    pub fn header(mut self, k: impl Into<String>, v: impl Into<String>) -> Self {
        self.headers.push((k.into(), v.into()));
        self
    }
    pub fn timeout(mut self, t: Duration) -> Self {
        self.timeout = t;
        self
    }
    /// Header value (case-insensitive name).
    pub fn header_value(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

/// A response whose body is read on demand.
pub struct Response {
    pub status: u16,
    /// Final URL after redirects.
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Box<dyn Read + Send>,
}

impl std::fmt::Debug for Response {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Response").field("status", &self.status).field("url", &self.url).finish()
    }
}

impl Response {
    pub fn new(status: u16, url: impl Into<String>, headers: Vec<(String, String)>, body: impl Into<Vec<u8>>) -> Self {
        Response { status, url: url.into(), headers, body: Box::new(std::io::Cursor::new(body.into())) }
    }
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
    pub fn content_length(&self) -> u64 {
        self.header("content-length").and_then(|v| v.trim().parse().ok()).unwrap_or(0)
    }
    pub fn bytes(mut self) -> std::io::Result<Vec<u8>> {
        let mut v = Vec::new();
        self.body.read_to_end(&mut v)?;
        Ok(v)
    }
    pub fn text(self) -> std::io::Result<String> {
        Ok(String::from_utf8_lossy(&self.bytes()?).into_owned())
    }
}

/// Sends one request. Errors are transport failures (DNS, TLS, reset); HTTP statuses come back as
/// responses.
pub trait HttpClient: Send + Sync {
    fn send(&self, req: Request) -> Result<Response, String>;
}

pub type Http = Arc<dyn HttpClient>;

/// The real network (reqwest, blocking).
pub struct ReqwestHttp {
    client: reqwest::blocking::Client,
}

impl ReqwestHttp {
    pub fn new() -> Self {
        Self::from_builder(Self::builder())
    }

    /// With a cookie jar every request reads and updates.
    pub fn with_cookies<C: reqwest::cookie::CookieStore + 'static>(jar: Arc<C>) -> Self {
        Self::from_builder(Self::builder().cookie_provider(jar))
    }

    fn builder() -> reqwest::blocking::ClientBuilder {
        reqwest::blocking::Client::builder().connect_timeout(Duration::from_secs(20)).timeout(DEFAULT_TIMEOUT)
    }

    fn from_builder(b: reqwest::blocking::ClientBuilder) -> Self {
        let client = b.build().unwrap_or_else(|_| reqwest::blocking::Client::new());
        ReqwestHttp { client }
    }
}

impl Default for ReqwestHttp {
    fn default() -> Self {
        Self::new()
    }
}

impl HttpClient for ReqwestHttp {
    fn send(&self, req: Request) -> Result<Response, String> {
        let mut b = match req.method {
            Method::Get => self.client.get(&req.url),
            Method::Post => self.client.post(&req.url),
        };
        for (k, v) in &req.headers {
            b = b.header(k.as_str(), v.as_str());
        }
        if let Some(body) = req.body {
            b = b.body(body);
        }
        b = b.timeout(req.timeout);
        let res = b.send().map_err(|e| error_chain(&e))?;
        let status = res.status().as_u16();
        let url = res.url().to_string();
        let headers = res.headers().iter().filter_map(|(k, v)| v.to_str().ok().map(|v| (k.to_string(), v.to_string()))).collect();
        Ok(Response { status, url, headers, body: Box::new(res) })
    }
}

fn error_chain(e: &dyn std::error::Error) -> String {
    let mut s = e.to_string();
    let mut src = e.source();
    while let Some(c) = src {
        let m = c.to_string();
        if !s.contains(&m) {
            s.push_str(": ");
            s.push_str(&m);
        }
        src = c.source();
    }
    s
}

/// Copies a response body into `out` in chunks, checking `cancel` between them and reporting
/// `(received, total)` (total 0 when unknown). Interrupted reads are network errors.
pub fn copy_body(
    res: Response,
    out: &mut dyn std::io::Write,
    cancel: &CancelToken,
    mut on_bytes: impl FnMut(u64, u64),
    what: &str,
) -> Result<u64, SourceError> {
    let total = res.content_length();
    let mut body = res.body;
    let mut buf = vec![0u8; 64 * 1024];
    let mut received = 0u64;
    loop {
        cancel.check()?;
        let n = match body.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(SourceError::new(SourceErrorKind::Network, format!("{what} interrupted: {e}"))),
        };
        out.write_all(&buf[..n]).map_err(|e| SourceError::new(SourceErrorKind::Network, format!("{what}: could not write: {e}")))?;
        received += n as u64;
        on_bytes(received, total);
    }
    Ok(received)
}

/// `application/x-www-form-urlencoded` body / query string from pairs.
pub fn form_encode(pairs: &[(&str, &str)]) -> String {
    let mut s = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        s.append_pair(k, v);
    }
    s.finish()
}

/// Path of a URL for error messages (empty when it doesn't parse).
pub fn url_path(u: &str) -> String {
    url::Url::parse(u).map(|u| u.path().to_string()).unwrap_or_default()
}

/// Host of a URL for error messages.
pub fn url_host(u: &str) -> String {
    url::Url::parse(u).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default()
}

#[cfg(test)]
pub mod fake {
    //! A recording fake transport for tests: routes are tried in order; unmatched calls answer 599.

    use super::*;
    use parking_lot::Mutex;

    #[derive(Debug, Clone)]
    pub struct Call {
        pub method: Method,
        pub url: url::Url,
        pub headers: Vec<(String, String)>,
        pub body: String,
    }

    impl Call {
        pub fn header(&self, name: &str) -> Option<&str> {
            self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
        }
        pub fn query(&self, name: &str) -> Option<String> {
            self.url.query_pairs().find(|(k, _)| k == name).map(|(_, v)| v.into_owned())
        }
        pub fn path(&self) -> &str {
            self.url.path()
        }
    }

    pub type Route = Box<dyn Fn(&Call) -> Option<Result<Response, String>> + Send + Sync>;

    pub struct FakeHttp {
        routes: Vec<Route>,
        pub calls: Mutex<Vec<Call>>,
    }

    impl FakeHttp {
        pub fn new(routes: Vec<Route>) -> Arc<Self> {
            Arc::new(FakeHttp { routes, calls: Mutex::new(Vec::new()) })
        }
        pub fn one(route: impl Fn(&Call) -> Option<Response> + Send + Sync + 'static) -> Arc<Self> {
            Self::new(vec![Box::new(move |c| route(c).map(Ok))])
        }
        pub fn calls(&self) -> Vec<Call> {
            self.calls.lock().clone()
        }
        pub fn count(&self) -> usize {
            self.calls.lock().len()
        }
    }

    impl HttpClient for FakeHttp {
        fn send(&self, req: Request) -> Result<Response, String> {
            let call = Call {
                method: req.method,
                url: url::Url::parse(&req.url).map_err(|e| e.to_string())?,
                headers: req.headers.clone(),
                body: req.body.as_deref().map(|b| String::from_utf8_lossy(b).into_owned()).unwrap_or_default(),
            };
            self.calls.lock().push(call.clone());
            for r in &self.routes {
                if let Some(res) = r(&call) {
                    return res.map(|mut r| {
                        if r.url.is_empty() {
                            r.url = req.url.clone();
                        }
                        r
                    });
                }
            }
            Ok(Response::new(599, req.url, vec![], format!("no route for {}", call.url)))
        }
    }

    pub fn json(status: u16, v: &serde_json::Value) -> Response {
        Response::new(status, "", vec![("content-type".into(), "application/json".into())], v.to_string())
    }

    pub fn html(status: u16, body: &str) -> Response {
        Response::new(status, "", vec![("content-type".into(), "text/html; charset=utf-8".into())], body.to_string())
    }

    pub fn with_headers(status: u16, headers: &[(&str, &str)], body: impl Into<Vec<u8>>) -> Response {
        Response::new(status, "", headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(), body)
    }
}
