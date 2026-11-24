//! Bandcamp HTTP client. Every request goes through the injected transport (the logged-in cookie
//! jar in the app, a fake in tests) and a process-wide 429 gate: one rate-limit answer holds back
//! all Bandcamp traffic until the backoff (or Retry-After) has passed.

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, LazyLock};

use parking_lot::Mutex;
use regex::Regex;
use serde_json::{Map, Value};
use valence_import::source::{CancelToken, SourceError, SourceErrorKind};

use super::parse::{BcCollectionItem, FanIdentity, parse_collection_page, parse_identity, to_collection_item};
use crate::clock::SharedClock;
use crate::http::{Http, Request, Response, url_path};

/// Retry-After as delta-seconds or HTTP-date → ms.
pub fn parse_retry_after(v: Option<&str>, now_ms: u64) -> Option<u64> {
    let v = v?.trim();
    if let Ok(s) = v.parse::<f64>()
        && s.is_finite()
    {
        return Some((s * 1000.0).max(0.0) as u64);
    }
    let t = chrono::DateTime::parse_from_rfc2822(v).ok()?.timestamp_millis();
    Some((t - now_ms as i64).max(0) as u64)
}

struct GateState {
    open_at: u64,
    closed_at: u64,
    strikes: u32,
}

pub struct RateGate {
    clock: SharedClock,
    base_ms: u64,
    max_ms: u64,
    st: Mutex<GateState>,
}

impl RateGate {
    pub fn new(clock: SharedClock, base_ms: u64, max_ms: u64) -> Self {
        RateGate { clock, base_ms, max_ms, st: Mutex::new(GateState { open_at: 0, closed_at: 0, strikes: 0 }) }
    }

    /// 10 s base, 10 min cap.
    pub fn standard(clock: SharedClock) -> Self {
        Self::new(clock, 10_000, 10 * 60_000)
    }

    /// ms until the gate opens (0 when open).
    pub fn remaining(&self) -> u64 {
        self.st.lock().open_at.saturating_sub(self.clock.now_ms())
    }

    pub fn wait(&self, cancel: &CancelToken) -> Result<(), SourceError> {
        loop {
            let ms = self.remaining();
            if ms == 0 {
                return Ok(());
            }
            self.clock.sleep(ms, cancel)?;
        }
    }

    /// Closes the gate for max(exponential backoff, Retry-After). A 429 for a request that started
    /// before the gate last closed (a concurrent request already reported it) does not escalate.
    pub fn rate_limited(&self, retry_after_ms: Option<u64>, request_started_at: u64) -> u64 {
        let now = self.clock.now_ms();
        let mut st = self.st.lock();
        let escalate = request_started_at > st.closed_at || st.strikes == 0;
        let exp = if escalate { st.strikes } else { st.strikes.saturating_sub(1) };
        let backoff = self.max_ms.min(self.base_ms.saturating_mul(1u64 << exp.min(30)));
        if escalate {
            st.strikes += 1;
        }
        let delay = backoff.max(retry_after_ms.unwrap_or(0).min(60 * 60_000));
        st.open_at = st.open_at.max(now + delay);
        st.closed_at = now;
        st.open_at - now
    }

    pub fn succeeded(&self) {
        self.st.lock().strikes = 0;
    }

    pub fn strike_count(&self) -> u32 {
        self.st.lock().strikes
    }
}

pub fn status_error(status: u16, what: &str) -> SourceError {
    match status {
        401 | 403 => SourceError::new(SourceErrorKind::Auth, format!("{what}: HTTP {status} (logged out?)")),
        404 | 410 => SourceError::new(SourceErrorKind::Unavailable, format!("{what}: HTTP {status}")),
        _ => SourceError::new(SourceErrorKind::Network, format!("{what}: HTTP {status}")),
    }
}

const COLLECTION_PAGE: u32 = 100;
const MAX_PAGES: u32 = 1000;

