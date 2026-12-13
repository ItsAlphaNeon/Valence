//! The download sources as the UI sees them (port of `tidal-state.ts`, `bandcamp-state.ts`,
//! `rips-state.ts` and the queue half of `source-kit.tsx`): sign-in status, which releases are
//! queued or downloading, and the download actions with their toasts. Views observe [`model`] and
//! the import model; every service call runs on its own thread (they block on the network, and a
//! login waits for its window).

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::StreamExt;
use gpui::{App, AppContext, Entity, Global, SharedString};
use valence_core::model::SourceKind;
use valence_import::queue::{JobInfo, JobStatus};
use valence_import::source::{SourceError, SourceErrorKind};
use valence_sources::bandcamp::BandcampStatus;
use valence_sources::tidal::{TidalDownloadKind, TidalDownloadRequest, TidalStatus};
use valence_sources::youtube::YoutubeStatus;
use valence_sources::{QueueState, SourceEvent};

use crate::backend::Sources;
use crate::imports;
use crate::state::{self, Callback, ImportTab, Route, ToastKind, app_state, backend};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Src {
    Tidal,
    Bandcamp,
    Hqrip,
    Youtube,
}

impl Src {
    pub fn label(self) -> &'static str {
        match self {
            Src::Tidal => "TIDAL",
            Src::Bandcamp => "Bandcamp",
            Src::Hqrip => "Google Drive",
            Src::Youtube => "YouTube",
        }
    }
    pub fn key(self) -> &'static str {
        match self {
            Src::Tidal => "tidal",
            Src::Bandcamp => "bandcamp",
            Src::Hqrip => "hqrip",
            Src::Youtube => "youtube",
        }
    }
    fn kind(self) -> SourceKind {
        match self {
            Src::Tidal => SourceKind::Tidal,
            Src::Bandcamp => SourceKind::Bandcamp,
            Src::Hqrip => SourceKind::Hqrip,
            Src::Youtube => SourceKind::Youtube,
        }
    }
}

/// A login session: the status (None until first read), a read error, a login in progress, and an
/// epoch bumped on every fresh login so pages stuck on an auth error reload.
pub struct Session<S> {
    pub status: Option<S>,
    pub error: Option<SourceError>,
    pub logging_in: bool,
    pub epoch: u64,
}

impl<S> Default for Session<S> {
    fn default() -> Self {
        Session { status: None, error: None, logging_in: false, epoch: 0 }
    }
}

pub(crate) trait LoggedIn {
    fn logged_in(&self) -> bool;
}
impl LoggedIn for TidalStatus {
    fn logged_in(&self) -> bool {
        self.logged_in
    }
}
impl LoggedIn for BandcampStatus {
    fn logged_in(&self) -> bool {
        self.logged_in
    }
}

impl<S: LoggedIn> Session<S> {
    /// Logged-out → logged-in, or an explicit login (`since` = the epoch when it started) that no
    /// status event already counted, bumps the epoch.
    fn set(&mut self, status: S, since: Option<u64>) {
        let bump = status.logged_in()
            && match since {
                Some(e) => self.epoch == e,
                None => !self.status.as_ref().is_some_and(|s| s.logged_in()),
            };
        if bump {
            self.epoch += 1;
        }
        self.status = Some(status);
        self.error = None;
    }
}

struct Pending {
    id: u64,
    keys: Vec<String>,
    job_ids: Vec<String>,
    at: Instant,
}

/// How long a requested download counts as queued before its job shows up in the job list.
const PENDING_GRACE: Duration = Duration::from_secs(15);

