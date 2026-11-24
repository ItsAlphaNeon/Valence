//! TIDAL PKCE login, token storage and refresh. The login window is injected (default: a
//! [`LoginWindow`] that intercepts the redirect), so everything here runs in tests with a fake
//! transport.

use std::path::PathBuf;
use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64URL;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use valence_import::source::{SourceError, SourceErrorKind};

use super::config::TidalConfig;
use super::ipc::TidalStatus;
use super::types::TidalSession;
use crate::clock::{SharedClock, random_bytes};
use crate::http::{Http, Request, form_encode};
use crate::login::{LoginOutcome, LoginRequest, LoginWindow};
use crate::secrets::Secrets;

pub const TOKENS_KEY: &str = "tidal.tokens";
pub const UNIQUE_KEY: &str = "tidal.clientUniqueKey";
/// Refresh this long before the access token expires.
pub const EXPIRY_MARGIN_MS: f64 = 2.0 * 60_000.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TidalTokens {
    pub access_token: String,
    pub refresh_token: String,
    pub token_type: String,
    /// epoch ms
    pub expires_at: f64,
    pub user_id: String,
    pub country_code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// The client pair that issued the tokens; refresh must use the same one.
    pub client_id: String,
    pub client_secret: String,
}

/// The login redirect, or the error TIDAL reported there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodeCapture {
    Code(String),
    Error(String),
}

/// Opens the login UI for `login_url` and returns the authorization code.
pub type LoginOpener = Arc<dyn Fn(&str, &TidalConfig) -> Result<String, SourceError> + Send + Sync>;

pub fn base64url(b: &[u8]) -> String {
    B64URL.encode(b)
}

/// PKCE verifier and S256 challenge from 32 random bytes (or the given ones).
pub fn create_pkce(bytes: Option<&[u8]>) -> (String, String) {
    let owned;
    let bytes = match bytes {
        Some(b) => b,
        None => {
            owned = random_bytes(32);
            &owned
        }
    };
    let verifier = base64url(bytes);
    let challenge = base64url(&Sha256::digest(verifier.as_bytes()));
    (verifier, challenge)
}

pub fn build_login_url(cfg: &TidalConfig, challenge: &str, client_unique_key: &str) -> String {
    let q = form_encode(&[
        ("response_type", "code"),
        ("redirect_uri", &cfg.redirect_uri),
        ("client_id", &cfg.client_id()),
        ("lang", "EN"),
        ("appMode", "android"),
        ("client_unique_key", client_unique_key),
        ("code_challenge", challenge),
        ("code_challenge_method", "S256"),
        ("restrict_signup", "true"),
    ]);
    format!("{}/authorize?{q}", cfg.login_base)
}

/// Pure redirect check used by the login window: None when `url` is not the redirect target,
/// otherwise the captured code (or the error TIDAL reported).
pub fn extract_auth_code(url: &str, redirect_uri: &str) -> Option<CodeCapture> {
    let u = url::Url::parse(url).ok()?;
    let r = url::Url::parse(redirect_uri).ok()?;
    let host = |x: &url::Url| x.host_str().unwrap_or("").trim_start_matches("www.").to_string();
    if u.scheme() != r.scheme() || host(&u) != host(&r) {
        return None;
    }
    let base = r.path().trim_end_matches('/');
    if u.path() != base && !u.path().starts_with(&format!("{base}/")) {
        return None;
    }
    let q = |k: &str| u.query_pairs().find(|(n, _)| n == k).map(|(_, v)| v.into_owned()).filter(|v| !v.is_empty());
    if let Some(code) = q("code") {
        return Some(CodeCapture::Code(code));
    }
    Some(CodeCapture::Error(q("error_description").or_else(|| q("error")).unwrap_or_else(|| "no authorization code in redirect".into())))
}

