//! TIDAL: PKCE login, browse with in-library badges, and lossless downloads through the import
//! queue (port of `src/main/sources/tidal`). Protected (DRM) streams are refused, never
//! circumvented.

pub mod acquirer;
pub mod api;
pub mod auth;
pub mod client;
pub mod config;
pub mod downloader;
pub mod ipc;
pub mod links;
pub mod manifest;
pub mod mapper;
pub mod pacing;
pub mod service;
pub mod summaries;
pub mod types;

use std::sync::Arc;

use valence_core::model::SourceKind;

pub use ipc::*;

/// Called with the new status after a login, logout or token loss.
pub type StatusCallback = std::sync::Arc<dyn Fn(&TidalStatus) + Send + Sync>;
pub use service::TidalService;

use crate::context::SourceDeps;
use crate::http::ReqwestHttp;

/// Wires auth, client, the `tidal` acquirer (one job at a time) and the service. Status changes go
/// out as [`crate::SourceEvent::TidalStatus`]; a fresh login resumes a queue paused for login.
pub fn register(deps: &SourceDeps) -> Arc<TidalService> {
    let cfg = config::TidalConfig::default().with_settings(deps.settings.clone());
    let http: crate::http::Http = Arc::new(ReqwestHttp::new());
    let clock = crate::clock::system();
    let events = deps.events.clone();
    let queue = deps.queue.clone();
    let auth = Arc::new(auth::TidalAuth::new(auth::TidalAuthDeps {
        cfg: cfg.clone(),
        secrets: deps.secrets.clone(),
        http: http.clone(),
        open_login: auth::window_opener(deps.login.clone(), deps.env.data_dir.join("webview").join("tidal")),
        clock: clock.clone(),
        on_change: Some(Arc::new(move |s: &TidalStatus| {
            events(crate::SourceEvent::TidalStatus(s.clone()));
            if s.logged_in {
                queue.resume_after_login(SourceKind::Tidal);
            }
        })),
    }));
    let pause = deps.queue.clone();
    let client = Arc::new(client::TidalClient::new(client::TidalClientDeps {
        cfg,
        auth: auth.clone(),
        http: http.clone(),
        clock: clock.clone(),
        cache_ttl_ms: 0,
        on_abuse: Some(Arc::new(move |msg: &str| {
            tracing::warn!("TIDAL abuse signal; pausing downloads: {msg}");
            pause.pause_source(SourceKind::Tidal, msg);
        })),
    }));
    let auth_for_uid = auth.clone();
    let api = Arc::new(api::TidalApi::new(client.clone(), Arc::new(move || auth_for_uid.session().map(|s| s.0))));
    let pacer = Arc::new(pacing::Pacer::new(clock, pacing::PacerOptions::default()));
    deps.queue.register_acquirer(
        SourceKind::Tidal,
        Arc::new(acquirer::TidalAcquirer { api: api.clone(), http, pacer, library: deps.library.clone(), quality: "LOSSLESS".into() }),
        1,
    );
    Arc::new(TidalService::new(service::TidalServiceDeps {
        queue: deps.queue.clone(),
        library: deps.library.clone(),
        auth,
        api,
        on_session_change: Some(Arc::new(move |_| client.clear_cache())),
    }))
}

#[cfg(test)]
pub(crate) mod testdata {
    use std::path::PathBuf;

    pub fn dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures/tidal")
    }
    pub fn fixture_text(name: &str) -> String {
        std::fs::read_to_string(dir().join(name)).expect("fixture")
    }
    pub fn fixture(name: &str) -> serde_json::Value {
        serde_json::from_str(&fixture_text(name)).expect("fixture json")
    }
}