#[derive(Default)]
pub struct SourcesModel {
    pub tidal: Session<TidalStatus>,
    pub bandcamp: Session<BandcampStatus>,
    /// Bumped on `bandcamp:collection-updated` (the collection re-reads).
    pub bandcamp_rev: u64,
    /// Bumped when rip folder details arrive (the catalog re-reads).
    pub rips_rev: u64,
    pub youtube: Option<YoutubeStatus>,
    pub youtube_busy: bool,
    /// Abuse signals seen in this window, in case the paused-sources event is late.
    pub notices: HashMap<Src, String>,
    pending: Vec<Pending>,
    next_pending: u64,
}

struct Handle(Entity<SourcesModel>);
impl Global for Handle {}

pub fn model(cx: &App) -> Entity<SourcesModel> {
    cx.global::<Handle>().0.clone()
}

pub fn service(cx: &App) -> Option<Arc<Sources>> {
    backend(cx).sources.clone()
}

/// Runs `f` on a thread of its own (service calls block on the network, logins on a window).
pub fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> futures::channel::oneshot::Receiver<T> {
    let (tx, rx) = futures::channel::oneshot::channel();
    let spawned = std::thread::Builder::new().name("valence-source-call".into()).spawn(move || {
        let _ = tx.send(f());
    });
    if let Err(e) = spawned {
        tracing::warn!("could not start a source call: {e}");
    }
    rx
}

/// Calls the sources off the UI thread, then `done` on it (nothing happens on generated data).
/// Runs after an action finishes.
pub type Done = Box<dyn FnOnce(&mut App)>;
/// Runs after an action finishes; `true` when it succeeded.
pub type DoneOk = Box<dyn FnOnce(bool, &mut App)>;

pub fn call<T: Send + 'static>(cx: &mut App, f: impl FnOnce(&Sources) -> T + Send + 'static, done: impl FnOnce(T, &mut App) + 'static) {
    let Some(s) = service(cx) else { return };
    let rx = blocking(move || f(&s));
    cx.spawn(async move |cx| {
        if let Ok(v) = rx.await {
            let _ = cx.update(|cx| done(v, cx));
        }
    })
    .detach();
}

pub fn init(cx: &mut App) {
    let m = cx.new(|_| SourcesModel::default());
    cx.set_global(Handle(m.clone()));
    let Some(s) = service(cx) else { return };
    refresh_tidal(cx);
    refresh_bandcamp(cx);
    call(cx, |s| s.youtube.status(), |st, cx| set_youtube(cx, st));

    let mut rx = state::forward(s.events.clone());
    cx.spawn(async move |cx| {
        while let Some(ev) = rx.next().await {
            let r = cx.update(|cx| match ev {
                SourceEvent::TidalStatus(st) => m.update(cx, |m, cx| {
                    m.tidal.set(st, None);
                    cx.notify();
                }),
                SourceEvent::BandcampStatus(st) => m.update(cx, |m, cx| {
                    m.bandcamp.set(st, None);
                    cx.notify();
                }),
                SourceEvent::BandcampCollectionUpdated => {
                    m.update(cx, |m, cx| {
                        m.bandcamp_rev += 1;
                        cx.notify();
                    });
                    refresh_bandcamp(cx);
                }
                SourceEvent::HqripCatalogUpdated => m.update(cx, |m, cx| {
                    m.rips_rev += 1;
                    cx.notify();
                }),
                SourceEvent::YoutubeStatus(st) => set_youtube(cx, *st),
            });
            if r.is_err() {
                break;
            }
        }
    })
    .detach();
}

fn set_youtube(cx: &mut App, st: YoutubeStatus) {
    model(cx).update(cx, |m, cx| {
        m.youtube = Some(st);
        cx.notify();
    });
}

pub fn refresh_tidal(cx: &mut App) {
    call(
        cx,
        |s| s.tidal.status(),
        |st, cx| {
            model(cx).update(cx, |m, cx| {
                m.tidal.set(st, None);
                cx.notify();
            })
        },
    );
}

pub fn refresh_bandcamp(cx: &mut App) {
    call(
        cx,
        |s| s.bandcamp.status(),
        |st, cx| {
            model(cx).update(cx, |m, cx| {
                m.bandcamp.set(st, None);
                cx.notify();
            })
        },
    );
}

