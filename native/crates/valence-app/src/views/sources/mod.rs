//! The source browsers (TIDAL, Bandcamp, Get Rips) and their shared building blocks (port of
//! `views/tidal/source-kit.tsx`): library badges with the live queue state, the download control,
//! job progress, tiles, track rows, the pause banner, error states, "load more" and a measured
//! tile grid. Queue state and the download actions live in [`crate::sources`].

pub mod bandcamp;
pub mod get_rips;
pub mod tidal;

use std::rc::Rc;

use gpui::{
    AnyElement, App, Context, Entity, InteractiveElement, IntoElement, MouseButton, ParentElement, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};
use valence_core::model::{InLibraryBadge, InLibraryStatus};
use valence_import::queue::{JobInfo, JobStatus};
use valence_import::source::{SourceError, SourceErrorKind};
use valence_sources::QueueState;

use crate::{
    format,
    sources::{self, Src},
    state::{self, Callback, ImportTab, MenuItem, Route, app_state},
    theme::{Theme, theme},
    ui::{Artwork, Icon, IconButton, button, empty, ic, progress_bar, spinner, truncated},
    views::import::{ChipKind, chip},
};

pub const GRID_MIN: f32 = 164.;
pub const GRID_GAP: f32 = 22.;

pub type MenuFn = Rc<dyn Fn() -> Vec<MenuItem>>;

pub fn missing_badge() -> InLibraryBadge {
    InLibraryBadge { status: InLibraryStatus::Missing, have: 0, total: 0 }
}

pub fn track_badge(in_library: bool) -> InLibraryBadge {
    if in_library { InLibraryBadge { status: InLibraryStatus::InLibrary, have: 1, total: 1 } } else { missing_badge() }
}

fn badge_box(fg: gpui::Hsla, bg: gpui::Hsla, t: &Theme) -> gpui::Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(3.))
        .h(px(20.))
        .px(px(7.))
        .rounded(px(t.r_sm))
        .bg(bg)
        .text_color(fg)
        .text_size(px(11.))
        .font_weight(gpui::FontWeight::BOLD)
        .whitespace_nowrap()
}

/// `LibraryBadge`: "Downloading" / "Queued" while a job is active, else ✓ In Library or ◐ have/total.
pub fn lib_badge(badge: &InLibraryBadge, queued: Option<QueueState>, compact: bool, t: &Theme) -> Option<AnyElement> {
    if let Some(q) = queued {
        let label = if q == QueueState::Running { "Downloading" } else { "Queued" };
        return Some(badge_box(t.accent, t.accent_soft, t).child(label).into_any_element());
    }
    match badge.status {
        InLibraryStatus::InLibrary => Some(
            badge_box(t.ok, Theme::alpha(t.ok, 0.16), t)
                .child(ic(Icon::Check, 12., t.ok))
                .when(!compact, |d| d.child("In Library"))
                .into_any_element(),
        ),
        InLibraryStatus::Partial => {
            Some(badge_box(t.warn, Theme::alpha(t.warn, 0.18), t).child(format!("◐ {}/{}", badge.have, badge.total)).into_any_element())
        }
        InLibraryStatus::Missing => None,
    }
}

/// The little "E" for explicit releases.
pub fn explicit(big: bool, t: &Theme) -> AnyElement {
    let s = if big { 18. } else { 14. };
    div()
        .flex_none()
        .size(px(s))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(3.))
        .bg(t.surface_active)
        .text_color(t.fg_2)
        .text_size(px(if big { 11. } else { 9. }))
        .font_weight(gpui::FontWeight::BOLD)
        .child("E")
        .into_any_element()
}

/// In-library badge + download icon button; while a job is queued/running the queued badge
/// replaces both (the click marks it queued at once, see [`sources::add_pending`]).
#[allow(clippy::too_many_arguments)]
pub fn download_control(
    id: impl Into<SharedString>,
    badge: Option<&InLibraryBadge>,
    queue: Option<QueueState>,
    compact: bool,
    label: &str,
    icon: Icon,
    on: impl Fn(&mut App) + 'static,
    t: &Theme,
) -> AnyElement {
    let id: SharedString = id.into();
    if queue.is_some() {
        return div()
            .flex()
            .items_center()
            .min_w_0()
            .children(lib_badge(badge.unwrap_or(&missing_badge()), queue, compact, t))
            .into_any_element();
    }
    let have = badge.is_some_and(|b| b.status == InLibraryStatus::InLibrary);
    let title = if have {
        format!("{label} again — files already in your library are kept unless this copy is better")
    } else {
        label.to_string()
    };
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .min_w_0()
        .w_full()
        .children(badge.and_then(|b| lib_badge(b, None, compact, t)))
        .child(div().flex_1())
        .child(
            IconButton::new(id, icon)
                .size(16.)
                .box_size(26.)
                .color(if have { t.fg_3 } else { t.accent })
                .hover_color(t.accent)
                .title(title)
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    on(cx)
                }),
        )
        .into_any_element()
}

