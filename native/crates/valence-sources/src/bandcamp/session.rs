//! The persistent Bandcamp session: a Chrome user agent, a cookie jar every request goes through
//! (the CDN rejects non-browser clients), and the login window that fills it. The jar is kept in
//! the secret store (encrypted like the Electron build's cookies); on first use it is seeded from
//! the Electron build's `persist:bandcamp` partition, so an existing login carries over.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use cookie::Cookie as RawCookie;
use parking_lot::Mutex;
use reqwest::header::HeaderValue;
use valence_import::source::{SourceError, SourceErrorKind};

use crate::http::{Http, HttpClient, Request, ReqwestHttp, Response};
use crate::login::{CookieRecord, LoginOutcome, LoginRequest, LoginWindow};
use crate::os_crypt::OsCryptKey;
use crate::secrets::Secrets;

pub const LOGIN_URL: &str = "https://bandcamp.com/login";
pub const COOKIES_KEY: &str = "bandcamp.cookies";
/// One user agent for the login window and every request.
pub const USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/142.0.0.0 Safari/537.36";

/// Login state as the service sees it (fakes in tests).
pub trait BandcampAuth: Send + Sync {
    fn is_logged_in(&self) -> bool;
    /// Opens the login UI; true once logged in.
    fn login(&self) -> Result<bool, SourceError>;
    fn logout(&self);
}

fn is_bandcamp_domain(d: &str) -> bool {
    let d = d.trim_start_matches('.').to_lowercase();
    d == "bandcamp.com" || d.ends_with(".bandcamp.com")
}

/// A cookie jar shared by reqwest and the login window, saved to the secret store on change.
pub struct Jar {
    store: Mutex<cookie_store::CookieStore>,
    secrets: Secrets,
    saved: Mutex<String>,
}

impl Jar {
    pub fn load(secrets: Secrets) -> Arc<Jar> {
        let text = secrets.get(COOKIES_KEY).unwrap_or_default();
        let store = cookie_store::serde::json::load_all(text.as_bytes()).unwrap_or_default();
        Arc::new(Jar { store: Mutex::new(store), secrets, saved: Mutex::new(text) })
    }

    fn save(&self) {
        let mut buf = Vec::new();
        if cookie_store::serde::json::save_incl_expired_and_nonpersistent(&self.store.lock(), &mut buf).is_err() {
            return;
        }
        let text = String::from_utf8_lossy(&buf).into_owned();
        let mut saved = self.saved.lock();
        if *saved != text {
            self.secrets.set(COOKIES_KEY, Some(&text));
            *saved = text;
        }
    }

    pub fn is_empty(&self) -> bool {
        self.store.lock().iter_any().next().is_none()
    }

    pub fn clear(&self) {
        self.store.lock().clear();
        self.secrets.set(COOKIES_KEY, None);
        self.saved.lock().clear();
    }

    /// Adds cookies as the browser had them.
    pub fn insert(&self, cookies: &[CookieRecord]) {
        {
            let mut store = self.store.lock();
            for c in cookies {
                let host = c.domain.trim_start_matches('.');
                let Ok(url) = url::Url::parse(&format!("https://{host}{}", if c.path.starts_with('/') { &c.path } else { "/" })) else {
                    continue;
                };
                let mut raw = RawCookie::new(c.name.clone(), c.value.clone());
                if c.domain.starts_with('.') {
                    raw.set_domain(host.to_string());
                }
                raw.set_path(if c.path.is_empty() { "/".to_string() } else { c.path.clone() });
                raw.set_secure(c.secure);
                raw.set_http_only(c.http_only);
                if let Some(t) = c.expires.and_then(|e| cookie::time::OffsetDateTime::from_unix_timestamp(e).ok()) {
                    raw.set_expires(t);
                }
                let _ = store.insert_raw(&raw, &url);
            }
        }
        self.save();
    }

    /// A live `identity` cookie on bandcamp.com.
    pub fn has_identity(&self) -> bool {
        self.store.lock().iter_unexpired().any(|c| {
            c.name() == "identity" && !c.value().is_empty() && c.value() != "deleted" && c.domain().is_some_and(is_bandcamp_domain)
        })
    }
}