// ---- queue state ----

fn active(j: &JobInfo) -> bool {
    matches!(j.status, JobStatus::Queued | JobStatus::Running)
}

fn pending_state(p: &Pending, jobs: &[JobInfo], now: Instant) -> Option<QueueState> {
    let mut seen = false;
    let mut st = None;
    for id in &p.job_ids {
        let Some(j) = jobs.iter().find(|j| &j.id == id) else { continue };
        seen = true;
        match j.status {
            JobStatus::Running => return Some(QueueState::Running),
            JobStatus::Queued => st = Some(QueueState::Queued),
            _ => {}
        }
    }
    if st.is_some() {
        return st;
    }
    (!seen && now.duration_since(p.at) < PENDING_GRACE).then_some(QueueState::Queued)
}

/// Live queued/downloading state of a release. `fallback` (what the service reported with the
/// summary) is trusted only while the job list is still empty.
pub fn queue_state(keys: &[String], fallback: Option<QueueState>, cx: &App) -> Option<QueueState> {
    let jobs = &imports::model(cx).read(cx).jobs;
    let m = model(cx).read(cx);
    let now = Instant::now();
    let mut found = None;
    for j in jobs.iter().filter(|j| active(j)) {
        if j.release_keys.iter().any(|k| keys.contains(k)) {
            if j.status == JobStatus::Running {
                return Some(QueueState::Running);
            }
            found = Some(QueueState::Queued);
        }
    }
    for p in m.pending.iter().filter(|p| p.keys.iter().any(|k| keys.contains(k))) {
        match pending_state(p, jobs, now) {
            Some(QueueState::Running) => return Some(QueueState::Running),
            Some(s) => found = Some(s),
            None => {}
        }
    }
    found.or(if jobs.is_empty() { fallback } else { None })
}

/// The active job behind a release (for its progress), running first.
pub fn queue_job(keys: &[String], cx: &App) -> Option<JobInfo> {
    let jobs = &imports::model(cx).read(cx).jobs;
    let m = model(cx).read(cx);
    let ids: Vec<&String> = m.pending.iter().filter(|p| p.keys.iter().any(|k| keys.contains(k))).flat_map(|p| p.job_ids.iter()).collect();
    let mut found: Option<&JobInfo> = None;
    for j in jobs.iter().filter(|j| active(j)) {
        if j.release_keys.iter().any(|k| keys.contains(k)) || ids.contains(&&j.id) {
            if j.status == JobStatus::Running {
                return Some(j.clone());
            }
            found = found.or(Some(j));
        }
    }
    found.cloned()
}

/// How many of these releases (e.g. a playlist's tracks) are queued / downloading.
pub fn queue_counts(key_sets: &[Vec<String>], cx: &App) -> (usize, usize) {
    let (mut q, mut r) = (0, 0);
    for keys in key_sets {
        match queue_state(keys, None, cx) {
            Some(QueueState::Running) => r += 1,
            Some(QueueState::Queued) => q += 1,
            None => {}
        }
    }
    (q, r)
}

pub fn is_active(key: &str, cx: &App) -> bool {
    queue_state(&[key.to_string()], None, cx).is_some()
}

/// Marks keys as queued right away (the click shows at once, before the service answers and the
/// job event arrives); [`confirm_pending`] ties it to its jobs, [`drop_pending`] takes it back.
pub fn add_pending(cx: &mut App, keys: Vec<String>, job_ids: Vec<String>) -> u64 {
    let m = model(cx);
    let id = m.update(cx, |m, cx| {
        let now = Instant::now();
        m.pending.retain(|p| now.duration_since(p.at) < Duration::from_secs(600));
        m.next_pending += 1;
        let id = m.next_pending;
        m.pending.push(Pending { id, keys, job_ids, at: now });
        cx.notify();
        id
    });
    expire_later(cx, m);
    id
}