/// The big hero button: "Download Album" / "Download Again".
pub fn big_download(
    id: impl Into<SharedString>,
    badge: Option<&InLibraryBadge>,
    label: &str,
    primary: Option<bool>,
    on: impl Fn(&mut App) + 'static,
) -> AnyElement {
    let have = badge.is_some_and(|b| b.status == InLibraryStatus::InLibrary);
    let text = if have { format!("{label} Again") } else { label.to_string() };
    let b = button(id.into(), text).icon(Icon::Download).on_click(move |_, _, cx| on(cx));
    let b = if primary.unwrap_or(!have) { b.primary() } else { b };
    b.title(if have {
        format!("{label} again — files already in your library are kept unless this copy is better")
    } else {
        label.to_string()
    })
    .into_any_element()
}

/// "Downloading · 45%" with a bar for the active job behind a release.
pub fn job_progress(job: Option<&JobInfo>, t: &Theme) -> Option<AnyElement> {
    let job = job?;
    let running = job.status == JobStatus::Running;
    let pct = (job.progress * 100.).round() as i64;
    let what = job
        .message
        .clone()
        .filter(|m| !m.is_empty())
        .or_else(|| job.stage.clone())
        .unwrap_or_else(|| if running { "Downloading".into() } else { "Waiting in the import queue".into() });
    Some(
        div()
            .flex()
            .flex_col()
            .gap(px(5.))
            .w(px(340.))
            .max_w_full()
            .mt(px(10.))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .gap(px(10.))
                    .text_size(px(11.5))
                    .text_color(t.fg_2)
                    .child(div().min_w_0().overflow_hidden().whitespace_nowrap().child(truncated(what)))
                    .when(running && pct > 0, |d| d.child(format!("{pct}%"))),
            )
            .child(progress_bar(if running { job.progress as f32 } else { 0. }, t))
            .into_any_element(),
    )
}

/// Opens a right-click menu built by `menu`.
fn with_menu<E: InteractiveElement>(el: E, menu: Option<MenuFn>) -> E {
    match menu {
        Some(m) => el.on_mouse_down(MouseButton::Right, move |e, _, cx| {
            cx.stop_propagation();
            state::show_menu(cx, e.position, m())
        }),
        None => el,
    }
}

pub struct Tile {
    pub id: SharedString,
    pub art: Option<String>,
    pub title: String,
    pub explicit: bool,
    pub sub: Option<String>,
    pub footer: Option<AnyElement>,
    pub round: bool,
    pub on_open: Option<Callback>,
    pub menu: Option<MenuFn>,
}

impl Tile {
    pub fn new(id: impl Into<SharedString>, art: Option<String>, title: impl Into<String>) -> Self {
        Tile { id: id.into(), art, title: title.into(), explicit: false, sub: None, footer: None, round: false, on_open: None, menu: None }
    }
}

