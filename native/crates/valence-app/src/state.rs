//! App state shared by every view (port of `state/ui.ts`, `state/library.ts`, `state/player.ts`,
//! `state/current.ts`): routing with back/forward, panels and overlays, toasts and menus, the
//! library mirror (stats, playlists, settings, favourites) and playback.
//!
//! Two entities: [`AppState`] (changes on navigation and library events) and [`Playback`]
//! (changes several times a second while playing), so position updates only redraw the views that
//! show them.

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
    time::Duration,
};

use futures::StreamExt;
use gpui::{App, AppContext, Context, Entity, Global, Pixels, Point, SharedString, Window};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use valence_core::model::{FavoriteCounts, LibraryStats, TrackQuery, TrackRow};

use crate::{
    backend::*,
    format::{Lyrics, now_ms, parse_lyrics},
    theme,
    ui::icons::Icon,
};

// ---- routes ----

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RipTab {
    Seasons,
    Albums,
    Games,
    Songs,
}

/// The Import page's tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImportTab {
    Queue,
    Review,
    Reports,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AutoList {
    RecentlyPlayed,
    MostPlayed,
    NotPlayed,
    History,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LikedTab {
    Songs,
    Albums,
    Artists,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "view", rename_all = "lowercase")]
pub enum Route {
    Songs,
    Albums,
    Album {
        id: i64,
        rip: Option<RipTab>,
    },
    Rips {
        tab: Option<RipTab>,
    },
    Game {
        game: String,
    },
    Hqrip {
        tab: Option<String>,
    },
    Artists,
    Artist {
        artist: String,
    },
    Genres,
    Genre {
        genre: String,
    },
    Recent,
    Liked {
        tab: Option<LikedTab>,
    },
    Stats {
        range: Option<String>,
    },
    Playlist {
        id: String,
    },
    Smart {
        id: Option<String>,
    },
    Nowplaying,
    Queue,
    Playlists,
    Auto {
        list: AutoList,
    },
    Search {
        q: String,
    },
    Settings {
        section: Option<String>,
    },
    /// `report`: one import report (Reports tab).
    Import {
        tab: Option<ImportTab>,
        report: Option<String>,
    },
    /// `tab`: albums (default) | tracks | playlists | artists (favorites), search (`id` = query),
    /// album / artist / playlist (`id` = TIDAL id).
    Tidal {
        tab: Option<String>,
        id: Option<String>,
    },
    /// `id`: a purchase key (detail page); None = the collection.
    Bandcamp {
        id: Option<String>,
    },
}

impl Route {
    /// The Import page at its default tab.
    pub fn import() -> Route {
        Route::Import { tab: None, report: None }
    }

    /// TIDAL favorites (albums).
    pub fn tidal() -> Route {
        Route::Tidal { tab: None, id: None }
    }

    pub fn tidal_page(tab: &str, id: impl Into<String>) -> Route {
        Route::Tidal { tab: Some(tab.into()), id: Some(id.into()) }
    }

    /// The Bandcamp collection.
    pub fn bandcamp() -> Route {
        Route::Bandcamp { id: None }
    }