/// Redraw once the grace period is over, so a request whose job never showed up stops looking queued.
fn expire_later(cx: &mut App, m: Entity<SourcesModel>) {
    cx.spawn(async move |cx| {
        cx.background_executor().timer(PENDING_GRACE + Duration::from_millis(50)).await;
        let _ = m.update(cx, |_, cx| cx.notify());
    })
    .detach();
}

pub fn confirm_pending(cx: &mut App, id: u64, keys: Vec<String>, job_ids: Vec<String>) {
    let m = model(cx);
    m.update(cx, |m, cx| {
        if let Some(p) = m.pending.iter_mut().find(|p| p.id == id) {
            for k in keys {
                if !p.keys.contains(&k) {
                    p.keys.push(k);
                }
            }
            p.job_ids = job_ids;
            p.at = Instant::now();
        }
        cx.notify();
    });
    expire_later(cx, m);
}

pub fn drop_pending(cx: &mut App, id: u64) {
    model(cx).update(cx, |m, cx| {
        m.pending.retain(|p| p.id != id);
        cx.notify();
    });
}

pub fn paused(src: Src, cx: &App) -> Option<String> {
    imports::model(cx).read(cx).paused.get(src.key()).cloned()
}

pub fn resume(cx: &mut App, src: Src) {
    let Some(svc) = imports::service(cx) else { return };
    let kind = src.kind();
    cx.spawn(async move |cx| {
        cx.background_spawn(async move { svc.resume_source(kind) }).await;
        let _ = cx.update(|cx| {
            model(cx).update(cx, |m, cx| {
                m.notices.remove(&src);
                cx.notify();
            });
            state::toast(cx, format!("{} downloads resumed", src.label()), ToastKind::Ok);
        });
    })
    .detach();
}

// ---- errors ----

pub struct ErrorCopy {
    pub kind: Option<SourceErrorKind>,
    pub title: String,
    pub detail: String,
}

/// User-facing copy for an error from a source (port of `describeSourceError`).
pub fn describe(src: Src, e: &SourceError) -> ErrorCopy {
    let s = src.label();
    let m = e.message.trim();
    let join = |a: String| format!("{a} {m}").trim().to_string();
    let (title, detail) = match e.kind {
        SourceErrorKind::Auth => (format!("Log in to {s} again"), join(format!("Your {s} session has expired or was signed out."))),
        SourceErrorKind::Abuse => {
            (format!("{s} paused downloads (possible account flag)"), join("Resume from Import once you've checked your account.".into()))
        }
        SourceErrorKind::RateLimit => (format!("{s} is rate limiting requests"), "Wait a minute and try again.".into()),
        SourceErrorKind::Network => (format!("Couldn't reach {s}"), join("Check your connection and try again.".into())),
        SourceErrorKind::Unavailable => ("Not available".into(), m.to_string()),
        SourceErrorKind::Drm => {
            ("Protected stream".into(), format!("{s} only offers a protected stream for this item; Valence never handles those."))
        }
        SourceErrorKind::Cancelled => ("Cancelled".into(), m.to_string()),
        _ => ("Something went wrong".into(), if m.is_empty() { "Something went wrong".into() } else { m.to_string() }),
    };
    ErrorCopy { kind: Some(e.kind), title, detail }
}

fn view_queue() -> (SharedString, Callback) {
    ("View Queue".into(), Rc::new(|_, cx: &mut App| state::navigate(cx, Route::Import { tab: Some(ImportTab::Queue), report: None })))
}

fn toast_with(cx: &mut App, text: String, kind: ToastKind, action: Option<(SharedString, Callback)>) {
    app_state(cx).update(cx, |s, cx| s.toast(text, kind, action, cx));
}