/// `SourceTile`: art, title (+ E), sub line, footer (download control).
pub fn tile(o: Tile, t: &Theme) -> AnyElement {
    let Tile { id, art, title, explicit: e, sub, footer, round, on_open, menu } = o;
    let el = div()
        .id(id.clone())
        .min_w_0()
        .flex()
        .flex_col()
        .pb(px(4.))
        .when(on_open.is_some(), |d| d.cursor_pointer())
        .child(
            div()
                .w_full()
                .rounded(px(if round { 9999. } else { 10. }))
                .overflow_hidden()
                .child(Artwork::new(None, 300, title.clone()).url(art.as_deref()).radius(if round { 9999. } else { 10. }).full()),
        )
        .child(
            div()
                .mt(px(8.))
                .flex()
                .items_center()
                .gap(px(5.))
                .min_w_0()
                .when(round, |d| d.justify_center())
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(t.fs(14.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(t.fg)
                        .child(truncated(title)),
                )
                .when(e, |d| d.child(explicit(false, t))),
        )
        .when_some(sub, |d, s| {
            d.child(
                div()
                    .mt(px(2.))
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(t.fs(12.5))
                    .text_color(t.fg_2)
                    .when(round, |d| d.flex().justify_center())
                    .child(truncated(s)),
            )
        })
        .when_some(footer, |d, f| {
            d.child(
                div()
                    .id((id.clone(), 1usize))
                    .mt(px(5.))
                    .min_h(px(26.))
                    .flex()
                    .items_center()
                    .cursor_default()
                    .child(f)
                    .on_click(|_, _, cx| cx.stop_propagation()),
            )
        })
        .when_some(on_open, |d, f| d.on_click(move |_, w, cx| f(w, cx)));
    with_menu(el, menu).into_any_element()
}

/// Columns for a tile grid `width` wide.
pub fn grid_cols(width: f32) -> u16 {
    (((width + GRID_GAP) / (GRID_MIN + GRID_GAP)).floor() as u16).max(1)
}

/// `.src-grid`: auto-fill columns of at least [`GRID_MIN`].
pub fn grid(width: f32, tiles: Vec<AnyElement>) -> AnyElement {
    div().w_full().grid().grid_cols(grid_cols(width)).gap(px(GRID_GAP)).children(tiles).into_any_element()
}

/// Measures the content width into `slot` (redraws when it changes); put it in a `relative` parent.
pub fn width_probe<V: 'static>(view: Entity<V>, slot: fn(&mut V) -> &mut f32) -> AnyElement {
    gpui::canvas(
        move |b, _, cx| {
            let nw = f32::from(b.size.width);
            view.update(cx, |v, cx| {
                let w = slot(v);
                if (*w - nw).abs() > 0.5 {
                    *w = nw;
                    cx.notify();
                }
            })
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
    .into_any_element()
}

/// A section heading (`.section-title`) with an optional aside.
pub fn section_title(title: impl Into<SharedString>, aside: Option<AnyElement>, t: &Theme) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .mt(px(28.))
        .mb(px(14.))
        .child(div().text_size(px(18.)).font_weight(gpui::FontWeight::BOLD).text_color(t.fg).child(title.into()))
        .children(aside)
        .into_any_element()
}

pub fn count_aside(n: usize, t: &Theme) -> AnyElement {
    div().text_size(px(13.)).text_color(t.fg_3).child(n.to_string()).into_any_element()
}

// ---- track rows ----

pub struct Row {
    pub id: SharedString,
    pub lead: String,
    /// Some = show artwork instead of the number.
    pub art: Option<Option<String>>,
    pub title: String,
    pub explicit: bool,
    pub sub: Option<AnyElement>,
    pub album: Option<AnyElement>,
    pub duration_sec: f64,
    pub right: Option<AnyElement>,
    pub dim: Option<&'static str>,
    pub menu: Option<MenuFn>,
}

const LEAD_W: f32 = 36.;
const TIME_W: f32 = 52.;
const RIGHT_MIN: f32 = 96.;

/// `.src-tr`: lead (# or art), title + sub, album column, right controls, duration.
pub fn track_row(r: Row, even: bool, has_album: bool, t: &Theme) -> AnyElement {
    let Row { id, lead, art, title, explicit: e, sub, album, duration_sec, right, dim, menu } = r;
    let faded = if dim.is_some() { 0.45 } else { 1. };
    let lead_el = match art {
        Some(u) => Artwork::new(None, 64, title.clone()).url(u.as_deref()).size(36.).radius(5.).into_any_element(),
        None => div().text_size(px(12.5)).text_color(t.fg_3).child(lead).into_any_element(),
    };
    let el = div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(12.))
        .min_h(px(48.))
        .px(px(12.))
        .py(px(4.))
        .rounded(px(8.))
        .when(even, |d| d.bg(Theme::alpha(t.surface_2, 0.7)))
        .hover(|s| s.bg(t.surface_hover))
        .child(div().w(px(LEAD_W)).flex_none().flex().justify_center().opacity(faded).child(lead_el))
        .child(
            div()
                .flex_1()
                .flex_basis(px(0.))
                .when(has_album, |d| d.flex_grow())
                .min_w_0()
                .opacity(faded)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .min_w_0()
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_size(t.fs(14.))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(t.fg)
                                .child(truncated(title)),
                        )
                        .when(e, |d| d.child(explicit(false, t))),
                )
                .when_some(sub, |d, s| {
                    d.child(
                        div().mt(px(1.)).min_w_0().overflow_hidden().whitespace_nowrap().text_size(t.fs(12.)).text_color(t.fg_2).child(s),
                    )
                }),
        )
        .when(has_album, |d| {
            d.child(
                div()
                    .flex_1()
                    .flex_basis(px(0.))
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .opacity(faded)
                    .text_size(t.fs(12.))
                    .text_color(t.fg_2)
                    .children(album),
            )
        })
        .child(div().min_w(px(RIGHT_MIN)).flex_none().flex().justify_end().items_center().gap(px(4.)).children(right))
        .child(div().w(px(TIME_W)).flex_none().flex().justify_end().text_size(t.fs(12.5)).text_color(t.fg_2).child(if duration_sec > 0. {
            format::duration((duration_sec * 1000.) as u64)
        } else {
            String::new()
        }))
        .when_some(dim, |d, why| d.tooltip(crate::ui::tooltip(why)));
    with_menu(el, menu).into_any_element()
}

