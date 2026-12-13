//! Login windows (the Electron build's `BrowserWindow` on a session partition). A source asks for a
//! window at a URL and gets back either the URL of an intercepted navigation (TIDAL's PKCE redirect,
//! never actually loaded) or the cookies once a predicate says the login is done (Bandcamp's
//! `identity` cookie). Each source has its own persistent browser profile under the data folder.
//!
//! The real implementation is [`WebViewLogin`]: WebView2 through `wry`, in a `tao` window on a
//! dedicated thread with its own event loop, so it never touches the GPUI main thread. Services
//! take an `Arc<dyn LoginWindow>`, so tests use fakes.

use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

/// A cookie as the browser had it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CookieRecord {
    pub name: String,
    pub value: String,
    /// As set, e.g. ".bandcamp.com" (leading dot = domain cookie).
    pub domain: String,
    pub path: String,
    /// Unix seconds; None for a session cookie.
    pub expires: Option<i64>,
    pub secure: bool,
    pub http_only: bool,
}

pub type UrlPredicate = Arc<dyn Fn(&str) -> bool + Send + Sync>;
pub type CookiePredicate = Arc<dyn Fn(&[CookieRecord]) -> bool + Send + Sync>;

pub struct LoginRequest {
    pub title: String,
    pub url: String,
    pub width: u32,
    pub height: u32,
    /// None keeps the browser's own user agent.
    pub user_agent: Option<String>,
    /// Persistent browser profile for this source.
    pub profile_dir: PathBuf,
    /// Wipe the profile's cookies and storage before loading (after a logout).
    pub clear_first: bool,
    /// Navigations (including redirects) matching this are cancelled and end the login with
    /// [`LoginOutcome::Redirect`].
    pub intercept: Option<UrlPredicate>,
    /// Checked against the profile's cookies about every 1.5 s; true ends the login with
    /// [`LoginOutcome::Cookies`].
    pub done_when: Option<CookiePredicate>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LoginOutcome {
    /// The intercepted navigation URL.
    Redirect(String),
    /// Every cookie of the profile once `done_when` held.
    Cookies(Vec<CookieRecord>),
    /// The user closed the window; the profile's cookies at that moment.
    Closed(Vec<CookieRecord>),
}

pub trait LoginWindow: Send + Sync {
    /// Shows the window and blocks until the login ends. `Err` when no window could be shown.
    fn open(&self, req: LoginRequest) -> Result<LoginOutcome, String>;
}

/// The platform login window.
pub fn default_login_window() -> Arc<dyn LoginWindow> {
    Arc::new(WebViewLogin)
}

/// WebView2 login windows (Windows). Other platforms report that logging in isn't available.
pub struct WebViewLogin;

#[cfg(not(windows))]
impl LoginWindow for WebViewLogin {
    fn open(&self, _req: LoginRequest) -> Result<LoginOutcome, String> {
        Err("Logging in needs a browser window, which this build only has on Windows".into())
    }
}

#[cfg(windows)]
impl LoginWindow for WebViewLogin {
    fn open(&self, req: LoginRequest) -> Result<LoginOutcome, String> {
        let (tx, rx) = crossbeam_channel::bounded(1);
        win::send(win::Cmd::Open(Box::new(req), tx))?;
        rx.recv().map_err(|_| "The login window closed unexpectedly".to_string())?
    }
}

#[cfg(windows)]
mod win {
    use std::collections::HashMap;
    use std::time::{Duration, Instant};

    use crossbeam_channel::Sender;
    use parking_lot::Mutex;
    use tao::dpi::LogicalSize;
    use tao::event::{Event, WindowEvent};
    use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget};
    use tao::platform::run_return::EventLoopExtRunReturn;
    use tao::platform::windows::EventLoopBuilderExtWindows;
    use tao::window::{Window, WindowBuilder, WindowId};
    use wry::{NewWindowResponse, WebContext, WebView, WebViewBuilder};

    use super::{CookieRecord, LoginOutcome, LoginRequest};

    const POLL: Duration = Duration::from_millis(1500);

    pub enum Cmd {
        Open(Box<LoginRequest>, Sender<Result<LoginOutcome, String>>),
        Intercepted(WindowId, String),
        Navigate(WindowId, String),
    }

    struct Session {
        // Field order is drop order: the webview goes before its window and profile.
        webview: WebView,
        _window: Window,
        _context: WebContext,
        req: Box<LoginRequest>,
        reply: Sender<Result<LoginOutcome, String>>,
    }

    static PROXY: Mutex<Option<EventLoopProxy<Cmd>>> = Mutex::new(None);

    /// Hands a command to the login thread, starting it on first use.
    pub fn send(cmd: Cmd) -> Result<(), String> {
        let mut guard = PROXY.lock();
        if guard.is_none() {
            let (tx, rx) = crossbeam_channel::bounded(1);
            std::thread::Builder::new()
                .name("valence-login".into())
                .spawn(move || run(tx))
                .map_err(|e| format!("Could not start the login window: {e}"))?;
            let proxy = rx.recv().map_err(|_| "Could not start the login window".to_string())?;
            *guard = Some(proxy);
        }
        let proxy = guard.as_ref().ok_or("Could not start the login window")?;
        proxy.send_event(cmd).map_err(|_| "The login window thread stopped".to_string())
    }