/// Toasts an error from a source (port of `reportSourceError`); auth errors offer `login`.
pub fn report(cx: &mut App, src: Src, e: &SourceError, login: Option<Callback>) -> ErrorCopy {
    let c = describe(src, e);
    match e.kind {
        SourceErrorKind::Abuse => {
            model(cx).update(cx, |m, cx| {
                m.notices.insert(src, c.detail.clone());
                cx.notify();
            });
            let open: Callback =
                Rc::new(|_, cx: &mut App| state::navigate(cx, Route::Import { tab: Some(ImportTab::Queue), report: None }));
            toast_with(cx, format!("{} — resume from Import", c.title), ToastKind::Error, Some(("Open Import".into(), open)));
        }
        SourceErrorKind::Auth => toast_with(cx, format!("{}.", c.title), ToastKind::Error, login.map(|f| ("Log in".into(), f))),
        SourceErrorKind::Cancelled => {
            toast_with(cx, if c.detail.is_empty() { "Cancelled".into() } else { c.detail.clone() }, ToastKind::Info, None)
        }
        SourceErrorKind::RateLimit => toast_with(cx, format!("{}. {}", c.title, c.detail), ToastKind::Error, None),
        SourceErrorKind::Unavailable => toast_with(cx, c.detail.clone(), ToastKind::Error, None),
        _ => toast_with(cx, format!("{}: {}", c.title, c.detail), ToastKind::Error, None),
    }
    c
}

fn queued_toast(cx: &mut App, src: Src, text: String) {
    let text = match paused(src, cx) {
        Some(_) => format!("{text} — {} downloads are paused", if src == Src::Hqrip { "rip" } else { src.label() }),
        None => text,
    };
    toast_with(cx, text, ToastKind::Ok, Some(view_queue()));
}

// ---- TIDAL ----

pub fn tidal_login(cx: &mut App) {
    let m = model(cx);
    let Some(since) = m.update(cx, |m, cx| {
        if m.tidal.logging_in {
            return None;
        }
        m.tidal.logging_in = true;
        cx.notify();
        Some(m.tidal.epoch)
    }) else {
        return;
    };
    call(
        cx,
        |s| s.tidal.login(),
        move |r, cx| {
            model(cx).update(cx, |m, cx| {
                m.tidal.logging_in = false;
                if let Ok(st) = &r {
                    m.tidal.set(st.clone(), Some(since));
                }
                cx.notify();
            });
            match r {
                Ok(st) if st.logged_in => state::toast(cx, "Logged in to TIDAL", ToastKind::Ok),
                Ok(_) => {}
                Err(e) if e.message.to_lowercase().contains("cancel") || e.kind == SourceErrorKind::Cancelled => {
                    state::toast(cx, "TIDAL login cancelled", ToastKind::Info)
                }
                Err(e) => {
                    report(cx, Src::Tidal, &e, None);
                }
            }
        },
    );
}

pub fn tidal_logout(cx: &mut App) {
    call(
        cx,
        |s| s.tidal.logout(),
        |st, cx| {
            model(cx).update(cx, |m, cx| {
                m.tidal.status = Some(st);
                cx.notify();
            });
            state::toast(cx, "Logged out of TIDAL", ToastKind::Info);
        },
    );
}

/// Reports a TIDAL failure; auth failures also re-read the status so the view can show the login.
pub fn tidal_error(cx: &mut App, e: &SourceError) {
    let c = report(cx, Src::Tidal, e, Some(Rc::new(|_, cx: &mut App| tidal_login(cx))));
    if c.kind == Some(SourceErrorKind::Auth) {
        refresh_tidal(cx);
    }
}

pub fn tidal_album_keys(id: &str, upc: Option<&str>) -> Vec<String> {
    let mut v = vec![format!("tidal:album:{id}")];
    if let Some(u) = upc.filter(|u| !u.is_empty()) {
        v.push(format!("upc:{u}"));
    }
    v
}