#[cfg(test)]
mod auth_tests {
    use super::auth::*;
    use super::client::{TidalClient, TidalClientDeps};
    use super::config::TidalConfig;
    use crate::clock::manual::ManualClock;
    use crate::http::fake::{Call, FakeHttp, json};
    use crate::secrets::{MemorySecrets, SecretStore};
    use base64::Engine;
    use parking_lot::Mutex;
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};
    use std::collections::HashMap;
    use std::sync::Arc;
    use valence_import::source::{CancelToken, SourceError, SourceErrorKind};

    const NOW: u64 = 1_700_000_000_000;

    fn cfg() -> TidalConfig {
        TidalConfig { api_v1: "https://api.test/v1".into(), auth_base: "https://auth.test/v1/oauth2".into(), ..Default::default() }
    }

    fn form(c: &Call) -> HashMap<String, String> {
        url::form_urlencoded::parse(c.body.as_bytes()).into_owned().collect()
    }

    fn auth_with(
        http: Arc<FakeHttp>,
        secrets: Arc<MemorySecrets>,
        opener: LoginOpener,
        on_change: Option<crate::tidal::StatusCallback>,
    ) -> TidalAuth {
        TidalAuth::new(TidalAuthDeps { cfg: cfg(), secrets, http, open_login: opener, clock: ManualClock::new(NOW), on_change })
    }

    fn login_routes() -> Arc<FakeHttp> {
        FakeHttp::one(|c| match c.url.as_str() {
            "https://auth.test/v1/oauth2/token" => Some(json(
                200,
                &json!({ "access_token": "acc", "refresh_token": "ref", "token_type": "Bearer", "expires_in": 7200, "user_id": 42 }),
            )),
            u if u.starts_with("https://api.test/v1/sessions") => {
                Some(json(200, &json!({ "sessionId": "s-1", "userId": 42, "countryCode": "NO" })))
            }
            _ => None,
        })
    }

    #[test]
    fn pkce_matches_rfc7636_appendix_b() {
        let bytes = [
            116, 24, 223, 180, 151, 153, 224, 37, 79, 250, 96, 125, 216, 173, 187, 186, 22, 212, 37, 77, 105, 214, 191, 240, 91, 88, 5, 88,
            83, 132, 141, 121,
        ];
        assert_eq!(
            create_pkce(Some(&bytes)),
            ("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk".to_string(), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM".to_string())
        );
        let (v, _) = create_pkce(None);
        assert_eq!(v.len(), 43);
        assert!(v.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
    }

    #[test]
    fn builds_the_android_login_url() {
        let c = TidalConfig::default();
        let u = url::Url::parse(&build_login_url(&c, "CH", "abc123")).unwrap();
        assert_eq!(format!("{}{}", u.origin().ascii_serialization(), u.path()), "https://login.tidal.com/authorize");
        let q: HashMap<String, String> = u.query_pairs().into_owned().collect();
        let want: HashMap<String, String> = [
            ("response_type", "code"),
            ("redirect_uri", "https://tidal.com/android/login/auth"),
            ("client_id", &c.client_id()),
            ("lang", "EN"),
            ("appMode", "android"),
            ("client_unique_key", "abc123"),
            ("code_challenge", "CH"),
            ("code_challenge_method", "S256"),
            ("restrict_signup", "true"),
        ]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        assert_eq!(q, want);
    }

    #[test]
    fn captures_the_code_only_from_the_redirect() {
        let r = "https://tidal.com/android/login/auth";
        assert_eq!(extract_auth_code("https://tidal.com/android/login/auth?code=XYZ&lang=EN", r), Some(CodeCapture::Code("XYZ".into())));
        assert_eq!(extract_auth_code("https://www.tidal.com/android/login/auth?code=XYZ", r), Some(CodeCapture::Code("XYZ".into())));
        assert_eq!(
            extract_auth_code("https://tidal.com/android/login/auth?error=access_denied&error_description=Nope", r),
            Some(CodeCapture::Error("Nope".into()))
        );
        assert_eq!(
            extract_auth_code("https://tidal.com/android/login/auth", r),
            Some(CodeCapture::Error("no authorization code in redirect".into()))
        );
        assert_eq!(extract_auth_code("https://login.tidal.com/authorize?code=XYZ", r), None);
        assert_eq!(extract_auth_code("https://tidal.com/android/login/authx?code=XYZ", r), None);
        assert_eq!(extract_auth_code("http://tidal.com/android/login/auth?code=XYZ", r), None);
        assert_eq!(extract_auth_code("not a url", r), None);
    }

    #[test]
    fn persists_a_stable_client_unique_key() {
        let secrets = MemorySecrets::new();
        let auth = auth_with(login_routes(), secrets.clone(), Arc::new(|_, _| Ok("c".into())), None);
        let k = auth.client_unique_key();
        assert_eq!(k.len(), 16);
        assert!(k.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(auth.client_unique_key(), k);
        assert_eq!(secrets.get(UNIQUE_KEY), Some(k));
    }

    #[test]
    fn logs_in_exchanging_the_code_with_the_matching_verifier() {
        let secrets = MemorySecrets::new();
        let http = login_routes();
        let challenge = Arc::new(Mutex::new(String::new()));
        let ch = challenge.clone();
        let auth = auth_with(
            http.clone(),
            secrets.clone(),
            Arc::new(move |url, _| {
                let u = url::Url::parse(url).unwrap();
                *ch.lock() = u.query_pairs().find(|(k, _)| k == "code_challenge").unwrap().1.into_owned();
                Ok("AUTH-CODE".into())
            }),
            None,
        );
        let s = auth.login().unwrap();
        assert_eq!(s, super::TidalStatus { logged_in: true, user_id: Some("42".into()), country_code: Some("NO".into()) });
        let calls = http.calls();
        let post = form(&calls[0]);
        assert_eq!(calls[0].method, crate::http::Method::Post);
        assert_eq!(calls[0].header("content-type"), Some("application/x-www-form-urlencoded"));
        assert_eq!(post["code"], "AUTH-CODE");
        assert_eq!(post["client_id"], cfg().client_id());
        assert_eq!(post["grant_type"], "authorization_code");
        assert_eq!(post["redirect_uri"], cfg().redirect_uri);
        assert_eq!(post["client_unique_key"], auth.client_unique_key());
        let verifier = &post["code_verifier"];
        assert_eq!(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes())), *challenge.lock());
        assert_eq!(calls[1].header("authorization"), Some("Bearer acc"));
        let stored: Value = serde_json::from_str(&secrets.get(TOKENS_KEY).unwrap()).unwrap();
        assert_eq!(stored["accessToken"], "acc");
        assert_eq!(stored["refreshToken"], "ref");
        assert_eq!(stored["userId"], "42");
        assert_eq!(stored["countryCode"], "NO");
        assert_eq!(stored["sessionId"], "s-1");
        assert_eq!(stored["expiresAt"].as_f64(), Some((NOW + 7_200_000) as f64));
        assert_eq!(auth.access_token().unwrap(), "acc");
    }

    #[test]
    fn failed_exchange_is_auth_and_logout_clears() {
        let http = FakeHttp::one(|_| Some(json(400, &json!({ "error": "invalid_grant", "error_description": "Code expired" }))));
        let auth = auth_with(http, MemorySecrets::new(), Arc::new(|_, _| Ok("bad".into())), None);
        assert_eq!(auth.login().unwrap_err().kind, SourceErrorKind::Auth);
        assert!(!auth.status().logged_in);

        let secrets = MemorySecrets::new();
        let changes = Arc::new(Mutex::new(Vec::new()));
        let ch = changes.clone();
        let auth = auth_with(
            login_routes(),
            secrets.clone(),
            Arc::new(|_, _| Ok("c".into())),
            Some(Arc::new(move |s| ch.lock().push(s.logged_in))),
        );
        auth.login().unwrap();
        auth.logout();
        assert_eq!(secrets.get(TOKENS_KEY), None);
        assert!(!auth.status().logged_in);
        assert_eq!(*changes.lock(), vec![true, false]);
        assert_eq!(auth.access_token().unwrap_err().kind, SourceErrorKind::Auth);
    }

    // ---- client + auth refresh ----

    const EXPIRED: &str = r#"{"status":401,"subStatus":11003,"userMessage":"The token has expired. (Expired on time)"}"#;

    fn tokens(expires_at: u64) -> String {
        json!({ "accessToken": "old-access", "refreshToken": "refresh-1", "tokenType": "Bearer", "expiresAt": expires_at, "userId": "42", "countryCode": "US", "clientId": "client-x", "clientSecret": "secret-x" }).to_string()
    }

    struct Setup {
        secrets: Arc<MemorySecrets>,
        http: Arc<FakeHttp>,
        auth: Arc<TidalAuth>,
        client: TidalClient,
    }

    impl Setup {
        fn posts(&self) -> Vec<HashMap<String, String>> {
            self.http.calls().iter().filter(|c| c.url.as_str() == "https://auth.test/v1/oauth2/token").map(form).collect()
        }
        fn stored(&self) -> Option<Value> {
            self.secrets.get(TOKENS_KEY).map(|s| serde_json::from_str(&s).unwrap())
        }
        fn album_auths(&self) -> Vec<String> {
            self.http
                .calls()
                .iter()
                .filter(|c| c.path() == "/v1/albums/1")
                .map(|c| c.header("authorization").unwrap().to_string())
                .collect()
        }
    }

    fn setup(initial: String, token_route: Option<Box<dyn Fn() -> crate::http::Response + Send + Sync>>, album_ok: bool) -> Setup {
        let secrets = MemorySecrets::with(&[(TOKENS_KEY, &initial)]);
        let issued = Arc::new(Mutex::new(0));
        let http = FakeHttp::one(move |c| {
            if c.url.as_str() == "https://auth.test/v1/oauth2/token" {
                if let Some(r) = &token_route {
                    return Some(r());
                }
                let mut n = issued.lock();
                *n += 1;
                return Some(json(
                    200,
                    &json!({ "access_token": format!("new-access-{n}"), "refresh_token": format!("refresh-{}", *n + 1), "token_type": "Bearer", "expires_in": 3600 }),
                ));
            }
            if c.path() != "/v1/albums/1" {
                return None;
            }
            let fresh = c.header("authorization").unwrap_or("").starts_with("Bearer new-access");
            Some(if fresh && album_ok { json(200, &json!({ "id": 1 })) } else { crate::http::Response::new(401, "", vec![], EXPIRED) })
        });
        let clock = ManualClock::new(NOW);
        let auth = Arc::new(TidalAuth::new(TidalAuthDeps {
            cfg: cfg(),
            secrets: secrets.clone(),
            http: http.clone(),
            open_login: Arc::new(|_, _| Err(SourceError::new(SourceErrorKind::Auth, "no"))),
            clock: clock.clone(),
            on_change: None,
        }));
        let client = TidalClient::new(TidalClientDeps {
            cfg: cfg(),
            auth: auth.clone(),
            http: http.clone(),
            clock,
            cache_ttl_ms: 0,
            on_abuse: None,
        });
        Setup { secrets, http, auth, client }
    }

    fn get(s: &Setup) -> Result<Value, SourceError> {
        s.client.get_value("albums/1", &[], super::client::Base::V1, false, &CancelToken::new())
    }

    #[test]
    fn refreshes_once_and_persists_the_rotated_token() {
        let s = setup(tokens(NOW + 3_600_000), None, true);
        assert_eq!(get(&s).unwrap(), json!({ "id": 1 }));
        let posts = s.posts();
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0]["grant_type"], "refresh_token");
        assert_eq!(posts[0]["refresh_token"], "refresh-1");
        assert_eq!(posts[0]["client_id"], "client-x");
        assert_eq!(posts[0]["client_secret"], "secret-x");
        assert_eq!(s.album_auths(), vec!["Bearer old-access", "Bearer new-access-1"]);
        let st = s.stored().unwrap();
        assert_eq!(st["accessToken"], "new-access-1");
        assert_eq!(st["refreshToken"], "refresh-2");
        assert_eq!(st["expiresAt"].as_f64(), Some((NOW + 3_600_000) as f64));
    }

    #[test]
    fn keeps_the_old_refresh_token_when_not_rotated() {
        let s = setup(
            tokens(NOW + 3_600_000),
            Some(Box::new(|| json(200, &json!({ "access_token": "new-access-z", "token_type": "Bearer", "expires_in": 60 })))),
            true,
        );
        get(&s).unwrap();
        let st = s.stored().unwrap();
        assert_eq!(st["accessToken"], "new-access-z");
        assert_eq!(st["refreshToken"], "refresh-1");
    }

    #[test]
    fn single_flights_concurrent_refreshes() {
        let s = setup(tokens(NOW + 3_600_000), None, true);
        std::thread::scope(|sc| {
            for _ in 0..3 {
                sc.spawn(|| get(&s).unwrap());
            }
        });
        assert_eq!(s.posts().len(), 1);
        assert_eq!(s.stored().unwrap()["refreshToken"], "refresh-2");
    }

    #[test]
    fn refreshes_proactively_before_expiry() {
        let s = setup(tokens(NOW + 30_000), None, true);
        get(&s).unwrap();
        assert_eq!(s.posts().len(), 1);
        assert_eq!(s.album_auths().len(), 1);
    }

    #[test]
    fn auth_when_still_expired_after_refresh() {
        let s = setup(tokens(NOW + 3_600_000), None, false);
        assert_eq!(get(&s).unwrap_err().kind, SourceErrorKind::Auth);
        assert_eq!(s.album_auths().len(), 2);
    }

    #[test]
    fn auth_and_cleared_when_the_refresh_token_is_rejected() {
        let s = setup(
            tokens(NOW + 3_600_000),
            Some(Box::new(|| json(400, &json!({ "error": "invalid_grant", "error_description": "Refresh token expired" })))),
            true,
        );
        assert_eq!(get(&s).unwrap_err().kind, SourceErrorKind::Auth);
        assert_eq!(s.stored(), None);
        assert_eq!(s.auth.status(), super::TidalStatus { logged_in: false, user_id: None, country_code: None });
    }
}

#[cfg(test)]
mod e2e_tests;