    pub fn key(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// Which sidebar item lights up (detail pages light up their tab).
    pub fn section(&self) -> String {
        match self {
            Route::Album { rip: Some(_), .. } => "rips".into(),
            Route::Album { .. } => "albums".into(),
            Route::Artist { .. } => "artists".into(),
            Route::Genre { .. } => "genres".into(),
            Route::Rips { .. } | Route::Game { .. } => "rips".into(),
            Route::Songs | Route::Recent | Route::Auto { .. } | Route::Smart { .. } | Route::Playlists => "playlists".into(),
            Route::Liked { .. } => "liked".into(),
            Route::Playlist { id } => format!("playlist:{id}"),
            Route::Settings { .. } => "settings".into(),
            Route::Nowplaying => "nowplaying".into(),
            Route::Queue => "queue".into(),
            Route::Stats { .. } => "stats".into(),
            Route::Hqrip { .. } => "hqrip".into(),
            Route::Import { .. } => "import".into(),
            Route::Tidal { .. } => "tidal".into(),
            Route::Bandcamp { .. } => "bandcamp".into(),
            Route::Search { .. } => "search".into(),
            Route::Albums => "albums".into(),
            Route::Artists => "artists".into(),
            Route::Genres => "genres".into(),
        }
    }

    /// Title for the sticky header on views that don't set their own.
    pub fn title(&self) -> Option<String> {
        Some(match self {
            Route::Songs => "Songs".into(),
            Route::Albums => "Albums".into(),
            Route::Artists => "Artists".into(),
            Route::Genres => "Genres".into(),
            Route::Genre { genre } => genre.clone(),
            Route::Artist { artist } => artist.clone(),
            Route::Recent => "Recently added".into(),
            Route::Liked { .. } => "Favorites".into(),
            Route::Stats { .. } => "Listening stats".into(),
            Route::Queue => "Queue".into(),
            Route::Playlists => "Playlists".into(),
            Route::Game { game } => game.clone(),
            Route::Search { q } => format!("Results for “{q}”"),
            Route::Settings { .. } => "Settings".into(),
            Route::Import { .. } => "Import".into(),
            Route::Tidal { .. } => "TIDAL".into(),
            Route::Bandcamp { .. } => "Bandcamp".into(),
            Route::Rips { .. } => "SiivaGunner".into(),
            Route::Hqrip { .. } => "Get Rips".into(),
            _ => return None,
        })
    }
}

pub fn album_route(id: i64, hq_rip: &str) -> Route {
    if hq_rip.is_empty() {
        Route::Album { id, rip: None }
    } else {
        Route::Album { id, rip: Some(if hq_rip == "YouTube" { RipTab::Seasons } else { RipTab::Albums }) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Panel {
    Info,
    Queue,
    Lyrics,
}

// ---- overlays ----

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ToastKind {
    Info,
    Ok,
    Error,
}

pub type Callback = Rc<dyn Fn(&mut Window, &mut App)>;

#[derive(Clone)]
pub struct Toast {
    pub id: u64,
    pub text: SharedString,
    pub kind: ToastKind,
    pub action: Option<(SharedString, Callback)>,
}

#[derive(Clone, Default)]
pub struct MenuItem {
    pub label: SharedString,
    pub icon: Option<Icon>,
    pub on_click: Option<Callback>,
    pub danger: bool,
    pub disabled: bool,
    pub separator: bool,
    pub checked: bool,
    pub submenu: Vec<MenuItem>,
}

impl MenuItem {
    pub fn new(label: impl Into<SharedString>, f: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        Self { label: label.into(), on_click: Some(Rc::new(f)), ..Default::default() }
    }
    pub fn icon(mut self, i: Icon) -> Self {
        self.icon = Some(i);
        self
    }
    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }
    pub fn checked(mut self, c: bool) -> Self {
        self.checked = c;
        self
    }
    pub fn disabled(mut self, d: bool) -> Self {
        self.disabled = d;
        self
    }
    pub fn separator() -> Self {
        Self { separator: true, ..Default::default() }
    }
    pub fn header(label: impl Into<SharedString>) -> Self {
        Self { label: label.into(), disabled: true, ..Default::default() }
    }
    pub fn submenu(label: impl Into<SharedString>, items: Vec<MenuItem>) -> Self {
        Self { label: label.into(), submenu: items, ..Default::default() }
    }
}

#[derive(Clone)]
pub struct OpenMenu {
    pub pos: Point<Pixels>,
    pub items: Vec<MenuItem>,
    pub sub: Option<(usize, Point<Pixels>)>,
}

#[derive(Clone)]
pub struct ArtView {
    pub hash: Option<String>,
    pub album_id: Option<i64>,
    pub title: String,
    pub sub: String,
}

/// A one-line text prompt (New Playlist, Rename…).
#[derive(Clone)]
pub struct Prompt {
    pub title: SharedString,
    pub label: SharedString,
    pub ok: SharedString,
    pub initial: String,
    pub on_ok: crate::ui::ValueHandler<String>,
}

/// A yes/no question in a modal (`Modal` with Cancel + an action button).
#[derive(Clone)]
pub struct Confirm {
    pub title: SharedString,
    /// Paragraphs; a line starting with "• " is shown as a list item.
    pub body: Vec<SharedString>,
    pub ok: SharedString,
    pub ok_icon: Option<crate::ui::Icon>,
    pub on_ok: Callback,
}

/// What the current view wants in the main panel's sticky header.
#[derive(Clone, Default)]
pub struct ViewHeader {
    pub key: String,
    pub color: Option<theme::Rgb>,
    pub strong: bool,
    pub title: Option<String>,
    pub play: Option<Callback>,
}

// ---- persisted UI state (the web build's localStorage) ----

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UiFile {
    pub route: Option<Route>,
    pub drawer: Option<Panel>,
    pub collapsed: bool,
    pub sidebar_w: f32,
    pub right_w: f32,
    pub closed_groups: Vec<String>,
    pub songs_sort: Option<valence_core::model::TrackSort>,
    pub albums_sort: String,
    pub search_scope: String,
}

impl Default for UiFile {
    fn default() -> Self {
        Self {
            route: None,
            drawer: None,
            collapsed: false,
            sidebar_w: 260.,
            right_w: 340.,
            closed_groups: vec![],
            songs_sort: None,
            albums_sort: "artist".into(),
            search_scope: "all".into(),
        }
    }
}

pub const SIDEBAR_MIN: f32 = 200.;
pub const SIDEBAR_MAX: f32 = 460.;
pub const RAIL_W: f32 = 64.;
pub const RIGHT_MIN: f32 = 280.;
pub const RIGHT_MAX: f32 = 480.;

fn ui_file_path(data_dir: &std::path::Path) -> PathBuf {
    data_dir.join("native-ui.json")
}

// ---- app state ----

pub struct AppState {
    pub backend: Backend,
    pub route: Route,
    pub back: Vec<Route>,
    pub fwd: Vec<Route>,
    pub drawer: Option<Panel>,
    pub last_panel: Panel,
    pub sidebar_collapsed: bool,
    pub sidebar_w: f32,
    pub right_w: f32,
    pub closed_groups: HashSet<String>,
    pub palette: bool,
    pub shortcuts: bool,
    pub onboarding: bool,
    pub art_view: Option<ArtView>,
    pub get_info: Option<Vec<i64>>,
    /// The import whose "Already in your library" question is open.
    pub duplicates: Option<String>,
    pub toasts: Vec<Toast>,
    next_toast: u64,
    pub menu: Option<OpenMenu>,
    pub prompt: Option<Prompt>,
    pub confirm: Option<Confirm>,
    pub version: u64,
    pub playlists_version: u64,
    pub playlists: Vec<PlaylistInfo>,
    pub stats: Option<LibraryStats>,
    pub scan: Option<(u32, u32)>,
    pub settings: HashMap<String, Value>,
    pub fav_counts: FavoriteCounts,
    pub header: ViewHeader,
    /// The library row of what's playing (ratings, liked, facts).
    pub current: Option<TrackRow>,
    /// Lyrics of the playing track: (track id, parsed lyrics), None while loading.
    pub lyrics: Option<(i64, Option<Lyrics>)>,
    pub songs_sort: Option<valence_core::model::TrackSort>,
    pub albums_sort: String,
    pub search_scope: String,
    bump_pending: bool,
    ui_file: PathBuf,
    /// Hearts clicked here, shown at once (the rows catch up on the next refresh).
    liked: HashMap<String, (bool, std::time::Instant)>,
}

pub struct Playback {
    pub state: PlayerState,
    pub position_ms: u64,
    pub duration_ms: u64,
}

impl Playback {
    pub fn current_track_id(&self) -> Option<i64> {
        self.state.current.as_ref().and_then(|c| c.track_id)
    }
    pub fn art_hash(&self) -> Option<String> {
        self.state.current.as_ref().and_then(|c| c.art_hash.clone())
    }
    pub fn duration(&self) -> u64 {
        if self.duration_ms > 0 { self.duration_ms } else { self.state.current.as_ref().map(|c| c.duration_ms).unwrap_or(0) }
    }
}

/// Notified on every position report (~20 Hz) — only the views that show the position observe it,
/// so the rest of the window doesn't redraw while a song plays.
pub struct Tick;

pub struct Handles {
    pub app: Entity<AppState>,
    pub playback: Entity<Playback>,
    pub tick: Entity<Tick>,
}
impl Global for Handles {}

pub fn app_state(cx: &App) -> Entity<AppState> {
    cx.global::<Handles>().app.clone()
}
pub fn playback(cx: &App) -> Entity<Playback> {
    cx.global::<Handles>().playback.clone()
}
pub fn position_tick(cx: &App) -> Entity<Tick> {
    cx.global::<Handles>().tick.clone()
}
pub fn backend(cx: &App) -> Backend {
    cx.global::<Backend>().clone()
}

impl AppState {
    pub fn new(backend: Backend) -> Self {
        let ui_file = ui_file_path(&backend.lib.data_dir());
        let f: UiFile = std::fs::read_to_string(&ui_file).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        let route = match f.route {
            Some(Route::Search { .. }) | None => Route::Albums,
            Some(r) => r,
        };
        AppState {
            backend,
            route,
            back: vec![],
            fwd: vec![],
            drawer: f.drawer,
            last_panel: f.drawer.unwrap_or(Panel::Info),
            sidebar_collapsed: f.collapsed,
            sidebar_w: f.sidebar_w.clamp(SIDEBAR_MIN, SIDEBAR_MAX),
            right_w: f.right_w.clamp(RIGHT_MIN, RIGHT_MAX),
            closed_groups: f.closed_groups.into_iter().collect(),
            palette: false,
            shortcuts: false,
            onboarding: false,
            art_view: None,
            get_info: None,
            duplicates: None,
            toasts: vec![],
            next_toast: 0,
            menu: None,
            prompt: None,
            confirm: None,
            version: 0,
            playlists_version: 0,
            playlists: vec![],
            stats: None,
            scan: None,
            settings: HashMap::new(),
            fav_counts: FavoriteCounts::default(),
            header: ViewHeader::default(),
            current: None,
            lyrics: None,
            songs_sort: f.songs_sort,
            albums_sort: f.albums_sort,
            search_scope: f.search_scope,
            bump_pending: false,
            ui_file,
            liked: HashMap::new(),
        }
    }

    pub fn liked_override(&self, key: &str) -> Option<bool> {
        self.liked.get(key).map(|x| x.0)
    }

    pub fn set_liked_override(&mut self, key: String, liked: bool, cx: &mut Context<Self>) {
        self.liked.insert(key, (liked, std::time::Instant::now()));
        cx.notify();
    }

    pub fn save_ui(&self) {
        let f = UiFile {
            route: Some(self.route.clone()),
            drawer: self.drawer,
            collapsed: self.sidebar_collapsed,
            sidebar_w: self.sidebar_w,
            right_w: self.right_w,
            closed_groups: self.closed_groups.iter().cloned().collect(),
            songs_sort: self.songs_sort,
            albums_sort: self.albums_sort.clone(),
            search_scope: self.search_scope.clone(),
        };
        if let Ok(s) = serde_json::to_string_pretty(&f) {
            let path = self.ui_file.clone();
            std::thread::spawn(move || {
                if let Some(dir) = path.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                let _ = std::fs::write(path, s);
            });
        }
    }

    pub fn setting_bool(&self, key: &str, fallback: bool) -> bool {
        self.settings.get(key).and_then(Value::as_bool).unwrap_or(fallback)
    }
    pub fn setting_str(&self, key: &str, fallback: &str) -> String {
        self.settings.get(key).and_then(Value::as_str).unwrap_or(fallback).to_string()
    }
    pub fn setting_f64(&self, key: &str, fallback: f64) -> f64 {
        self.settings.get(key).and_then(Value::as_f64).unwrap_or(fallback)
    }

    pub fn navigate(&mut self, r: Route, cx: &mut Context<Self>) {
        self.go(r, false, cx)
    }

    pub fn go(&mut self, r: Route, replace: bool, cx: &mut Context<Self>) {
        if self.route == r {
            return;
        }
        let prev = std::mem::replace(&mut self.route, r);
        if !replace {
            self.back.push(prev);
            if self.back.len() > 50 {
                self.back.remove(0);
            }
            self.fwd.clear();
        }
        self.menu = None;
        self.save_ui();
        cx.notify();
    }

    pub fn go_back(&mut self, cx: &mut Context<Self>) {
        if let Some(prev) = self.back.pop() {
            let cur = std::mem::replace(&mut self.route, prev);
            self.fwd.insert(0, cur);
            self.save_ui();
            cx.notify();
        }
    }

    pub fn go_forward(&mut self, cx: &mut Context<Self>) {
        if !self.fwd.is_empty() {
            let next = self.fwd.remove(0);
            let cur = std::mem::replace(&mut self.route, next);
            self.back.push(cur);
            self.save_ui();
            cx.notify();
        }
    }

    pub fn set_drawer(&mut self, d: Option<Panel>, cx: &mut Context<Self>) {
        self.drawer = d;
        if let Some(p) = d {
            self.last_panel = p;
        }
        self.save_ui();
        cx.notify();
    }

    pub fn toggle_drawer(&mut self, p: Panel, cx: &mut Context<Self>) {
        let next = if self.drawer == Some(p) { None } else { Some(p) };
        self.set_drawer(next, cx);
    }

    pub fn set_sidebar(&mut self, collapsed: Option<bool>, width: Option<f32>, cx: &mut Context<Self>) {
        if let Some(c) = collapsed {
            self.sidebar_collapsed = c;
        }
        if let Some(w) = width {
            self.sidebar_w = w.round().clamp(SIDEBAR_MIN, SIDEBAR_MAX);
        }
        self.save_ui();
        cx.notify();
    }

    pub fn set_right_w(&mut self, w: f32, cx: &mut Context<Self>) {
        self.right_w = w.round().clamp(RIGHT_MIN, RIGHT_MAX);
        self.save_ui();
        cx.notify();
    }

    pub fn toast(
        &mut self,
        text: impl Into<SharedString>,
        kind: ToastKind,
        action: Option<(SharedString, Callback)>,
        cx: &mut Context<Self>,
    ) {
        self.next_toast += 1;
        let id = self.next_toast;
        let has_action = action.is_some();
        self.toasts.push(Toast { id, text: text.into(), kind, action });
        if self.toasts.len() > 4 {
            self.toasts.remove(0);
        }
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(if has_action { 8000 } else { 4000 })).await;
            let _ = this.update(cx, |s, cx| {
                s.toasts.retain(|t| t.id != id);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn dismiss_toast(&mut self, id: u64, cx: &mut Context<Self>) {
        self.toasts.retain(|t| t.id != id);
        cx.notify();
    }

    pub fn show_menu(&mut self, pos: Point<Pixels>, items: Vec<MenuItem>, cx: &mut Context<Self>) {
        self.menu = Some(OpenMenu { pos, items, sub: None });
        cx.notify();
    }

    pub fn close_menu(&mut self, cx: &mut Context<Self>) {
        if self.menu.take().is_some() {
            cx.notify();
        }
    }

    pub fn set_header(&mut self, h: ViewHeader, cx: &mut Context<Self>) {
        let same = self.header.key == h.key
            && self.header.color == h.color
            && self.header.strong == h.strong
            && self.header.title == h.title
            && self.header.play.is_some() == h.play.is_some();
        self.header = h;
        if !same {
            cx.notify();
        }
    }

    /// Writes a setting (mirror first, so the UI follows at once; the store in the background).
    pub fn set_setting(&mut self, key: &str, value: Value, cx: &mut Context<Self>) {
        self.settings.insert(key.to_string(), value.clone());
        let lib = self.backend.lib.clone();
        let k = key.to_string();
        let v = value.clone();
        cx.background_spawn(async move { lib.setting_set(&k, v) }).detach();
        if key == "ui.mini.onTop" {
            let on = value.as_bool().unwrap_or(true);
            cx.defer(move |cx| crate::mini::set_on_top(on, cx));
        }
        if key.starts_with("ui.") {
            let k = key.to_string();
            cx.defer(move |cx| {
                theme::update_inputs(cx, |t| {
                    t.settings.insert(k, value);
                })
            });
        }
        cx.notify();
    }

    pub fn refresh_playlists(&self, cx: &mut Context<Self>) {
        let lib = self.backend.lib.clone();
        cx.spawn(async move |this, cx| {
            let p = cx.background_spawn(async move { lib.playlists() }).await;
            let _ = this.update(cx, |s, cx| {
                s.playlists = p;
                cx.notify();
            });
        })
        .detach();
    }

    pub fn refresh_stats(&self, cx: &mut Context<Self>) {
        let lib = self.backend.lib.clone();
        cx.spawn(async move |this, cx| {
            let (st, fav) = cx.background_spawn(async move { (lib.stats(), lib.favorite_counts()) }).await;
            let _ = this.update(cx, |s, cx| {
                s.stats = Some(st);
                s.fav_counts = fav;
                cx.notify();
            });
        })
        .detach();
    }

    fn refresh_current(&self, track_id: Option<i64>, reload_lyrics: bool, cx: &mut Context<Self>) {
        let lib = self.backend.lib.clone();
        cx.spawn(async move |this, cx| {
            let Some(id) = track_id else {
                let _ = this.update(cx, |s, cx| {
                    s.current = None;
                    s.lyrics = None;
                    cx.notify();
                });
                return;
            };
            let (row, lyrics) = cx
                .background_spawn(async move {
                    let row = lib.track(id);
                    let lyrics = reload_lyrics.then(|| parse_lyrics(lib.get_tags(id).and_then(|t| t.lyrics).as_deref()));
                    (row, lyrics)
                })
                .await;
            let _ = this.update(cx, |s, cx| {
                s.current = row;
                if let Some(l) = lyrics {
                    s.lyrics = Some((id, l));
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn on_library_event(&mut self, ev: LibraryEvent, cx: &mut Context<Self>) {
        match ev {
            LibraryEvent::ScanProgress(p) => {
                self.scan = p;
                cx.notify();
            }
            LibraryEvent::SettingChanged(k, v) => {
                if self.settings.get(&k) != Some(&v) {
                    self.settings.insert(k.clone(), v.clone());
                    if k.starts_with("ui.") {
                        cx.defer(move |cx| {
                            theme::update_inputs(cx, |t| {
                                t.settings.insert(k, v);
                            })
                        });
                    }
                    cx.notify();
                }
            }
            LibraryEvent::ThemesChanged => {
                let lib = self.backend.lib.clone();
                cx.spawn(async move |_, cx| {
                    let u = cx.background_spawn(async move { lib.themes() }).await;
                    let _ = cx.update(|cx| theme::update_inputs(cx, |t| t.user = u));
                })
                .detach();
            }
            LibraryEvent::Changed(c) => {
                if c.favorites {
                    self.refresh_stats(cx);
                }
                if c.playlists {
                    self.refresh_playlists(cx);
                    self.playlists_version += 1;
                    cx.notify();
                    return;
                }
                // Coalesce bursts (imports index file by file).
                if self.bump_pending {
                    return;
                }
                self.bump_pending = true;
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(Duration::from_millis(400)).await;
                    let _ = this.update(cx, |s, cx| {
                        s.bump_pending = false;
                        s.version += 1;
                        s.liked.retain(|_, (_, at)| at.elapsed() < Duration::from_secs(5));
                        s.refresh_stats(cx);
                        s.refresh_playlists(cx);
                        let id = s.current.as_ref().map(|t| t.id);
                        s.refresh_current(id, true, cx);
                        cx.notify();
                    });
                })
                .detach();
            }
        }
    }
}

/// Wires the app state and playback to the backend's event channels.
pub fn init(cx: &mut App, backend: Backend) -> Handles {
    cx.set_global(backend.clone());
    let app = cx.new(|_| AppState::new(backend.clone()));
    let playback = cx.new(|_| Playback { state: backend.player.state(), position_ms: 0, duration_ms: 0 });
    let tick = cx.new(|_| Tick);

    // Library events → AppState.
    let lib_rx = forward(backend.lib.subscribe());
    let a = app.clone();
    cx.spawn(async move |cx| {
        let mut rx = lib_rx;
        while let Some(ev) = rx.next().await {
            if a.update(cx, |s, cx| s.on_library_event(ev, cx)).is_err() {
                break;
            }
        }
    })
    .detach();

    // Player events → Playback (+ current track, lyrics, accent).
    let pl_rx = forward(backend.player.subscribe());
    let (a, p, b, tk) = (app.clone(), playback.clone(), backend.clone(), tick.clone());
    cx.spawn(async move |cx| {
        let mut rx = pl_rx;
        let mut last_item: Option<String> = None;
        while let Some(ev) = rx.next().await {
            match ev {
                PlayerEvent::Position { position_ms, duration_ms } => {
                    let _ = p.update(cx, |p, _| {
                        p.position_ms = position_ms;
                        p.duration_ms = duration_ms;
                    });
                    let _ = tk.update(cx, |_, cx| cx.notify());
                }
                PlayerEvent::State => {
                    let player = b.player.clone();
                    let st = cx.background_spawn(async move { player.state() }).await;
                    let cur_id = st.current.as_ref().map(|c| c.id.clone());
                    let track_id = st.current.as_ref().and_then(|c| c.track_id);
                    let art = st.current.as_ref().and_then(|c| c.art_hash.clone());
                    let _ = p.update(cx, |p, cx| {
                        p.position_ms = st.position_ms;
                        p.duration_ms = st.duration_ms;
                        p.state = st;
                        cx.notify();
                    });
                    if cur_id != last_item {
                        last_item = cur_id;
                        let _ = a.update(cx, |s, cx| {
                            s.lyrics = None;
                            s.refresh_current(track_id, true, cx);
                        });
                        let lib = b.lib.clone();
                        let color = cx.background_spawn(async move { art.and_then(|h| lib.art_color(&h)) }).await;
                        let _ = cx.update(|cx| theme::update_inputs(cx, |t| t.art = color));
                    }
                }
                PlayerEvent::Played { track_id, started_at, played_ms, completed, skipped } => {
                    let lib = b.lib.clone();
                    cx.background_spawn(async move { lib.record_play(track_id, started_at, played_ms, completed, skipped) }).detach();
                }
                PlayerEvent::Error(e) => {
                    let _ = a.update(cx, |s, cx| s.toast(format!("Playback error: {e}"), ToastKind::Error, None, cx));
                }
            }
        }
    })
    .detach();

    // Initial loads.
    let lib = backend.lib.clone();
    let a = app.clone();
    cx.spawn(async move |cx| {
        let settings = cx.background_spawn(async move { lib.settings_all() }).await;
        let _ = cx.update(|cx| {
            theme::update_inputs(cx, |t| t.settings = settings.clone());
            a.update(cx, |s, cx| {
                s.settings = settings;
                if !s.setting_bool("ui.onboarded", false) && std::env::var("VALENCE_SKIP_ONBOARDING").is_err() {
                    s.onboarding = true;
                }
                match s.setting_str("ui.startPage", "last").as_str() {
                    "home" | "albums" => s.go(Route::Albums, true, cx),
                    "songs" => s.go(Route::Songs, true, cx),
                    "liked" => s.go(Route::Liked { tab: None }, true, cx),
                    "playlists" => s.go(Route::Playlists, true, cx),
                    "nowplaying" => s.go(Route::Nowplaying, true, cx),
                    "queue" => s.go(Route::Queue, true, cx),
                    _ => {}
                }
                cx.notify();
            });
        });
    })
    .detach();
    app.update(cx, |s, cx| {
        s.refresh_stats(cx);
        s.refresh_playlists(cx);
        let id = playback.read(cx).current_track_id();
        s.refresh_current(id, true, cx);
    });
    let handles = Handles { app: app.clone(), playback: playback.clone(), tick: tick.clone() };
    cx.set_global(Handles { app, playback, tick });
    crate::imports::init(cx);
    crate::sources::init(cx);
    handles
}

/// Moves a crossbeam receiver onto an async channel (a thread blocks on it, not the UI).
pub fn forward<T: Send + 'static>(rx: crossbeam_channel::Receiver<T>) -> futures::channel::mpsc::UnboundedReceiver<T> {
    let (tx, out) = futures::channel::mpsc::unbounded();
    std::thread::Builder::new()
        .name("valence-events".into())
        .spawn(move || {
            while let Ok(v) = rx.recv() {
                if tx.unbounded_send(v).is_err() {
                    break;
                }
            }
        })
        .ok();
    out
}

// ---- actions used everywhere ----

pub fn navigate(cx: &mut App, r: Route) {
    app_state(cx).update(cx, |s, cx| s.navigate(r, cx));
}

pub fn toast(cx: &mut App, text: impl Into<SharedString>, kind: ToastKind) {
    let text = text.into();
    app_state(cx).update(cx, |s, cx| s.toast(text, kind, None, cx));
}

/// Asks before doing something; `on_ok` runs after the dialog closes.
pub fn confirm(cx: &mut App, c: Confirm) {
    app_state(cx).update(cx, |s, cx| {
        s.confirm = Some(c);
        cx.notify();
    });
}

pub fn show_menu(cx: &mut App, pos: Point<Pixels>, items: Vec<MenuItem>) {
    app_state(cx).update(cx, |s, cx| s.show_menu(pos, items, cx));
}

pub fn cmd(cx: &mut App, c: PlayerCommand) {
    let p = backend(cx).player.clone();
    p.command(c);
}

/// Replaces the queue with these library tracks and starts at `start`.
pub fn play_tracks(cx: &mut App, ids: Vec<i64>, start: usize, source: Option<QueueSource>) {
    if ids.is_empty() {
        return;
    }
    let b = backend(cx);
    cx.background_spawn(async move {
        let wanted = ids.get(start).copied();
        let items = b.lib.play_items(&ids);
        let idx = items.iter().position(|i| i.track_id == wanted).unwrap_or(0);
        b.player.command(PlayerCommand::SetQueue { items, start: idx, source });
    })
    .detach();
}

pub fn play_shuffled(cx: &mut App, ids: Vec<i64>, source: Option<QueueSource>) {
    if ids.is_empty() {
        return;
    }
    cmd(cx, PlayerCommand::SetShuffle(true));
    let start = (now_ms() as usize) % ids.len();
    play_tracks(cx, ids, start, source);
}

pub fn play_query(cx: &mut App, q: TrackQuery, start_id: Option<i64>, source: Option<QueueSource>, shuffle: bool) {
    let b = backend(cx);
    cx.background_spawn(async move {
        let ids = b.lib.track_ids(&q);
        if ids.is_empty() {
            return;
        }
        if shuffle {
            b.player.command(PlayerCommand::SetShuffle(true));
        }
        let start =
            if shuffle { (now_ms() as usize) % ids.len() } else { start_id.and_then(|s| ids.iter().position(|i| *i == s)).unwrap_or(0) };
        let items = b.lib.play_items(&ids);
        b.player.command(PlayerCommand::SetQueue { items, start, source });
    })
    .detach();
}

pub fn play_next(cx: &mut App, ids: Vec<i64>) {
    enqueue(cx, ids, true)
}

pub fn add_to_queue(cx: &mut App, ids: Vec<i64>) {
    enqueue(cx, ids, false)
}

fn enqueue(cx: &mut App, ids: Vec<i64>, next: bool) {
    if ids.is_empty() {
        return;
    }
    let has_current = playback(cx).read(cx).state.current.is_some();
    if !has_current {
        return play_tracks(cx, ids, 0, None);
    }
    let b = backend(cx);
    let app = app_state(cx);
    cx.spawn(async move |cx| {
        let n = ids.len();
        let items = cx
            .background_spawn({
                let b = b.clone();
                async move { b.lib.play_items(&ids) }
            })
            .await;
        let first = items.first().map(|i| i.title.clone()).unwrap_or_default();
        b.player.command(if next { PlayerCommand::PlayNext(items) } else { PlayerCommand::AddToQueue(items) });
        let text = match (n, next) {
            (1, true) => format!("Playing “{first}” next"),
            (_, true) => format!("Playing {n} songs next"),
            (1, false) => format!("Added “{first}” to Up Next"),
            (_, false) => format!("Added {n} songs to Up Next"),
        };
        let _ = app.update(cx, |s, cx| s.toast(text, ToastKind::Info, None, cx));
    })
    .detach();
}

/// Runs a library call in the background, then `done` on the UI thread.
pub fn lib_task<R: Send + 'static>(
    cx: &mut App,
    f: impl FnOnce(&dyn LibraryApi) -> R + Send + 'static,
    done: impl FnOnce(R, &mut App) + 'static,
) {
    let lib = backend(cx).lib.clone();
    cx.spawn(async move |cx| {
        let r = cx.background_spawn(async move { f(lib.as_ref()) }).await;
        let _ = cx.update(|cx| done(r, cx));
    })
    .detach();
}

/// Toast for a finished rescan (the Settings buttons and the command palette).
pub fn rescan_done(r: Result<valence_core::model::ScanSummary, String>, cx: &mut App) {
    match r {
        Ok(s) => {
            let changed = (s.added + s.updated + s.removed) as u64;
            let mut text = if changed > 0 {
                format!("Rescan finished: {}", crate::format::plural(changed, "change"))
            } else {
                "Rescan finished: library is up to date".to_string()
            };
            if !s.errors.is_empty() {
                text.push_str(&format!(" ({} unreadable)", crate::format::plural(s.errors.len() as u64, "file")));
            }
            toast(cx, text, ToastKind::Ok);
        }
        Err(e) => toast(cx, format!("Rescan failed: {e}"), ToastKind::Error),
    }
}

pub fn set_liked(cx: &mut App, target: LikeTarget, liked: bool) {
    let n = match &target {
        LikeTarget::Tracks(v) | LikeTarget::Albums(v) => v.len(),
        LikeTarget::Artists(v) => v.len(),
    };
    let what = match &target {
        LikeTarget::Tracks(_) => "song",
        LikeTarget::Albums(_) => "album",
        LikeTarget::Artists(_) => "artist",
    };
    lib_task(
        cx,
        move |l| l.set_liked(&target, liked),
        move |_, cx| {
            if n > 1 {
                let verb = if liked { "Added" } else { "Removed" };
                let prep = if liked { "to" } else { "from" };
                toast(cx, format!("{verb} {n} {what}s {prep} Favorites"), ToastKind::Ok);
            }
        },
    );
}

pub fn set_rating(cx: &mut App, ids: Vec<i64>, stars: u8) {
    lib_task(cx, move |l| l.set_rating(&ids, stars), |_, _| {});
}

pub fn add_to_playlist(cx: &mut App, id: String, name: String, ids: Vec<i64>) {
    let n = ids.len();
    lib_task(
        cx,
        move |l| l.add_to_playlist(&id, &ids),
        move |r, cx| match r {
            Ok(()) => toast(cx, format!("Added {} to “{name}”", crate::format::plural(n as u64, "song")), ToastKind::Ok),
            Err(e) => toast(cx, e.to_string(), ToastKind::Error),
        },
    );
}

/// Asks for a name, creates a playlist with `ids` and opens it (sidebar's newPlaylist).
pub fn new_playlist(cx: &mut App, ids: Vec<i64>) {
    let ids = Rc::new(ids);
    let prompt = Prompt {
        title: "New Playlist".into(),
        label: "Name".into(),
        ok: "Create".into(),
        initial: String::new(),
        on_ok: Rc::new(move |name, _, cx| {
            let ids = (*ids).clone();
            lib_task(
                cx,
                move |l| l.create_playlist(&name, &ids),
                |r, cx| match r {
                    Ok(id) => navigate(cx, Route::Playlist { id }),
                    Err(e) => toast(cx, e.to_string(), ToastKind::Error),
                },
            );
        }),
    };
    app_state(cx).update(cx, |s, cx| {
        s.prompt = Some(prompt);
        cx.notify();
    });
}

pub fn open_get_info(cx: &mut App, ids: Vec<i64>) {
    app_state(cx).update(cx, |s, cx| {
        s.get_info = if ids.is_empty() { None } else { Some(ids) };
        s.menu = None;
        cx.notify();
    });
}

pub fn open_art(cx: &mut App, a: ArtView) {
    app_state(cx).update(cx, |s, cx| {
        s.art_view = Some(a);
        cx.notify();
    });
}

/// The "Add to playlist" submenu for these tracks.
pub fn playlist_submenu(cx: &App, ids: Rc<Vec<i64>>) -> MenuItem {
    let pls: Vec<PlaylistInfo> = app_state(cx).read(cx).playlists.iter().filter(|p| p.kind != PlaylistKind::Smart).cloned().collect();
    let mut items = vec![{
        let ids = ids.clone();
        MenuItem::new("New playlist…", move |_, cx| new_playlist(cx, (*ids).clone())).icon(Icon::Plus)
    }];
    if !pls.is_empty() {
        items.push(MenuItem::separator());
    }
    for p in pls {
        let ids = ids.clone();
        let (id, name) = (p.id.clone(), p.name.clone());
        items.push(MenuItem::new(p.name.clone(), move |_, cx| add_to_playlist(cx, id.clone(), name.clone(), (*ids).clone())));
    }
    MenuItem::submenu("Add to playlist", items).icon(Icon::Playlist)
}