/// A track counts as queued when its own job or one for its whole album is active.
pub fn tidal_track_keys(id: &str, album: Option<&str>) -> Vec<String> {
    let mut v = vec![format!("tidal:track:{id}")];
    if let Some(a) = album {
        v.push(format!("tidal:album:{a}"));
    }
    v
}

pub fn tidal_playlist_key(uuid: &str) -> String {
    format!("tidal:playlist:{uuid}")
}

pub fn tidal_download_album(cx: &mut App, id: String, upc: Option<String>, title: String, only_missing: bool) {
    let req = TidalDownloadRequest { kind: TidalDownloadKind::Album, id: id.clone(), only_missing };
    let p = add_pending(cx, tidal_album_keys(&id, upc.as_deref()), vec![]);
    call(
        cx,
        move |s| s.tidal.download(&req),
        move |r, cx| match r {
            Ok(r) => {
                confirm_pending(cx, p, r.release_keys, vec![r.job_id]);
                queued_toast(
                    cx,
                    Src::Tidal,
                    if only_missing { format!("Queued missing tracks of {title}") } else { format!("Queued {title}") },
                );
            }
            Err(e) => {
                drop_pending(cx, p);
                tidal_error(cx, &e)
            }
        },
    );
}

/// `title` None: a pasted track link (the result's title is used).
pub fn tidal_download_track(cx: &mut App, id: String, title: Option<String>, done: Option<DoneOk>) {
    let req = TidalDownloadRequest { kind: TidalDownloadKind::Track, id: id.clone(), only_missing: false };
    let p = add_pending(cx, vec![format!("tidal:track:{id}")], vec![]);
    call(
        cx,
        move |s| s.tidal.download(&req),
        move |r, cx| {
            let ok = r.is_ok();
            match r {
                Ok(r) => {
                    confirm_pending(cx, p, r.release_keys, vec![r.job_id]);
                    let name = title.unwrap_or_else(|| r.title.trim_start_matches("TIDAL · ").to_string());
                    queued_toast(cx, Src::Tidal, format!("Queued {name}"));
                }
                Err(e) => {
                    drop_pending(cx, p);
                    tidal_error(cx, &e)
                }
            }
            if let Some(f) = done {
                f(ok, cx);
            }
        },
    );
}

/// "Queued 3 tracks · 9 already in library · 1 unavailable"
pub fn playlist_result_text(queued: u32, in_lib: u32, already_queued: u32, unavailable: u32) -> String {
    let n = |x: u32, one: &str| format!("{x} {one}{}", if x == 1 { "" } else { "s" });
    let mut parts = vec![if queued > 0 { format!("Queued {}", n(queued, "track")) } else { "Nothing new to download".into() }];
    if in_lib > 0 {
        parts.push(format!("{in_lib} already in library"));
    }
    if already_queued > 0 {
        parts.push(format!("{already_queued} already queued"));
    }
    if unavailable > 0 {
        parts.push(format!("{unavailable} unavailable"));
    }
    parts.join(" · ")
}

pub fn tidal_download_playlist(cx: &mut App, uuid: String, title: String, done: Option<Done>) {
    let u2 = uuid.clone();
    let p = add_pending(cx, vec![tidal_playlist_key(&uuid)], vec![]);
    call(
        cx,
        move |s| s.tidal.download_playlist(&u2),
        move |r, cx| match r {
            Ok(r) => {
                if r.job_ids.is_empty() {
                    drop_pending(cx, p);
                } else {
                    confirm_pending(cx, p, vec![], r.job_ids.clone());
                }
                let text = format!("{title}: {}", playlist_result_text(r.queued, r.already_in_library, r.already_queued, r.unavailable));
                if r.queued > 0 {
                    queued_toast(cx, Src::Tidal, text);
                } else {
                    state::toast(cx, format!("{text}. Playlist saved to your library."), ToastKind::Ok);
                }
                if let Some(f) = done {
                    f(cx);
                }
            }
            Err(e) => {
                drop_pending(cx, p);
                tidal_error(cx, &e)
            }
        },
    );
}

