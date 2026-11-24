//! Static TIDAL endpoints and client identity. Credentials mirror python-tidal (EbbLabs/python-tidal,
//! tidalapi/session.py @ e575e33, 2026-10-13); TIDAL rotates them, so settings can override.

use std::sync::Arc;

pub const SETTING_CLIENT_ID: &str = "tidal.clientId";
pub const SETTING_CLIENT_SECRET: &str = "tidal.clientSecret";

/// Reads a string setting (the rotating client pair). `Arc<Settings>` implements it.
pub trait SettingLookup: Send + Sync {
    fn string(&self, key: &str) -> Option<String>;
}

impl SettingLookup for valence_core::Settings {
    fn string(&self, key: &str) -> Option<String> {
        self.get(key).and_then(|v| v.as_str().map(str::to_string))
    }
}

#[derive(Clone)]
pub struct TidalConfig {
    pub api_v1: String,
    pub api_v2: String,
    pub auth_base: String,
    pub login_base: String,
    pub redirect_uri: String,
    pub(crate) default_client_id: String,
    pub(crate) default_client_secret: String,
    pub user_agent: String,
    pub client_version: String,
    pub locale: String,
    pub image_base: String,
    pub scope: String,
    pub(crate) settings: Option<Arc<dyn SettingLookup>>,
}

pub const IMAGE_BASE: &str = "https://resources.tidal.com/images";

impl Default for TidalConfig {
    fn default() -> Self {
        TidalConfig {
            api_v1: "https://api.tidal.com/v1".into(),
            api_v2: "https://api.tidal.com/v2".into(),
            auth_base: "https://auth.tidal.com/v1/oauth2".into(),
            login_base: "https://login.tidal.com".into(),
            redirect_uri: "https://tidal.com/android/login/auth".into(),
            // PKCE client (python-tidal `client_id_pkce` / `client_secret_pkce`)
            default_client_id: "6BDSRdpK9hqEBTgU".into(),
            default_client_secret: "xeuPmY7nbpZ9IIbLAcQ93shka1VNheUAqN6IcszjTG8=".into(),
            user_agent:
                "Mozilla/5.0 (Linux; Android 12; wv) AppleWebKit/537.36 (KHTML, like Gecko) Version/4.0 Chrome/91.0.4472.114 Safari/537.36"
                    .into(),
            client_version: "2025.7.16".into(),
            locale: "en_US".into(),
            image_base: IMAGE_BASE.into(),
            scope: "r_usr+w_usr+w_sub".into(),
            settings: None,
        }
    }
}

impl TidalConfig {
    /// Defaults whose client pair follows the `tidal.clientId` / `tidal.clientSecret` settings live,
    /// so a rotated pair takes effect on the next request.
    pub fn with_settings(mut self, settings: Arc<dyn SettingLookup>) -> Self {
        self.settings = Some(settings);
        self
    }

    /// Overrides the built-in client pair (tests).
    pub fn with_client(mut self, id: &str, secret: &str) -> Self {
        self.default_client_id = id.into();
        self.default_client_secret = secret.into();
        self
    }

    fn live(&self, key: &str, fallback: &str) -> String {
        self.settings
            .as_ref()
            .and_then(|s| s.string(key))
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| fallback.to_string())
    }

    pub fn client_id(&self) -> String {
        self.live(SETTING_CLIENT_ID, &self.default_client_id)
    }

    pub fn client_secret(&self) -> String {
        self.live(SETTING_CLIENT_SECRET, &self.default_client_secret)
    }
}

/// Image size for [`image_url`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageSize {
    Origin,
    Px(u32),
}

/// Image URL for a TIDAL image uuid (dashes become path separators).
pub fn image_url(uuid: Option<&str>, size: ImageSize) -> Option<String> {
    let uuid = uuid.filter(|u| !u.is_empty())?;
    let path = uuid.replace('-', "/");
    Some(match size {
        ImageSize::Origin => format!("{IMAGE_BASE}/{path}/origin.jpg"),
        ImageSize::Px(n) => format!("{IMAGE_BASE}/{path}/{n}x{n}.jpg"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use parking_lot::Mutex;
    use std::collections::HashMap;

    struct Mem(Mutex<HashMap<String, String>>);
    impl SettingLookup for Mem {
        fn string(&self, key: &str) -> Option<String> {
            self.0.lock().get(key).cloned()
        }
    }

    #[test]
    fn settings_override_the_rotating_client_pair() {
        let mem = Arc::new(Mem(Mutex::new(HashMap::new())));
        let c = TidalConfig::default().with_settings(mem.clone());
        assert_eq!(c.client_id(), "6BDSRdpK9hqEBTgU");
        mem.0.lock().insert(SETTING_CLIENT_ID.into(), "rotated-id".into());
        mem.0.lock().insert(SETTING_CLIENT_SECRET.into(), " rotated-secret ".into());
        assert_eq!(c.client_id(), "rotated-id");
        assert_eq!(c.client_secret(), "rotated-secret");
        mem.0.lock().insert(SETTING_CLIENT_ID.into(), "   ".into());
        assert_eq!(c.client_id(), "6BDSRdpK9hqEBTgU");
    }
}
