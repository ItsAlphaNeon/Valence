//! Page building blocks shared by album, artist and playlist pages (port of `components/Hero.tsx`):
//! the hero with its cover (opens the art viewer), the action row, shelves, and the sticky
//! header's colour/title.

use gpui::{
    AnyElement, App, AppContext, Context, InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled,
    Window, div, prelude::FluentBuilder, px,
};

use crate::{
    backend::{QueueSource, SourceKind},
    state::{self, ArtView, Callback, ViewHeader, app_state, playback},
    theme::{Rgb, Theme, header_color, theme},
    ui::{Artwork, tooltip},
};

/// Whether `source` is what's playing (so play buttons show pause): (current, playing).
pub fn source_playing(cx: &App, f: impl Fn(&QueueSource) -> bool) -> (bool, bool) {
    let pb = playback(cx).read(cx);
    let cur = pb.state.current.is_some() && pb.state.queue.context.source.as_ref().is_some_and(&f);
    (cur, cur && pb.state.playing)
}

pub fn is_source(kind: SourceKind, id: &str) -> impl Fn(&QueueSource) -> bool + '_ {
    move |s: &QueueSource| s.kind == kind && s.id.as_deref() == Some(id)
}

/// Looks up the art colour of `hash` in the background, then sets the sticky header.
pub fn set_header<V: 'static>(hash: Option<String>, strong: bool, title: Option<String>, play: Option<Callback>, cx: &mut Context<V>) {
    let key = app_state(cx).read(cx).route.key();
    let apply = move |color: Option<Rgb>, cx: &mut App| {
        let h = ViewHeader { key: key.clone(), color, strong, title: title.clone(), play: play.clone() };
        app_state(cx).update(cx, |s, cx| s.set_header(h, cx));
    };
    match hash {
        None => apply(None, cx),
        Some(h) => {
            let lib = state::backend(cx).lib.clone();
            cx.spawn(async move |_, cx| {
                let c = cx.background_spawn(async move { lib.art_color(&h).map(header_color) }).await;
                let _ = cx.update(|cx| apply(c, cx));
            })
            .detach();
        }
    }
}

pub struct HeroOpts {
    pub art: Option<(Option<String>, Option<i64>)>,
    pub tile: Option<AnyElement>,
    pub round: bool,
    pub kicker: Option<String>,
    pub title: String,
    pub sub: Option<AnyElement>,
    pub info: Option<String>,
    pub art_sub: String,
}

/// `.hero`: cover (132–176px), kicker, title (2 lines max), sub line, info line.
pub fn hero(o: HeroOpts, window: &Window, cx: &App) -> AnyElement {
    let t = theme(cx);
    let vw = f32::from(window.viewport_size().width);
    let art_size = (vw * 0.14).clamp(132., 176.);
    let long = o.title.chars().count() > 28;
    let title_size = if long { (vw * 0.021).clamp(20., 28.) } else { (vw * 0.026).clamp(24., 34.) };
    let art = match (o.tile, o.art) {
        (Some(tile), _) => Some(tile),
        (None, Some((hash, album_id))) => {
            let av = ArtView { hash: hash.clone(), album_id, title: o.title.clone(), sub: o.art_sub.clone() };
            Some(
                div()
                    .id("hero-art")
                    .flex_none()
                    .cursor_pointer()
                    .tooltip(tooltip("View artwork"))
                    .child(Artwork::new(hash.as_deref(), 640, o.title.clone()).size(art_size).radius(if o.round {
                        art_size / 2.
                    } else {
                        t.r_xs
                    }))
                    .on_click(move |_, _, cx| state::open_art(cx, av.clone()))
                    .into_any_element(),
            )
        }
        _ => None,
    };
    div()
        .flex()
        .items_center()
        .gap(px(20.))
        .pt(px(16.))
        .pb(px(18.))
        .mb(px(4.))
        .border_b_1()
        .border_color(t.sep)
        .children(art)
        .child(
            div()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(6.))
                .when_some(o.kicker, |d, k| {
                    d.child(div().text_size(px(11.5)).font_weight(gpui::FontWeight::BOLD).text_color(t.accent).child(k.to_uppercase()))
                })
                .child(
                    div()
                        .text_size(px(title_size))
                        .font_weight(gpui::FontWeight::BOLD)
                        .line_height(gpui::relative(1.15))
                        .line_clamp(2)
                        .text_color(t.fg)
                        .child(o.title.clone()),
                )
                .when_some(o.sub, |d, s| {
                    d.child(div().text_size(t.fs(14.5)).font_weight(gpui::FontWeight::MEDIUM).text_color(t.fg).child(s))
                })
                .when_some(o.info.filter(|i| !i.is_empty()), |d, i| d.child(div().text_size(t.fs(13.5)).text_color(t.fg_2).child(i))),
        )
        .into_any_element()
}

/// Musicolet's action row over a list.
pub fn action_bar(children: Vec<AnyElement>) -> AnyElement {
    div().flex().items_center().gap(px(6.)).mt(px(10.)).mb(px(12.)).children(children).into_any_element()
}

/// A titled row of cards, "Show all" when there's more.
pub fn shelf(
    id: &'static str,
    title: impl Into<SharedString>,
    sub: Option<String>,
    on_more: Option<crate::state::Callback>,
    cards: Vec<AnyElement>,
    t: &Theme,
) -> AnyElement {
    let title = title.into();
    div()
        .my(px(28.))
        .child(
            div()
                .flex()
                .items_end()
                .justify_between()
                .gap(px(16.))
                .mb(px(14.))
                .child(
                    div()
                        .child(div().text_size(px(18.)).font_weight(gpui::FontWeight::BOLD).text_color(t.fg).child(title))
                        .when_some(sub, |d, s| d.child(div().mt(px(4.)).text_size(px(13.)).text_color(t.fg_2).child(s))),
                )
                .when_some(on_more, |d, f| {
                    d.child(
                        div()
                            .id((id, 0usize))
                            .text_size(px(13.))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(t.accent)
                            .cursor_pointer()
                            .hover(|s| s.underline())
                            .child("Show all")
                            .on_click(move |_, w, cx| f(w, cx)),
                    )
                }),
        )
        .child(
            div()
                .id((id, 1usize))
                .flex()
                .gap(px(16.))
                .overflow_x_scroll()
                .pb(px(8.))
                .children(cards.into_iter().map(|c| div().w(px(180.)).flex_none().child(c))),
        )
        .into_any_element()
}

/// Spinner while loading.
pub fn loading(t: &Theme) -> AnyElement {
    div().flex().justify_center().py(px(80.)).child(crate::ui::spinner(18., t)).into_any_element()
}
