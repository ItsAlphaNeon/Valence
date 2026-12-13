//! The main panel: the current route's view, the sticky header that fades in as you scroll (with
//! the view's title and a play button once its hero has gone), and the optional header colour.
//! Each route starts at the top; back/forward restore where you were.

use std::collections::HashMap;

use gpui::{
    AnyView, App, Context, IntoElement, ParentElement, Render, ScrollHandle, Styled, Subscription, Window, div, linear_color_stop,
    linear_gradient, prelude::FluentBuilder, px,
};

use crate::ui::truncated;
use crate::{
    state::{Route, app_state, playback},
    theme::{Theme, theme},
    ui::{Artwork, play_button, scroll},
    views,
};

pub struct MainArea {
    key: String,
    view: AnyView,
    scroll: ScrollHandle,
    positions: HashMap<String, f32>,
    _sub: Subscription,
}

impl MainArea {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let app = app_state(cx);
        let route = app.read(cx).route.clone();
        let scroll = ScrollHandle::new();
        let view = views::make(&route, scroll.clone(), window, cx);
        let sub = cx.observe_in(&app, window, |this, app, window, cx| {
            let route = app.read(cx).route.clone();
            let key = route.key();
            if key != this.key {
                this.positions.insert(this.key.clone(), scroll::scroll_y(&this.scroll));
                this.scroll = ScrollHandle::new();
                this.view = views::make(&route, this.scroll.clone(), window, cx);
                if let Some(y) = this.positions.get(&key).copied() {
                    // Restore after the new view has laid out once.
                    let h = this.scroll.clone();
                    cx.on_next_frame(window, move |_, _, cx| {
                        scroll::set_scroll_y(&h, y);
                        cx.notify();
                    });
                }
                this.key = key;
            }
            cx.notify();
        });
        MainArea { key: route.key(), view, scroll, positions: HashMap::new(), _sub: sub }
    }
}

impl Render for MainArea {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        CURRENT_SCROLL.with(|s| *s.borrow_mut() = Some(self.scroll.clone()));
        CURRENT_VIEW.with(|v| *v.borrow_mut() = Some(cx.entity().downgrade()));
        let app = app_state(cx).read(cx);
        let route = app.route.clone();
        let header = if app.header.key == self.key { app.header.clone() } else { Default::default() };
        let title = header.title.clone().or_else(|| route.title());
        let y = scroll::scroll_y(&self.scroll);
        let level = if y > 250. {
            3
        } else if y > 56. {
            2
        } else if y > 4. {
            1
        } else {
            0
        };
        let past = level >= if header.strong { 3 } else { 2 };
        let np = route == Route::Nowplaying;
        let hdr = header.color.unwrap_or(t.accent_rgb);
        let glow_h = if header.strong { 460. } else { 300. };
        let glow = t.headers && !np;
        div()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .when(!np, |d| d.bg(t.panel))
            .border_t_1()
            .border_color(t.line)
            .when(glow, |d| {
                let a = if t.dark { 1. } else { 0.55 };
                d.child(div().absolute().left_0().right_0().top(px(-(y.min(600.)))).h(px(glow_h)).bg(linear_gradient(
                    180.,
                    linear_color_stop(hdr.alpha(if header.strong { 0.55 } else { 0.22 } * a), 0.),
                    linear_color_stop(hdr.alpha(0.), 1.),
                )))
            })
            .child(self.view.clone())
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right(px(10.))
                    .h(px(t.sticky_top))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .px(px(24.))
                    .when(past && !np, |d| {
                        let bg = if t.headers { mix(hdr.hsla(), t.panel, 0.22) } else { t.panel };
                        d.bg(bg).border_b_1().border_color(t.sep)
                    })
                    .when(past, |d| {
                        d.when_some(header.play.clone(), |d, play| {
                            d.child(play_button("hdr-play").round(32.).title("Play").on_click(move |_, w, cx| play(w, cx)))
                        })
                        .when_some(title, |d, title| {
                            d.child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_size(px(20.))
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .child(truncated(title)),
                            )
                        })
                    }),
            )
    }
}

/// `color-mix(in oklab, a pct, b)` approximated in sRGB (header tints).
pub fn mix(a: gpui::Hsla, b: gpui::Hsla, pct: f32) -> gpui::Hsla {
    let (a, b) = (gpui::Rgba::from(a), gpui::Rgba::from(b));
    gpui::Rgba { r: a.r * pct + b.r * (1. - pct), g: a.g * pct + b.g * (1. - pct), b: a.b * pct + b.b * (1. - pct), a: 1. }.into()
}

/// The blurred, darkened cover behind Now playing (main area and player bar). GPUI has no blur
/// filter, so the library renders a blurred copy of the cover (`art::BLUR`) and it's stretched here.
pub fn now_playing_backdrop(cx: &mut App) -> impl IntoElement {
    let pb = playback(cx).read(cx);
    let hash = pb.art_hash();
    let title = pb.state.current.as_ref().map(|c| c.album.clone()).unwrap_or_default();
    let has = pb.state.current.is_some();
    let t: std::sync::Arc<Theme> = theme(cx);
    div().absolute().top(px(t.topbar_h)).left_0().right_0().bottom_0().overflow_hidden().bg(t.panel).when(has, |d| {
        d.child(
            div()
                .absolute()
                .top(px(-80.))
                .left(px(-80.))
                .right(px(-80.))
                .bottom(px(-80.))
                .opacity(0.9)
                .child(Artwork::new(hash.as_deref(), valence_core::library::art::BLUR, title).without_letter()),
        )
        .child(div().absolute().top_0().left_0().size_full().bg(gpui::hsla(0., 0., 0., 0.62)))
    })
}

thread_local! {
    static CURRENT_SCROLL: std::cell::RefCell<Option<ScrollHandle>> = const { std::cell::RefCell::new(None) };
    static CURRENT_VIEW: std::cell::RefCell<Option<gpui::WeakEntity<MainArea>>> = const { std::cell::RefCell::new(None) };
}

/// Redraws the main panel (after a programmatic scroll) without invalidating cached views.
pub fn debug_notify(cx: &mut App) {
    if let Some(v) = CURRENT_VIEW.with(|v| v.borrow().clone()) {
        let _ = v.update(cx, |_, cx| cx.notify());
    }
}

pub fn debug_scroll_to(y: f32, _cx: &mut App) {
    CURRENT_SCROLL.with(|s| {
        if let Some(h) = s.borrow().as_ref() {
            scroll::set_scroll_y(h, y);
        }
    });
}

pub fn debug_scroll_by(dy: f32) {
    CURRENT_SCROLL.with(|s| {
        if let Some(h) = s.borrow().as_ref() {
            let y = scroll::scroll_y(h) + dy;
            let max = f32::from(h.max_offset().height);
            scroll::set_scroll_y(h, if y > max { 0. } else { y });
        }
    });
}