impl reqwest::cookie::CookieStore for Jar {
    fn set_cookies(&self, headers: &mut dyn Iterator<Item = &HeaderValue>, url: &url::Url) {
        let cookies: Vec<RawCookie<'static>> =
            headers.filter_map(|h| h.to_str().ok()).filter_map(|s| RawCookie::parse(s.to_string()).ok()).collect();
        if cookies.is_empty() {
            return;
        }
        self.store.lock().store_response_cookies(cookies.into_iter(), url);
        self.save();
    }

    fn cookies(&self, url: &url::Url) -> Option<HeaderValue> {
        let s = self.store.lock().get_request_values(url).map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("; ");
        if s.is_empty() { None } else { HeaderValue::from_str(&s).ok() }
    }
}

/// Adds the session's user agent and language to every request.
struct BrowserHeaders {
    inner: ReqwestHttp,
}

impl HttpClient for BrowserHeaders {
    fn send(&self, mut req: Request) -> Result<Response, String> {
        if req.header_value("user-agent").is_none() {
            req.headers.push(("User-Agent".into(), USER_AGENT.into()));
        }
        if req.header_value("accept-language").is_none() {
            req.headers.push(("Accept-Language".into(), "en-US,en;q=0.9".into()));
        }
        self.inner.send(req)
    }
}

pub struct BandcampSession {
    pub jar: Arc<Jar>,
    http: Http,
    login_window: Arc<dyn LoginWindow>,
    profile_dir: PathBuf,
    login_lock: Mutex<()>,
}

impl BandcampSession {
    /// The session for `data_dir`: browser profile in `<data>/webview/bandcamp`, cookies in the
    /// secret store (seeded from the Electron build's partition when empty).
    pub fn open(data_dir: &Path, secrets: Secrets, login_window: Arc<dyn LoginWindow>) -> Arc<Self> {
        let jar = Jar::load(secrets);
        if jar.is_empty() {
            let imported = import_electron_cookies(data_dir);
            if !imported.is_empty() {
                tracing::info!("bandcamp: carried {} cookies over from the Electron build", imported.len());
                jar.insert(&imported);
            }
        }
        let http: Http = Arc::new(BrowserHeaders { inner: ReqwestHttp::with_cookies(jar.clone()) });
        Arc::new(BandcampSession {
            jar,
            http,
            login_window,
            profile_dir: data_dir.join("webview").join("bandcamp"),
            login_lock: Mutex::new(()),
        })
    }

    /// Transport for all Bandcamp traffic (cookies + browser headers).
    pub fn http(&self) -> Http {
        self.http.clone()
    }

    fn clear_marker(&self) -> PathBuf {
        self.profile_dir.with_extension("clear")
    }
}

impl BandcampAuth for BandcampSession {
    fn is_logged_in(&self) -> bool {
        self.jar.has_identity()
    }

    fn login(&self) -> Result<bool, SourceError> {
        if self.is_logged_in() {
            return Ok(true);
        }
        let Some(_g) = self.login_lock.try_lock() else {
            drop(self.login_lock.lock());
            return Ok(self.is_logged_in());
        };
        let marker = self.clear_marker();
        let clear_first = marker.exists();
        let req = LoginRequest {
            title: "Log in to Bandcamp".into(),
            url: LOGIN_URL.into(),
            width: 520,
            height: 760,
            user_agent: Some(USER_AGENT.into()),
            profile_dir: self.profile_dir.clone(),
            clear_first,
            intercept: None,
            done_when: Some(Arc::new(|cookies: &[CookieRecord]| {
                let now = chrono::Utc::now().timestamp();
                cookies.iter().any(|c| {
                    c.name == "identity"
                        && is_bandcamp_domain(&c.domain)
                        && !c.value.is_empty()
                        && c.value != "deleted"
                        && c.expires.is_none_or(|e| e > now)
                })
            })),
        };
        let outcome = self
            .login_window
            .open(req)
            .map_err(|e| SourceError::new(SourceErrorKind::Network, format!("Could not open Bandcamp login: {e}")))?;
        if clear_first {
            let _ = std::fs::remove_file(&marker);
        }
        let cookies = match outcome {
            LoginOutcome::Cookies(c) | LoginOutcome::Closed(c) => c,
            LoginOutcome::Redirect(_) => Vec::new(),
        };
        let ours: Vec<CookieRecord> = cookies.into_iter().filter(|c| is_bandcamp_domain(&c.domain)).collect();
        self.jar.insert(&ours);
        Ok(self.is_logged_in())
    }