pub fn list_head(album: bool, lead: &str, t: &Theme) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .min_h(px(30.))
        .px(px(12.))
        .mb(px(4.))
        .border_b_1()
        .border_color(t.sep)
        .text_size(px(11.5))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(t.fg_3)
        .child(div().w(px(LEAD_W)).flex_none().flex().justify_center().child(lead.to_string()))
        .child(div().flex_1().flex_basis(px(0.)).child("Title"))
        .when(album, |d| d.child(div().flex_1().flex_basis(px(0.)).child("Album")))
        .child(div().min_w(px(RIGHT_MIN)).flex_none())
        .child(div().w(px(TIME_W)).flex_none().flex().justify_end().child(ic(Icon::Clock, 13., t.fg_3)))
        .into_any_element()
}

/// A muted link inside a row or hero line.
pub fn link_text(id: impl Into<SharedString>, text: impl Into<SharedString>, t: &Theme, f: impl Fn(&mut App) + 'static) -> AnyElement {
    let id: SharedString = id.into();
    div()
        .id(id)
        .flex_none()
        .cursor_pointer()
        .hover(|s| s.underline())
        .child(text.into())
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            f(cx)
        })
        .text_color(t.fg_2)
        .into_any_element()
}

// ---- banners and states ----

/// Banner while the import queue holds this source's jobs (abuse flag, login needed, manual pause).
pub fn pause_banner(src: Src, logged_in: bool, login: Option<Callback>, cx: &App) -> Option<AnyElement> {
    let t = theme(cx);
    let reason = sources::paused(src, cx);
    let notice = sources::model(cx).read(cx).notices.get(&src).cloned();
    if reason.is_none() && notice.is_none() {
        return None;
    }
    let label = src.label();
    let text = reason.clone().or(notice.clone()).unwrap_or_default();
    let lower = text.to_lowercase();
    let wants_login = (lower.contains("log in") || lower.contains("login")) && notice.is_none();
    let (title, detail) = if wants_login {
        (
            format!("{label} downloads are waiting for login."),
            if logged_in {
                "You are logged in again — resume the queued downloads when ready.".to_string()
            } else {
                format!("Log in to {label} to continue the queued downloads.")
            },
        )
    } else {
        (format!("{label} paused downloads (possible account flag) — resume from Import."), text)
    };
    let (ring, bg, icon_c) = if wants_login {
        (Theme::alpha(t.accent, 0.35), t.accent_soft, t.accent)
    } else {
        (Theme::alpha(t.warn, 0.45), Theme::alpha(t.warn, 0.10), t.warn)
    };
    let action = if wants_login && !logged_in {
        login.map(|f| {
            button(("src-banner-login", src as usize), "Log In").small().primary().on_click(move |_, w, cx| f(w, cx)).into_any_element()
        })
    } else if wants_login {
        Some(
            button(("src-banner-resume", src as usize), "Resume Downloads")
                .small()
                .primary()
                .on_click(move |_, _, cx| sources::resume(cx, src))
                .into_any_element(),
        )
    } else {
        Some(
            button(("src-banner-import", src as usize), "Open Import")
                .small()
                .icon(Icon::Inbox)
                .on_click(|_, _, cx| state::navigate(cx, Route::Import { tab: Some(ImportTab::Queue), report: None }))
                .into_any_element(),
        )
    };
    Some(
        div()
            .flex()
            .items_center()
            .gap(px(12.))
            .px(px(14.))
            .py(px(12.))
            .mb(px(18.))
            .rounded(px(t.r_md))
            .border_1()
            .border_color(ring)
            .bg(bg)
            .child(ic(if wants_login { Icon::User } else { Icon::Warning }, 18., icon_c))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(div().text_size(t.fs(13.5)).font_weight(gpui::FontWeight::SEMIBOLD).text_color(t.fg).child(title))
                    .child(div().text_size(t.fs(12.)).text_color(t.fg_2).child(detail)),
            )
            .children(action)
            .into_any_element(),
    )
}