static LOGIN_PATH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^/login\b").expect("static regex"));

pub struct BandcampClient {
    pub gate: Arc<RateGate>,
    pub base_url: String,
    http: Http,
    clock: SharedClock,
    max_retries: u32,
}

impl BandcampClient {
    /// `base_url` defaults to `https://bandcamp.com`; `max_retries` 429 retries per request (8).
    pub fn new(http: Http, gate: Arc<RateGate>, clock: SharedClock, base_url: Option<&str>, max_retries: Option<u32>) -> Self {
        BandcampClient {
            gate,
            base_url: base_url.unwrap_or("https://bandcamp.com").trim_end_matches('/').to_string(),
            http,
            clock,
            max_retries: max_retries.unwrap_or(8),
        }
    }

    /// Raw request through the 429 gate. Returns any non-429 response; callers check the status.
    pub fn request(&self, req: Request, cancel: &CancelToken) -> Result<Response, SourceError> {
        let mut attempt = 0;
        loop {
            self.gate.wait(cancel)?;
            let started = self.clock.now_ms();
            let res = self.http.send(req.clone()).map_err(|e| {
                if cancel.is_cancelled() {
                    SourceError::cancelled()
                } else {
                    SourceError::new(SourceErrorKind::Network, format!("Bandcamp request failed: {e}"))
                }
            })?;
            if res.status != 429 {
                self.gate.succeeded();
                return Ok(res);
            }
            let ra = parse_retry_after(res.header("retry-after"), self.clock.now_ms());
            drop(res);
            let delay = self.gate.rate_limited(ra, started);
            if attempt >= self.max_retries {
                return Err(SourceError::rate_limit("Bandcamp is rate limiting requests", Some(delay)));
            }
            attempt += 1;
        }
    }

    /// GET a page as text; non-2xx → error. A redirect to /login means the session expired.
    /// Returns `(text, final url)`.
    pub fn text(&self, url: &str, cancel: &CancelToken) -> Result<(String, String), SourceError> {
        let res = self.request(Request::get(url).header("Accept", "text/html,application/xhtml+xml,*/*;q=0.8"), cancel)?;
        if !res.ok() {
            return Err(status_error(res.status, &format!("GET {}", url_path(url))));
        }
        let final_url = if res.url.is_empty() { url.to_string() } else { res.url.clone() };
        if LOGIN_PATH.is_match(&url_path(&final_url)) && !LOGIN_PATH.is_match(&url_path(url)) {
            return Err(SourceError::new(SourceErrorKind::Auth, "Bandcamp session expired: please log in again"));
        }
        let text = res.text().map_err(|e| SourceError::new(SourceErrorKind::Network, format!("Bandcamp request failed: {e}")))?;
        Ok((text, final_url))
    }