// ---- Bandcamp ----

pub fn bandcamp_login(cx: &mut App) {
    let m = model(cx);
    let Some(since) = m.update(cx, |m, cx| {
        if m.bandcamp.logging_in {
            return None;
        }
        m.bandcamp.logging_in = true;
        cx.notify();
        Some(m.bandcamp.epoch)
    }) else {
        return;
    };
    call(
        cx,
        |s| s.bandcamp.login(),
        move |r, cx| {
            model(cx).update(cx, |m, cx| {
                m.bandcamp.logging_in = false;
                if let Ok(st) = &r {
                    m.bandcamp.set(st.clone(), Some(since));
                }
                cx.notify();
            });
            match r {
                Ok(st) if st.logged_in => state::toast(
                    cx,
                    match &st.username {
                        Some(u) => format!("Logged in to Bandcamp as {u}"),
                        None => "Logged in to Bandcamp".into(),
                    },
                    ToastKind::Ok,
                ),
                Ok(_) => state::toast(cx, "Bandcamp login was closed before finishing", ToastKind::Info),
                Err(e) => {
                    report(cx, Src::Bandcamp, &e, None);
                }
            }
        },
    );
}

pub fn bandcamp_logout(cx: &mut App) {
    call(
        cx,
        |s| s.bandcamp.logout(),
        |st, cx| {
            model(cx).update(cx, |m, cx| {
                m.bandcamp.status = Some(st);
                cx.notify();
            });
            state::toast(cx, "Logged out of Bandcamp", ToastKind::Info);
        },
    );
}

pub fn bandcamp_error(cx: &mut App, e: &SourceError) {
    let c = report(cx, Src::Bandcamp, e, Some(Rc::new(|_, cx: &mut App| bandcamp_login(cx))));
    if c.kind == Some(SourceErrorKind::Auth) {
        refresh_bandcamp(cx);
    }
}

pub fn bandcamp_key(tralbum_type: &str, tralbum_id: i64) -> String {
    format!("bc:{tralbum_type}:{tralbum_id}")
}

fn bandcamp_paused_suffix(cx: &App) -> &'static str {
    if paused(Src::Bandcamp, cx).is_some() { " — Bandcamp downloads are paused" } else { "" }
}

pub fn bandcamp_download(cx: &mut App, key: String, release_key: String, label: String) {
    let p = add_pending(cx, vec![release_key], vec![]);
    call(
        cx,
        move |s| s.bandcamp.download(&key),
        move |r, cx| match r {
            Ok(job) => {
                confirm_pending(cx, p, vec![], vec![job]);
                let text = format!("Queued {label}{}", bandcamp_paused_suffix(cx));
                toast_with(cx, text, ToastKind::Ok, Some(view_queue()));
            }
            Err(e) => {
                drop_pending(cx, p);
                bandcamp_error(cx, &e)
            }
        },
    );
}

pub fn bandcamp_download_all(cx: &mut App, expected: Vec<String>, done: DoneOk) {
    call(
        cx,
        |s| s.bandcamp.download_all_missing(),
        move |r, cx| match r {
            Ok(n) => {
                if n > 0 {
                    let _ = add_pending(cx, expected, vec![]);
                    let text =
                        format!("Queued {n} {} from Bandcamp{}", if n == 1 { "purchase" } else { "purchases" }, bandcamp_paused_suffix(cx));
                    toast_with(cx, text, ToastKind::Ok, Some(view_queue()));
                } else {
                    state::toast(cx, "Everything downloadable is already in your library or queued", ToastKind::Info);
                }
                done(true, cx);
            }
            Err(e) => {
                bandcamp_error(cx, &e);
                done(false, cx);
            }
        },
    );
}

// ---- rips ----