/// Login through a [`LoginWindow`], intercepting the redirect so it is never loaded.
pub fn window_opener(window: Arc<dyn LoginWindow>, profile_dir: PathBuf) -> LoginOpener {
    Arc::new(move |login_url, cfg| {
        let redirect = cfg.redirect_uri.clone();
        let req = LoginRequest {
            title: "Log in to TIDAL".into(),
            url: login_url.to_string(),
            width: 480,
            height: 760,
            user_agent: None,
            profile_dir: profile_dir.clone(),
            clear_first: false,
            intercept: Some(Arc::new(move |u: &str| extract_auth_code(u, &redirect).is_some())),
            done_when: None,
        };
        match window.open(req) {
            Err(e) => Err(SourceError::new(SourceErrorKind::Network, format!("Could not open TIDAL login: {e}"))),
            Ok(LoginOutcome::Redirect(u)) => match extract_auth_code(&u, &cfg.redirect_uri) {
                Some(CodeCapture::Code(c)) => Ok(c),
                Some(CodeCapture::Error(e)) => Err(SourceError::new(SourceErrorKind::Auth, format!("TIDAL login failed: {e}"))),
                None => Err(SourceError::new(SourceErrorKind::Auth, "TIDAL login failed: unknown error")),
            },
            Ok(_) => Err(SourceError::new(SourceErrorKind::Auth, "TIDAL login was cancelled")),
        }
    })
}

pub struct TidalAuthDeps {
    pub cfg: TidalConfig,
    pub secrets: Secrets,
    pub http: Http,
    pub open_login: LoginOpener,
    pub clock: SharedClock,
    pub on_change: Option<crate::tidal::StatusCallback>,
}

pub struct TidalAuth {
    deps: TidalAuthDeps,
    cached: Mutex<Option<Option<TidalTokens>>>,
    refresh_lock: Mutex<()>,
    login_lock: Mutex<()>,
}

fn read_json(text: &str) -> Value {
    if text.is_empty() {
        return Value::Object(Default::default());
    }
    serde_json::from_str(text).unwrap_or_else(|_| serde_json::json!({ "raw": text }))
}