    pub fn post_json(&self, url: &str, body: &Value, cancel: &CancelToken) -> Result<Value, SourceError> {
        let req = Request::post(url, body.to_string())
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/javascript, */*; q=0.01");
        let res = self.request(req, cancel)?;
        if !res.ok() {
            return Err(status_error(res.status, &format!("POST {}", url_path(url))));
        }
        let text = res.text().map_err(|e| SourceError::new(SourceErrorKind::Network, format!("Bandcamp request failed: {e}")))?;
        serde_json::from_str(&text)
            .map_err(|_| SourceError::new(SourceErrorKind::Parse, format!("POST {}: response is not JSON", url_path(url))))
    }

    /// The logged-in fan (homepage blob, then the fan page as a fallback); None when logged out.
    pub fn identity(&self, cancel: &CancelToken) -> Result<Option<FanIdentity>, SourceError> {
        let (home, _) = self.text(&format!("{}/", self.base_url), cancel)?;
        let mut id = parse_identity(&home);
        if let Some(i) = id.as_ref()
            && i.fan_id.is_none()
            && (i.fan_url.is_some() || i.username.is_some())
        {
            let fan_url = i.fan_url.clone().unwrap_or_else(|| {
                format!(
                    "{}/{}",
                    self.base_url,
                    percent_encoding::utf8_percent_encode(i.username.as_deref().unwrap_or(""), percent_encoding::NON_ALPHANUMERIC)
                )
            });
            let fan = parse_identity(&self.text(&fan_url, cancel)?.0);
            if let Some(f) = fan.filter(|f| f.fan_id.is_some()) {
                let i = i.clone();
                id = Some(FanIdentity {
                    fan_id: f.fan_id,
                    username: i.username.or(f.username),
                    fan_url: i.fan_url.or(f.fan_url),
                    verified: i.verified.or(f.verified),
                });
            }
        }
        Ok(id.filter(|i| i.fan_id.is_some()))
    }

    /// Purchases + hidden purchases, paged on last_token, with merged redownload_urls.
    pub fn collection(&self, fan_id: i64, cancel: &CancelToken) -> Result<Vec<BcCollectionItem>, SourceError> {
        let mut urls: BTreeMap<String, String> = BTreeMap::new();
        let mut tracklists: Map<String, Value> = Map::new();
        let mut raw: Vec<(Value, bool)> = Vec::new();
        for (endpoint, hidden) in [("collection_items", false), ("hidden_items", true)] {
            let mut token = format!("{}:0:a::", self.clock.now_ms() / 1000);
            let r = (|| -> Result<(), SourceError> {
                for _ in 0..MAX_PAGES {
                    let json = self.post_json(
                        &format!("{}/api/fancollection/1/{endpoint}", self.base_url),
                        &serde_json::json!({ "fan_id": fan_id, "older_than_token": token, "count": COLLECTION_PAGE }),
                        cancel,
                    )?;
                    let p = parse_collection_page(&json)?;
                    urls.extend(p.redownload_urls);
                    tracklists.extend(p.tracklists);
                    let n = p.items.len();
                    raw.extend(p.items.into_iter().map(|i| (i, hidden)));
                    match p.last_token {
                        Some(t) if p.more_available && n > 0 && t != token => token = t,
                        _ => break,
                    }
                }
                Ok(())
            })();
            if let Err(e) = r {
                // Hidden items are a nice-to-have; never fail the whole collection over them.
                if !hidden || matches!(e.kind, SourceErrorKind::Auth | SourceErrorKind::Cancelled) {
                    return Err(e);
                }
            }
        }
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for (item, hidden) in &raw {
            if let Some(it) = to_collection_item(item, &urls, &tracklists, *hidden)
                && seen.insert(it.key.clone())
            {
                out.push(it);
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bandcamp::testdata::{fixture, fixture_json};
    use crate::clock::Clock;
    use crate::clock::manual::ManualClock;
    use crate::http::fake::{FakeHttp, html, json, with_headers};

    fn client(http: Arc<FakeHttp>) -> BandcampClient {
        let clock = ManualClock::new(1_700_000_000_000);
        BandcampClient::new(http, Arc::new(RateGate::standard(clock.clone())), clock, None, None)
    }

    #[test]
    fn pages_the_collection_and_adds_hidden_items() {
        let http = FakeHttp::one(|c| {
            let body: Value = serde_json::from_str(&c.body).unwrap_or(Value::Null);
            match c.path() {
                "/api/fancollection/1/collection_items" => Some(json(
                    200,
                    &if body["older_than_token"] == "1700000000:2002:t::" {
                        fixture_json("collection-2.json")
                    } else {
                        fixture_json("collection-1.json")
                    },
                )),
                "/api/fancollection/1/hidden_items" => Some(json(200, &fixture_json("hidden-1.json"))),
                _ => None,
            }
        });
        let items = client(http.clone()).collection(5550001, &CancelToken::new()).unwrap();
        let calls = http.calls();
        assert_eq!(calls.len(), 3);
        let b0: Value = serde_json::from_str(&calls[0].body).unwrap();
        assert_eq!(calls[0].path(), "/api/fancollection/1/collection_items");
        assert_eq!(calls[0].method, crate::http::Method::Post);
        assert_eq!((b0["fan_id"].as_i64(), b0["count"].as_i64()), (Some(5550001), Some(100)));
        assert!(Regex::new(r"^\d{10}:0:a::$").unwrap().is_match(b0["older_than_token"].as_str().unwrap()));
        let b1: Value = serde_json::from_str(&calls[1].body).unwrap();
        assert_eq!(b1["older_than_token"], "1700000000:2002:t::");
        assert_eq!(calls[2].path(), "/api/fancollection/1/hidden_items");
        assert_eq!(calls[0].header("content-type"), Some("application/json"));

        assert_eq!(items.iter().map(|i| i.key.as_str()).collect::<Vec<_>>(), vec!["a9001", "t9002", "p9003", "p9004", "a9005", "a9006"]);
        let by = |k: &str| items.iter().find(|i| i.key == k).unwrap();
        assert_eq!(
            by("a9001").redownload_url.as_deref(),
            Some("https://bandcamp.com/download?from=collection&payment_id=1&sig=aaa&sitem_id=9001")
        );
        assert!(by("a9001").downloadable);
        assert!(by("p9003").physical_only);
        assert!(by("a9005").preorder && !by("a9005").downloadable);
        assert!(by("a9006").hidden && by("a9006").downloadable);
        assert_eq!(items.iter().filter(|i| i.hidden).map(|i| i.key.as_str()).collect::<Vec<_>>(), vec!["a9006"]);
    }

    #[test]
    fn stops_when_the_token_does_not_advance_and_survives_hidden_failures() {
        let mut page = fixture_json("collection-1.json");
        page["last_token"] = Value::Null;
        let http = FakeHttp::one(move |c| {
            Some(if c.path().ends_with("collection_items") {
                json(200, &page)
            } else {
                json(200, &serde_json::json!({ "items": [], "more_available": false }))
            })
        });
        let items = client(http.clone()).collection(1, &CancelToken::new()).unwrap();
        assert_eq!(http.count(), 2);
        assert_eq!(items.len(), 2);

        let http = FakeHttp::one(|c| {
            Some(if c.path().ends_with("collection_items") {
                json(200, &fixture_json("collection-2.json"))
            } else {
                with_headers(500, &[], "x")
            })
        });
        assert_eq!(client(http).collection(1, &CancelToken::new()).unwrap().len(), 3);

        let http = FakeHttp::one(|_| Some(with_headers(403, &[], "no")));
        assert_eq!(client(http).collection(1, &CancelToken::new()).unwrap_err().kind, SourceErrorKind::Auth);
    }

    #[test]
    fn identity_from_homepage_or_fan_page() {
        let http = FakeHttp::one(|c| (c.path() == "/").then(|| html(200, &fixture("homepage.html"))));
        let id = client(http).identity(&CancelToken::new()).unwrap().unwrap();
        assert_eq!((id.fan_id, id.username.as_deref()), (Some(5550001), Some("synthfan")));

        let home = r#"<div id="HomepageApp" data-blob="{&quot;pageContext&quot;:{&quot;identity&quot;:{&quot;username&quot;:&quot;synthfan&quot;}}}"></div>"#;
        let http = FakeHttp::one(move |c| match c.path() {
            "/" => Some(html(200, home)),
            "/synthfan" => Some(html(200, &fixture("fan-page.html"))),
            _ => None,
        });
        let id = client(http.clone()).identity(&CancelToken::new()).unwrap().unwrap();
        assert_eq!((id.fan_id, id.username.as_deref()), (Some(5550001), Some("synthfan")));
        assert_eq!(http.calls().iter().map(|c| c.path().to_string()).collect::<Vec<_>>(), vec!["/", "/synthfan"]);

        let http = FakeHttp::one(|_| Some(html(200, &fixture("homepage-logged-out.html"))));
        assert_eq!(client(http).identity(&CancelToken::new()).unwrap(), None);

        let http = FakeHttp::one(|_| {
            let mut r = html(200, "<form>login</form>");
            r.url = "https://bandcamp.com/login?from=download".into();
            Some(r)
        });
        assert_eq!(client(http).text("https://bandcamp.com/download?x=1", &CancelToken::new()).unwrap_err().kind, SourceErrorKind::Auth);
    }

    #[test]
    fn gate_backoff_and_retry_after() {
        let clock = ManualClock::new(chrono::DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z").unwrap().timestamp_millis() as u64);
        assert_eq!(parse_retry_after(Some("120"), clock.now_ms()), Some(120_000));
        assert_eq!(parse_retry_after(Some("Thu, 01 Jan 2026 00:00:30 GMT"), clock.now_ms()), Some(30_000));
        assert_eq!(parse_retry_after(Some("garbage"), clock.now_ms()), None);
        assert_eq!(parse_retry_after(None, clock.now_ms()), None);

        let g = RateGate::new(clock.clone(), 1000, 5000);
        let now = |c: &ManualClock| c.now_ms();
        assert_eq!(g.rate_limited(None, now(&clock)), 1000);
        clock.advance(1000);
        assert_eq!(g.rate_limited(None, now(&clock)), 2000);
        clock.advance(2000);
        assert_eq!(g.rate_limited(None, now(&clock)), 4000);
        clock.advance(4000);
        assert_eq!(g.rate_limited(None, now(&clock)), 5000);
        g.succeeded();
        clock.advance(5000);
        assert_eq!(g.rate_limited(None, now(&clock)), 1000);

        let g = RateGate::new(clock.clone(), 1000, 600_000);
        let started = clock.now_ms();
        assert_eq!(g.rate_limited(Some(30_000), started), 30_000);
        assert_eq!(g.rate_limited(None, started), 30_000);
        assert_eq!(g.strike_count(), 1);
    }

    #[test]
    fn holds_requests_while_closed_then_retries() {
        let n = Mutex::new(0);
        let http = FakeHttp::one(move |c| {
            if c.path() == "/limited" {
                let mut n = n.lock();
                *n += 1;
                if *n == 1 {
                    return Some(with_headers(429, &[("retry-after", "20")], "slow down"));
                }
            }
            Some(html(200, "ok"))
        });
        let clock = ManualClock::new(1_000_000);
        let c = BandcampClient::new(http.clone(), Arc::new(RateGate::new(clock.clone(), 5000, 600_000)), clock.clone(), None, None);
        assert_eq!(c.text("https://bandcamp.com/limited", &CancelToken::new()).unwrap().0, "ok");
        assert_eq!(clock.slept(), vec![20_000]);
        assert_eq!(c.gate.strike_count(), 0);
        assert_eq!(http.count(), 2);
    }

    #[test]
    fn gives_up_after_too_many_429s_and_cancels_gated_waits() {
        let http = FakeHttp::one(|_| Some(with_headers(429, &[], "no")));
        let clock = ManualClock::new(1_000_000);
        let c = BandcampClient::new(http.clone(), Arc::new(RateGate::new(clock.clone(), 1000, 4000)), clock, None, Some(3));
        let e = c.text("https://bandcamp.com/x", &CancelToken::new()).unwrap_err();
        assert_eq!(e.kind, SourceErrorKind::RateLimit);
        assert_eq!(e.retry_after_ms, Some(4000));
        assert_eq!(http.count(), 4);

        let gate = RateGate::new(crate::clock::system(), 60_000, 600_000);
        gate.rate_limited(None, crate::clock::now_ms());
        let cancel = CancelToken::new();
        cancel.cancel();
        assert_eq!(gate.wait(&cancel).unwrap_err().kind, SourceErrorKind::Cancelled);
    }
}