/// `ErrorState`: what went wrong, with Log in / Open Import / Try Again.
pub fn error_state(src: Src, e: &SourceError, retry: Option<Callback>, login: Option<Callback>, t: &Theme) -> AnyElement {
    let c = sources::describe(src, e);
    let icon = match c.kind {
        Some(SourceErrorKind::Auth) => Icon::User,
        Some(SourceErrorKind::Network) => Icon::Refresh,
        _ => Icon::Warning,
    };
    let auth = c.kind == Some(SourceErrorKind::Auth);
    let mut row = div().flex().gap(px(8.)).justify_center();
    if auth && let Some(f) = login {
        row = row.child(button("src-err-login", format!("Log in to {}", src.label())).primary().on_click(move |_, w, cx| f(w, cx)));
    }
    if c.kind == Some(SourceErrorKind::Abuse) {
        row = row.child(
            button("src-err-import", "Open Import")
                .primary()
                .icon(Icon::Inbox)
                .on_click(|_, _, cx| state::navigate(cx, Route::Import { tab: Some(ImportTab::Queue), report: None })),
        );
    }
    if !auth && let Some(f) = retry {
        row = row.child(button("src-err-retry", "Try Again").icon(Icon::Refresh).on_click(move |_, w, cx| f(w, cx)));
    }
    empty(Some(icon), c.title, Some(div().flex().flex_col().items_center().gap(px(14.)).child(c.detail).child(row).into_any_element()), t)
        .into_any_element()
}

pub fn center_spin(label: Option<String>, t: &Theme) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(12.))
        .py(px(90.))
        .child(spinner(22., t))
        .when_some(label, |d, l| d.child(div().text_size(px(12.5)).text_color(t.fg_3).child(l)))
        .into_any_element()
}

/// The footer under a paged list: spinner / Load More / retry, and "50 of 312 albums".
#[allow(clippy::too_many_arguments)]
pub fn load_more(
    has_more: bool,
    loading: bool,
    error: bool,
    on_more: Callback,
    shown: usize,
    total: Option<usize>,
    noun: &str,
    t: &Theme,
) -> AnyElement {
    let action: Option<AnyElement> = if loading {
        Some(spinner(18., t).into_any_element())
    } else if error {
        let f = on_more.clone();
        Some(
            button("src-more", "Couldn’t load more — Try Again")
                .small()
                .icon(Icon::Refresh)
                .on_click(move |_, w, cx| f(w, cx))
                .into_any_element(),
        )
    } else if has_more {
        let f = on_more.clone();
        Some(button("src-more", "Load More").small().on_click(move |_, w, cx| f(w, cx)).into_any_element())
    } else {
        None
    };
    let count = (shown > 0).then(|| match total {
        Some(n) if n > shown => format!("{} of {} {noun}", format::num(shown as u64), format::num(n as u64)),
        _ => format!("{} {noun}", format::num(shown as u64)),
    });
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(10.))
        .pt(px(28.))
        .pb(px(8.))
        .text_size(px(12.))
        .text_color(t.fg_3)
        .children(action)
        .children(count)
        .into_any_element()
}

/// Whether the view is scrolled to within 600px of its end (time to load the next page).
pub fn near_end(scroll: &ScrollHandle) -> bool {
    let max = f32::from(scroll.max_offset().height);
    max <= 0. || crate::ui::scroll::scroll_y(scroll) >= max - 600.
}