    fn run(ready: Sender<EventLoopProxy<Cmd>>) {
        let mut event_loop = EventLoopBuilder::<Cmd>::with_user_event().with_any_thread(true).with_dpi_aware(false).build();
        if ready.send(event_loop.create_proxy()).is_err() {
            return;
        }
        let proxy = event_loop.create_proxy();
        let mut sessions: HashMap<WindowId, Session> = HashMap::new();
        let mut next_poll = Instant::now() + POLL;
        event_loop.run_return(move |event, target, control_flow| {
            match event {
                Event::UserEvent(Cmd::Open(req, reply)) => match open(target, &proxy, &req) {
                    Ok((window, webview, context)) => {
                        sessions.insert(window.id(), Session { webview, _window: window, _context: context, req, reply });
                    }
                    Err(e) => {
                        let _ = reply.send(Err(e));
                    }
                },
                Event::UserEvent(Cmd::Intercepted(id, url)) => {
                    if let Some(s) = sessions.remove(&id) {
                        let _ = s.reply.send(Ok(LoginOutcome::Redirect(url)));
                    }
                }
                Event::UserEvent(Cmd::Navigate(id, url)) => {
                    if let Some(s) = sessions.get(&id) {
                        let _ = s.webview.load_url(&url);
                    }
                }
                Event::WindowEvent { window_id, event: WindowEvent::CloseRequested, .. } => {
                    if let Some(s) = sessions.remove(&window_id) {
                        let cookies = cookies(&s.webview);
                        let _ = s.reply.send(Ok(LoginOutcome::Closed(cookies)));
                    }
                }
                _ => {}
            }
            if Instant::now() >= next_poll {
                next_poll = Instant::now() + POLL;
                let done: Vec<WindowId> = sessions
                    .iter()
                    .filter(|(_, s)| s.req.done_when.as_ref().is_some_and(|f| f(&cookies(&s.webview))))
                    .map(|(id, _)| *id)
                    .collect();
                for id in done {
                    if let Some(s) = sessions.remove(&id) {
                        let all = cookies(&s.webview);
                        let _ = s.reply.send(Ok(LoginOutcome::Cookies(all)));
                    }
                }
            }
            *control_flow = ControlFlow::WaitUntil(next_poll);
        });
    }

    fn open(
        target: &EventLoopWindowTarget<Cmd>,
        proxy: &EventLoopProxy<Cmd>,
        req: &LoginRequest,
    ) -> Result<(Window, WebView, WebContext), String> {
        let _ = std::fs::create_dir_all(&req.profile_dir);
        let window = WindowBuilder::new()
            .with_title(req.title.clone())
            .with_inner_size(LogicalSize::new(f64::from(req.width), f64::from(req.height)))
            .build(target)
            .map_err(|e| format!("Could not open the login window: {e}"))?;
        let id = window.id();
        let mut context = WebContext::new(Some(req.profile_dir.clone()));
        let nav_proxy = proxy.clone();
        let intercept = req.intercept.clone();
        let popup_proxy = proxy.clone();
        let mut b = WebViewBuilder::new_with_web_context(&mut context)
            .with_url(req.url.clone())
            .with_navigation_handler(move |url: String| {
                if intercept.as_ref().is_some_and(|f| f(&url)) {
                    let _ = nav_proxy.send_event(Cmd::Intercepted(id, url));
                    return false;
                }
                true
            })
            // Sign-in popups (e.g. "Log in with Google") open in the same window.
            .with_new_window_req_handler(move |url: String, _| {
                if url.starts_with("https://") {
                    let _ = popup_proxy.send_event(Cmd::Navigate(id, url));
                }
                NewWindowResponse::Deny
            });
        if let Some(ua) = &req.user_agent {
            b = b.with_user_agent(ua.clone());
        }
        let webview = b.build(&window).map_err(|e| format!("Could not open the login page (is the WebView2 runtime installed?): {e}"))?;
        if req.clear_first {
            let _ = webview.clear_all_browsing_data();
            let _ = webview.load_url(&req.url);
        }
        Ok((window, webview, context))
    }

    fn cookies(webview: &WebView) -> Vec<CookieRecord> {
        webview
            .cookies()
            .unwrap_or_default()
            .into_iter()
            .map(|c| CookieRecord {
                name: c.name().to_string(),
                value: c.value().to_string(),
                domain: c.domain().unwrap_or("").to_string(),
                path: c.path().unwrap_or("/").to_string(),
                expires: c.expires_datetime().map(|t| t.unix_timestamp()),
                secure: c.secure().unwrap_or(false),
                http_only: c.http_only().unwrap_or(false),
            })
            .collect()
    }
}