    fn logout(&self) {
        self.jar.clear();
        // The browser profile goes too; if WebView2 still holds it, the next login clears it.
        if self.profile_dir.exists() && std::fs::remove_dir_all(&self.profile_dir).is_err() {
            let _ = std::fs::write(self.clear_marker(), b"");
        }
    }
}

/// Microseconds since 1601-01-01 (Chromium's `expires_utc`) → Unix seconds.
fn chromium_time(us: i64) -> Option<i64> {
    (us > 0).then(|| us / 1_000_000 - 11_644_473_600)
}

/// Bandcamp cookies of the Electron build's `persist:bandcamp` partition (Chromium's cookie
/// database, values encrypted with the same `os_crypt` key as `safeStorage`). Empty when there is
/// no such partition or it can't be read.
pub fn import_electron_cookies(data_dir: &Path) -> Vec<CookieRecord> {
    let base = data_dir.join("Partitions").join("bandcamp");
    let Some(db) = [base.join("Network").join("Cookies"), base.join("Cookies")].into_iter().find(|p| p.is_file()) else {
        return Vec::new();
    };
    let key = OsCryptKey::load(data_dir);
    read_cookie_db(&db, key.as_ref()).unwrap_or_else(|e| {
        tracing::warn!("bandcamp: could not read the Electron cookies: {e}");
        Vec::new()
    })
}