/// The hero for a source page: art (url), kicker, title (+E), sub, info lines, chips, actions,
/// progress and a note.
pub struct SrcHero {
    pub art: Option<String>,
    pub round: bool,
    pub kicker: String,
    pub title: String,
    pub explicit: bool,
    pub sub: Option<AnyElement>,
    pub desc: Option<String>,
    pub info: Vec<String>,
    pub chips: Vec<AnyElement>,
    pub actions: Vec<AnyElement>,
    pub progress: Option<AnyElement>,
    pub note: Option<String>,
}

impl SrcHero {
    pub fn new(art: Option<String>, kicker: impl Into<String>, title: impl Into<String>) -> Self {
        SrcHero {
            art,
            round: false,
            kicker: kicker.into(),
            title: title.into(),
            explicit: false,
            sub: None,
            desc: None,
            info: vec![],
            chips: vec![],
            actions: vec![],
            progress: None,
            note: None,
        }
    }
}

pub fn src_hero(h: SrcHero, window: &gpui::Window, t: &Theme) -> AnyElement {
    let vw = f32::from(window.viewport_size().width);
    let art_size = (vw * 0.14).clamp(132., 176.);
    let long = h.title.chars().count() > 28;
    let title_size = if long { (vw * 0.021).clamp(20., 28.) } else { (vw * 0.026).clamp(24., 34.) };
    let radius = if h.round { art_size / 2. } else { t.r_xs };
    div()
        .flex()
        .items_center()
        .gap(px(20.))
        .pt(px(16.))
        .pb(px(18.))
        .mb(px(12.))
        .border_b_1()
        .border_color(t.sep)
        .child(Artwork::new(None, 640, h.title.clone()).url(h.art.as_deref()).size(art_size).radius(radius))
        .child(
            div()
                .min_w_0()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(div().text_size(px(11.5)).font_weight(gpui::FontWeight::BOLD).text_color(t.accent).child(h.kicker.to_uppercase()))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(
                            div()
                                .text_size(px(title_size))
                                .font_weight(gpui::FontWeight::BOLD)
                                .line_height(gpui::relative(1.15))
                                .line_clamp(2)
                                .text_color(t.fg)
                                .child(h.title.clone()),
                        )
                        .when(h.explicit, |d| d.child(explicit(true, t))),
                )
                .when_some(h.sub, |d, s| {
                    d.child(div().flex().flex_wrap().text_size(t.fs(14.5)).font_weight(gpui::FontWeight::MEDIUM).text_color(t.fg).child(s))
                })
                .when_some(h.desc.filter(|s| !s.is_empty()), |d, s| {
                    d.child(div().max_w(px(620.)).text_size(t.fs(12.5)).text_color(t.fg_2).line_clamp(3).child(s))
                })
                .children(h.info.into_iter().filter(|i| !i.is_empty()).map(|i| div().text_size(t.fs(13.5)).text_color(t.fg_2).child(i)))
                .when(!h.chips.is_empty(), |d| d.child(div().flex().flex_wrap().items_center().gap(px(6.)).children(h.chips)))
                .when(!h.actions.is_empty(), |d| {
                    d.child(div().mt(px(6.)).flex().flex_wrap().items_center().gap(px(8.)).children(h.actions))
                })
                .children(h.progress)
                .when_some(h.note, |d, n| d.child(div().mt(px(4.)).max_w(px(560.)).text_size(t.fs(12.)).text_color(t.fg_2).child(n))),
        )
        .into_any_element()
}

/// A plain chip (re-exported for the source views).
pub fn src_chip(text: impl Into<SharedString>, kind: ChipKind, t: &Theme) -> AnyElement {
    chip(text, kind, t).into_any_element()
}

pub fn note(text: impl Into<SharedString>, t: &Theme) -> AnyElement {
    div().max_w(px(560.)).text_size(t.fs(12.)).line_height(gpui::relative(1.45)).text_color(t.fg_2).child(text.into()).into_any_element()
}