fn str_of(v: &Value, k: &str) -> Option<String> {
    match v.get(k)? {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

impl TidalAuth {
    pub fn new(deps: TidalAuthDeps) -> Self {
        TidalAuth { deps, cached: Mutex::new(None), refresh_lock: Mutex::new(()), login_lock: Mutex::new(()) }
    }

    pub fn tokens(&self) -> Option<TidalTokens> {
        let mut c = self.cached.lock();
        if let Some(t) = c.as_ref() {
            return t.clone();
        }
        let t = self
            .deps
            .secrets
            .get(TOKENS_KEY)
            .and_then(|raw| serde_json::from_str::<TidalTokens>(&raw).ok())
            .filter(|t| !t.access_token.is_empty() && !t.refresh_token.is_empty());
        *c = Some(t.clone());
        t
    }

    pub fn status(&self) -> TidalStatus {
        let t = self.tokens();
        TidalStatus { logged_in: t.is_some(), user_id: t.as_ref().map(|t| t.user_id.clone()), country_code: t.map(|t| t.country_code) }
    }

    /// `(user id, country code)` of the session.
    pub fn session(&self) -> Option<(String, String)> {
        self.tokens().map(|t| (t.user_id, t.country_code))
    }

    pub fn client_unique_key(&self) -> String {
        if let Some(k) = self.deps.secrets.get(UNIQUE_KEY).filter(|k| !k.is_empty()) {
            return k;
        }
        let k = hex::encode(random_bytes(8));
        self.deps.secrets.set(UNIQUE_KEY, Some(&k));
        k
    }

    /// Opens the login window, exchanges the code and stores the tokens. A second call while one
    /// is in progress waits for it.
    pub fn login(&self) -> Result<TidalStatus, SourceError> {
        let Some(_guard) = self.login_lock.try_lock() else {
            drop(self.login_lock.lock());
            return Ok(self.status());
        };
        let (verifier, challenge) = create_pkce(None);
        let url = build_login_url(&self.deps.cfg, &challenge, &self.client_unique_key());
        let code = (self.deps.open_login)(&url, &self.deps.cfg)?;
        self.exchange_code(&code, &verifier)?;
        Ok(self.status())
    }

    pub fn exchange_code(&self, code: &str, verifier: &str) -> Result<TidalTokens, SourceError> {
        let cfg = &self.deps.cfg;
        let client_id = cfg.client_id();
        let client_secret = cfg.client_secret();
        let unique = self.client_unique_key();
        let json = self.post_token(&[
            ("code", code),
            ("client_id", &client_id),
            ("grant_type", "authorization_code"),
            ("redirect_uri", &cfg.redirect_uri),
            ("scope", &cfg.scope),
            ("code_verifier", verifier),
            ("client_unique_key", &unique),
        ])?;
        let token_type = str_of(&json, "token_type").unwrap_or_else(|| "Bearer".into());
        let access = str_of(&json, "access_token").unwrap_or_default();
        let sess = self.fetch_session(&token_type, &access);
        let user = json.get("user").cloned().unwrap_or(Value::Null);
        let user_id = sess
            .as_ref()
            .and_then(|s| s.user_id.as_ref())
            .and_then(|v| match v {
                Value::String(s) => Some(s.clone()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            })
            .or_else(|| str_of(&json, "user_id"))
            .or_else(|| str_of(&user, "userId"))
            .unwrap_or_default();
        let country_code =
            sess.as_ref().and_then(|s| s.country_code.clone()).or_else(|| str_of(&user, "countryCode")).unwrap_or_else(|| "US".into());
        let tokens = TidalTokens {
            access_token: access,
            refresh_token: str_of(&json, "refresh_token").unwrap_or_default(),
            token_type,
            expires_at: self.deps.clock.now_ms() as f64 + json.get("expires_in").and_then(Value::as_f64).unwrap_or(3600.0) * 1000.0,
            user_id,
            country_code,
            session_id: sess.and_then(|s| s.session_id),
            client_id,
            client_secret,
        };
        if tokens.access_token.is_empty() || tokens.refresh_token.is_empty() {
            return Err(SourceError::new(SourceErrorKind::Auth, "TIDAL login returned no tokens"));
        }
        self.persist(&tokens);
        Ok(tokens)
    }

    fn expiring(&self, t: &TidalTokens) -> bool {
        t.expires_at - self.deps.clock.now_ms() as f64 <= EXPIRY_MARGIN_MS
    }

    /// A valid access token, refreshed proactively when it is about to expire.
    pub fn access_token(&self) -> Result<String, SourceError> {
        let t = self.tokens().ok_or_else(|| SourceError::new(SourceErrorKind::Auth, "Not logged in to TIDAL"))?;
        if !self.expiring(&t) {
            return Ok(t.access_token);
        }
        Ok(self.refresh(Some(&t.access_token))?.access_token)
    }

    /// Refreshes the access token at most once for concurrent callers. `stale` is the token the
    /// caller used: if another caller already replaced it, the fresh tokens are returned as-is.
    pub fn refresh(&self, stale: Option<&str>) -> Result<TidalTokens, SourceError> {
        let not_logged_in = || SourceError::new(SourceErrorKind::Auth, "Not logged in to TIDAL");
        let t = self.tokens().ok_or_else(not_logged_in)?;
        if stale.is_some_and(|s| s != t.access_token) && !self.expiring(&t) {
            return Ok(t);
        }
        let _g = self.refresh_lock.lock();
        // Another caller may have refreshed while this one waited.
        let t = self.tokens().ok_or_else(not_logged_in)?;
        if stale.is_some_and(|s| s != t.access_token) && !self.expiring(&t) {
            return Ok(t);
        }
        self.do_refresh(t)
    }

    fn do_refresh(&self, t: TidalTokens) -> Result<TidalTokens, SourceError> {
        let json = match self.post_token(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", &t.refresh_token),
            ("client_id", &t.client_id),
            ("client_secret", &t.client_secret),
            ("scope", &self.deps.cfg.scope),
        ]) {
            Ok(j) => j,
            Err(e) => {
                if e.kind == SourceErrorKind::Auth {
                    tracing::warn!("TIDAL refresh token rejected; login required: {}", e.message);
                    self.clear();
                }
                return Err(e);
            }
        };
        let next = TidalTokens {
            access_token: str_of(&json, "access_token").unwrap_or_default(),
            token_type: str_of(&json, "token_type").unwrap_or_else(|| t.token_type.clone()),
            expires_at: self.deps.clock.now_ms() as f64 + json.get("expires_in").and_then(Value::as_f64).unwrap_or(3600.0) * 1000.0,
            // TIDAL rotates refresh tokens; the old one is dead once a new one is issued.
            refresh_token: str_of(&json, "refresh_token").unwrap_or_else(|| t.refresh_token.clone()),
            ..t
        };
        if next.access_token.is_empty() {
            return Err(SourceError::new(SourceErrorKind::Auth, "TIDAL refresh returned no access token"));
        }
        self.persist(&next);
        Ok(next)
    }

    pub fn logout(&self) {
        self.clear();
    }

    fn clear(&self) {
        self.deps.secrets.set(TOKENS_KEY, None);
        *self.cached.lock() = Some(None);
        self.changed();
    }

    fn persist(&self, t: &TidalTokens) {
        if let Ok(s) = serde_json::to_string(t) {
            self.deps.secrets.set(TOKENS_KEY, Some(&s));
        }
        *self.cached.lock() = Some(Some(t.clone()));
        self.changed();
    }

    fn changed(&self) {
        if let Some(cb) = &self.deps.on_change {
            cb(&self.status());
        }
    }

    fn post_token(&self, form: &[(&str, &str)]) -> Result<Value, SourceError> {
        let req = Request::post(format!("{}/token", self.deps.cfg.auth_base), form_encode(form))
            .header("content-type", "application/x-www-form-urlencoded")
            .header("User-Agent", self.deps.cfg.user_agent.clone());
        let res =
            self.deps.http.send(req).map_err(|e| SourceError::new(SourceErrorKind::Network, format!("TIDAL auth request failed: {e}")))?;
        let status = res.status;
        let ok = res.ok();
        let text = res.text().map_err(|e| SourceError::new(SourceErrorKind::Network, format!("TIDAL auth request failed: {e}")))?;
        let json = read_json(&text);
        if ok {
            return Ok(json);
        }
        let detail = str_of(&json, "error_description")
            .or_else(|| str_of(&json, "error"))
            .or_else(|| str_of(&json, "userMessage"))
            .unwrap_or_else(|| "unknown error".into());
        let msg = format!("TIDAL auth failed ({status}): {detail}");
        if status == 429 {
            return Err(SourceError::new(SourceErrorKind::RateLimit, msg));
        }
        if status >= 500 {
            return Err(SourceError::new(SourceErrorKind::Network, msg));
        }
        Err(SourceError::new(SourceErrorKind::Auth, msg))
    }

    fn fetch_session(&self, token_type: &str, access: &str) -> Option<TidalSession> {
        let cfg = &self.deps.cfg;
        let req = Request::get(format!("{}/sessions", cfg.api_v1))
            .header("authorization", format!("{token_type} {access}"))
            .header("x-tidal-client-version", cfg.client_version.clone())
            .header("User-Agent", cfg.user_agent.clone());
        let r = (|| -> Result<TidalSession, String> {
            let res = self.deps.http.send(req)?;
            if !res.ok() {
                return Err(format!("HTTP {}", res.status));
            }
            let text = res.text().map_err(|e| e.to_string())?;
            serde_json::from_str(&text).map_err(|e| e.to_string())
        })();
        match r {
            Ok(s) => Some(s),
            Err(e) => {
                tracing::warn!("TIDAL sessions lookup failed: {e}");
                None
            }
        }
    }
}