fn read_cookie_db(db: &Path, key: Option<&OsCryptKey>) -> rusqlite::Result<Vec<CookieRecord>> {
    // Copy first: the Electron build may have the database open.
    let tmp = std::env::temp_dir().join(format!("valence-bc-cookies-{}.db", std::process::id()));
    let _ = std::fs::copy(db, &tmp);
    let conn = rusqlite::Connection::open_with_flags(&tmp, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let version: i64 = conn
        .query_row("SELECT value FROM meta WHERE key = 'version'", [], |r| r.get::<_, String>(0))
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut stmt = conn.prepare("SELECT host_key, name, value, encrypted_value, path, expires_utc, is_secure, is_httponly FROM cookies")?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, Vec<u8>>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, i64>(5)?,
            r.get::<_, i64>(6)?,
            r.get::<_, i64>(7)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows.flatten() {
        let (host, name, plain, enc, path, expires, secure, http_only) = row;
        if !is_bandcamp_domain(&host) {
            continue;
        }
        let value = if !plain.is_empty() {
            plain
        } else {
            let Some(mut v) = key.and_then(|k| k.decrypt(&enc)) else { continue };
            // Since database version 24 the value is prefixed with SHA-256 of the host.
            if version >= 24 && v.len() >= 32 {
                v.drain(..32);
            }
            String::from_utf8_lossy(&v).into_owned()
        };
        out.push(CookieRecord {
            name,
            value,
            domain: host,
            path,
            expires: chromium_time(expires),
            secure: secure != 0,
            http_only: http_only != 0,
        });
    }
    drop(stmt);
    drop(conn);
    let _ = std::fs::remove_file(&tmp);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::{MemorySecrets, SecretStore};
    use reqwest::cookie::CookieStore;

    fn rec(name: &str, value: &str, domain: &str, expires: Option<i64>) -> CookieRecord {
        CookieRecord {
            name: name.into(),
            value: value.into(),
            domain: domain.into(),
            path: "/".into(),
            expires,
            secure: true,
            http_only: true,
        }
    }

    #[test]
    fn jar_tracks_the_identity_cookie_and_persists() {
        let secrets = MemorySecrets::new();
        let jar = Jar::load(secrets.clone());
        assert!(!jar.has_identity());
        let future = chrono::Utc::now().timestamp() + 86_400;
        jar.insert(&[rec("identity", "deleted", ".bandcamp.com", Some(future))]);
        assert!(!jar.has_identity());
        jar.insert(&[rec("identity", "7%09abc", ".bandcamp.com", Some(future)), rec("other", "x", ".example.com", None)]);
        assert!(jar.has_identity());
        let url = url::Url::parse("https://synthlabel.bandcamp.com/album/x").unwrap();
        assert!(jar.cookies(&url).unwrap().to_str().unwrap().contains("identity=7%09abc"));
        // Saved, and loaded back.
        assert!(secrets.get(COOKIES_KEY).unwrap().contains("identity"));
        assert!(Jar::load(secrets.clone()).has_identity());
        jar.clear();
        assert!(!jar.has_identity());
        assert_eq!(secrets.get(COOKIES_KEY), None);
    }

    #[test]
    fn expired_identity_is_logged_out() {
        let jar = Jar::load(MemorySecrets::new());
        jar.insert(&[rec("identity", "v", ".bandcamp.com", Some(chrono::Utc::now().timestamp() - 10))]);
        assert!(!jar.has_identity());
    }

    struct FakeLogin(Vec<CookieRecord>);
    impl LoginWindow for FakeLogin {
        fn open(&self, req: LoginRequest) -> Result<LoginOutcome, String> {
            assert_eq!(req.url, LOGIN_URL);
            assert_eq!(req.user_agent.as_deref(), Some(USER_AGENT));
            let done = req.done_when.unwrap();
            assert!(done(&self.0));
            Ok(LoginOutcome::Cookies(self.0.clone()))
        }
    }

    #[test]
    fn login_copies_bandcamp_cookies_from_the_window_and_logout_clears() {
        let dir = tempfile::tempdir().unwrap();
        let future = chrono::Utc::now().timestamp() + 86_400;
        let login =
            Arc::new(FakeLogin(vec![rec("identity", "abc", ".bandcamp.com", Some(future)), rec("tracker", "x", ".evil.com", None)]));
        let s = BandcampSession::open(dir.path(), MemorySecrets::new(), login);
        assert!(!s.is_logged_in());
        assert!(s.login().unwrap());
        assert!(s.is_logged_in());
        assert!(s.jar.cookies(&url::Url::parse("https://evil.com/").unwrap()).is_none());
        s.logout();
        assert!(!s.is_logged_in());
    }

    #[test]
    fn reads_chromium_cookie_databases() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("Cookies");
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE meta(key TEXT, value TEXT); INSERT INTO meta VALUES('version','24');
             CREATE TABLE cookies(host_key TEXT, name TEXT, value TEXT, encrypted_value BLOB, path TEXT, expires_utc INTEGER, is_secure INTEGER, is_httponly INTEGER);",
        )
        .unwrap();
        let key = OsCryptKey::from_bytes([9u8; 32]);
        let mut plain = vec![0u8; 32];
        plain.extend_from_slice(b"secret-identity");
        let blob = key.encrypt(&plain).unwrap();
        // 2030-01-01 in Chromium time.
        let exp = (1_893_456_000i64 + 11_644_473_600) * 1_000_000;
        conn.execute("INSERT INTO cookies VALUES('.bandcamp.com','identity','',?1,'/',?2,1,1)", rusqlite::params![blob, exp]).unwrap();
        conn.execute("INSERT INTO cookies VALUES('.google.com','NID','x',x'','/',0,1,1)", []).unwrap();
        drop(conn);
        let got = read_cookie_db(&db, Some(&key)).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].value, "secret-identity");
        assert_eq!(got[0].expires, Some(1_893_456_000));
        assert!(got[0].secure && got[0].http_only);
    }
}