/// "Open on X" / "Copy X Link" menu items.
pub fn link_items(url: Option<String>, site: &str) -> Vec<MenuItem> {
    let (u1, u2) = (url.clone(), url);
    vec![
        MenuItem::new(format!("Open on {site}"), move |_, cx| sources::open_link(cx, u1.as_deref())).icon(Icon::Link),
        MenuItem::new(format!("Copy {site} Link"), move |_, cx| sources::copy_link(cx, u2.as_deref())).icon(Icon::Link),
    ]
}

/// A "More" icon button opening `items`.
pub fn more_button(id: impl Into<SharedString>, items: MenuFn) -> AnyElement {
    let id: SharedString = id.into();
    div()
        .id(id.clone())
        .child(IconButton::new((id, 1usize), Icon::More).title("More"))
        .on_mouse_down(MouseButton::Left, move |e, _, cx| {
            cx.stop_propagation();
            state::show_menu(cx, e.position, items())
        })
        .into_any_element()
}

/// Shown when the app runs on generated data (no services).
pub fn no_service(icon: Icon, title: &str, t: &Theme) -> AnyElement {
    empty(Some(icon), title.to_string(), Some(div().child("Not available while the app runs on generated data.").into_any_element()), t)
        .into_any_element()
}

/// Calls `f` once the library version moves (imports finished), debounced by `delay_ms`, so
/// badges catch up quietly.
pub fn on_library_change<V: 'static>(cx: &mut Context<V>, delay_ms: u64, f: fn(&mut V, &mut Context<V>)) {
    let app = app_state(cx);
    let mut seen = app.read(cx).version;
    let gen_ = Rc::new(std::cell::Cell::new(0u64));
    cx.observe(&app, move |_, app, cx| {
        let v = app.read(cx).version;
        if v == seen {
            return;
        }
        seen = v;
        let g = gen_.get() + 1;
        gen_.set(g);
        let gen2 = gen_.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(delay_ms)).await;
            if gen2.get() != g {
                return;
            }
            let _ = this.update(cx, f);
        })
        .detach();
    })
    .detach();
}

/// Redraws on queue and session changes.
pub fn observe_sources<V: 'static>(cx: &mut Context<V>) {
    cx.observe(&sources::model(cx), |_, _, cx| cx.notify()).detach();
    cx.observe(&crate::imports::model(cx), |_, _, cx| cx.notify()).detach();
}

/// A loaded remote value (`useRemote`): data, error, loading, and a sequence so stale answers drop.
pub struct Remote<T> {
    pub data: Option<T>,
    pub error: Option<SourceError>,
    pub loading: bool,
    seq: u64,
}

impl<T> Default for Remote<T> {
    fn default() -> Self {
        Remote { data: None, error: None, loading: false, seq: 0 }
    }
}

/// Loads `f` into `slot(view)`; `quiet` keeps the current data (and shows no spinner) and keeps it
/// on failure.
pub fn fetch<V: 'static, T: Send + 'static>(
    view: &mut V,
    cx: &mut Context<V>,
    slot: fn(&mut V) -> &mut Remote<T>,
    quiet: bool,
    f: impl FnOnce(&crate::backend::Sources) -> Result<T, SourceError> + Send + 'static,
) {
    let Some(s) = sources::service(cx) else { return };
    let r = slot(view);
    r.seq += 1;
    let n = r.seq;
    if !quiet {
        r.loading = true;
        r.error = None;
    }
    let rx = sources::blocking(move || f(&s));
    cx.spawn(async move |this, cx| {
        let Ok(res) = rx.await else { return };
        let _ = this.update(cx, |v, cx| {
            let r = slot(v);
            if r.seq != n {
                return;
            }
            r.loading = false;
            match res {
                Ok(d) => {
                    r.data = Some(d);
                    r.error = None;
                }
                Err(e) => {
                    if !(quiet && r.data.is_some()) {
                        r.data = None;
                        r.error = Some(e);
                    }
                }
            }
            cx.notify();
        });
    })
    .detach();
}

/// The release type label from TIDAL's album `type`.
pub fn release_type(kind: &str, tracks: u32) -> &'static str {
    match kind.to_ascii_uppercase().as_str() {
        "EP" => "EP",
        "SINGLE" => "Single",
        "COMPILATION" => "Compilation",
        "ALBUM" => "Album",
        _ if tracks > 0 && tracks <= 3 => "Single",
        _ => "Album",
    }
}

pub fn join_dot(parts: impl IntoIterator<Item = Option<String>>) -> String {
    parts.into_iter().flatten().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
}