pub fn drive_folder_url(id: &str) -> String {
    format!("https://drive.google.com/drive/folders/{id}")
}

pub fn rips_download(cx: &mut App, id: String, title: String) {
    let p = add_pending(cx, vec![id.clone()], vec![]);
    call(
        cx,
        move |s| s.rips.download(&id),
        move |r, cx| match r {
            Ok(r) => {
                confirm_pending(cx, p, r.release_keys, vec![r.job_id]);
                queued_toast(cx, Src::Hqrip, format!("Queued {title}"));
            }
            Err(e) => {
                drop_pending(cx, p);
                report(cx, Src::Hqrip, &e, None);
            }
        },
    );
}

pub fn rips_download_all(cx: &mut App, collection: valence_sources::hqrip::HqrCollection, ids: Vec<String>, done: Done) {
    call(
        cx,
        move |s| s.rips.download_all_missing(collection),
        move |r, cx| {
            if !r.job_ids.is_empty() {
                let _ = add_pending(cx, ids, r.job_ids.clone());
            }
            let mut parts = vec![if r.queued > 0 {
                format!("Queued {}", crate::format::plural(r.queued as u64, "album"))
            } else {
                "Nothing new to download".into()
            }];
            if r.already_in_library > 0 {
                parts.push(format!("{} already in library", r.already_in_library));
            }
            if r.already_queued > 0 {
                parts.push(format!("{} already queued", r.already_queued));
            }
            if r.queued > 0 {
                queued_toast(cx, Src::Hqrip, parts.join(" · "));
            } else {
                state::toast(cx, parts.join(" · "), ToastKind::Info);
            }
            done(cx);
        },
    );
}

// ---- YouTube ----

pub fn youtube_sync(cx: &mut App) {
    let m = model(cx);
    if m.read(cx).youtube_busy {
        return;
    }
    m.update(cx, |m, cx| {
        m.youtube_busy = true;
        cx.notify();
    });
    call(
        cx,
        |s| s.youtube.sync(),
        |st, cx| {
            let (err, summary) = (st.error.clone(), st.summary.clone());
            model(cx).update(cx, |m, cx| {
                m.youtube_busy = false;
                m.youtube = Some(st);
                cx.notify();
            });
            if let Some(e) = err {
                state::toast(cx, e, ToastKind::Error);
            } else if let Some(s) = summary {
                toast_with(cx, s, ToastKind::Ok, Some(view_queue()));
            }
        },
    );
}

pub fn youtube_syncing(cx: &App) -> bool {
    let m = model(cx).read(cx);
    m.youtube_busy || m.youtube.as_ref().is_some_and(|s| s.syncing)
}

/// Accepts a playlist link (any youtube.com URL with `list=`) or a bare list id.
pub fn playlist_error(s: &str) -> Option<&'static str> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let bare = ["PL", "UU", "OL", "FL", "LL", "RD"].iter().any(|p| s.starts_with(p))
        && s.len() >= 12
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if bare {
        return None;
    }
    if let Ok(u) = url::Url::parse(s) {
        let host = u.host_str().unwrap_or("").to_ascii_lowercase();
        let yt = host == "youtube.com" || host.ends_with(".youtube.com") || host == "youtu.be";
        if yt && u.query_pairs().any(|(k, v)| k == "list" && !v.is_empty()) {
            return None;
        }
    }
    Some("That isn’t a YouTube playlist link (it needs “list=” in it)")
}

// ---- misc ----

/// Opens a page in the default browser.
pub fn open_link(cx: &mut App, url: Option<&str>) {
    if let Some(u) = url.filter(|u| !u.is_empty()) {
        cx.open_url(u);
    }
}

pub fn copy_link(cx: &mut App, url: Option<&str>) {
    if let Some(u) = url.filter(|u| !u.is_empty()) {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(u.to_string()));
        state::toast(cx, "Link copied", ToastKind::Ok);
    }
}
