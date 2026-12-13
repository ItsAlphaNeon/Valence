//! Right panel (port of `shell/RightPanel.tsx`): what's playing (big art you can open full size,
//! like, rating, track facts, next up), the queue (drag to reorder, remove) and lyrics. Resizable
//! from its left edge.

use std::rc::Rc;

use gpui::{
    AnyElement, App, AppContext, Context, Entity, InteractiveElement, IntoElement, MouseButton, ParentElement, Render, ScrollHandle,
    SharedString, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};

use crate::ui::truncated;
use crate::{
    backend::{LikeTarget, PlayerCommand, SleepTimer},
    format,
    shell::{lyrics::LyricsView, playerbar},
    state::{self, ArtView, Panel, RIGHT_MIN, Route, album_route, app_state, cmd, playback},
    theme::{Theme, theme},
    ui::{Artwork, Icon, IconButton, empty, heart, ic, mouse_tracker, pill_sized, scroll, stars, tooltip},
    views::queue::queue_list,
};

pub struct RightPanel {
    scroll: ScrollHandle,
    lyrics: Entity<LyricsView>,
    history: bool,
    resizing: bool,
}

impl RightPanel {
    pub fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&app_state(cx), |_, _, cx| cx.notify()).detach();
        cx.observe(&playback(cx), |_, _, cx| cx.notify()).detach();
        RightPanel { scroll: ScrollHandle::new(), lyrics: cx.new(|cx| LyricsView::new(false, cx)), history: false, resizing: false }
    }
}

fn card(t: &Theme) -> gpui::Div {
    div().rounded(px(t.r_md)).border_1().border_color(t.sep).px(px(16.)).py(px(14.)).mb(px(14.))
}

fn card_title(text: &str, t: &Theme) -> gpui::Div {
    div().mb(px(10.)).text_size(px(13.)).font_weight(gpui::FontWeight::BOLD).text_color(t.accent).child(text.to_string())
}

fn info_panel(cx: &mut App) -> AnyElement {
    let t = theme(cx);
    let pb = playback(cx).read(cx);
    let Some(cur) = pb.state.current.clone() else {
        return empty(
            Some(Icon::Songs),
            "Nothing playing",
            Some(div().child("Play something and it shows up here, with its art, details and what's next.").into_any_element()),
            &t,
        )
        .into_any_element();
    };
    let art = pb.art_hash();
    let q = pb.state.queue.clone();
    let (sleep, stop_after) = (pb.state.sleep.clone(), pb.state.stop_after_current);
    let app = app_state(cx).read(cx);
    let track = app.current.clone().filter(|tr| Some(tr.id) == cur.track_id);
    let show_facts = app.setting_bool("ui.panel.facts", true);
    let next = q.up_next.first().or(q.context.upcoming.first()).or(q.continuation.as_ref().and_then(|c| c.1.first())).cloned();
    let sl = playerbar::sleep_label(&sleep);
    let album_title = if cur.album.is_empty() { cur.title.clone() } else { cur.album.clone() };
    let artist = track.as_ref().map(|t| t.album_artist.clone()).filter(|a| !a.is_empty()).unwrap_or_else(|| cur.artist.clone());
    let av =
        ArtView { hash: art.clone(), album_id: track.as_ref().and_then(|t| t.album_id), title: album_title.clone(), sub: artist.clone() };
    let nav_album = track.as_ref().and_then(|t| t.album_id.map(|id| album_route(id, &t.hq_rip)));
    let mut d = div()
        .flex()
        .flex_col()
        .child(
            div()
                .id("rp-art")
                .group("rp-art")
                .relative()
                .w_full()
                .rounded(px(t.r_xs))
                .overflow_hidden()
                .cursor_pointer()
                .child(Artwork::new(art.as_deref(), 640, album_title.clone()).full())
                .child(
                    div()
                        .absolute()
                        .right(px(10.))
                        .bottom(px(10.))
                        .size(px(32.))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(gpui::hsla(0., 0., 0., 0.6))
                        .opacity(0.)
                        .group_hover("rp-art", |s| s.opacity(1.))
                        .child(ic(Icon::ZoomIn, 18., gpui::white())),
                )
                .tooltip(tooltip("View artwork"))
                .on_click(move |_, _, cx| state::open_art(cx, av.clone())),
        )
        .child(
            div()
                .flex()
                .items_start()
                .gap(px(8.))
                .mt(px(16.))
                .mb(px(14.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            crate::ui::link("rp-title", cur.title.clone(), t.fg, t.fg, {
                                let r = nav_album.clone();
                                move |_, cx| {
                                    if let Some(r) = r.clone() {
                                        state::navigate(cx, r)
                                    }
                                }
                            })
                            .text_size(px(22.))
                            .font_weight(gpui::FontWeight::BOLD)
                            .line_height(gpui::relative(1.2)),
                        )
                        .child(div().mt(px(2.)).text_size(px(15.)).child(crate::ui::link("rp-sub", cur.artist.clone(), t.fg_2, t.fg, {
                            let a = artist.clone();
                            move |_, cx| state::navigate(cx, Route::Artist { artist: a.clone() })
                        }))),
                )
                .when_some(track.clone(), |d, tr| d.child(heart("rp-heart", LikeTarget::Tracks(vec![tr.id]), tr.liked, 20., cx))),
        );
    if let Some(tr) = &track {
        let id = tr.id;
        d = d.child(div().mt(px(-6.)).mb(px(14.)).child(stars(
            "rp-stars",
            tr.rating,
            14.,
            true,
            Some(Rc::new(move |s, _, cx| state::set_rating(cx, vec![id], s))),
            &t,
        )));
    }
    if sl.is_some() || stop_after {
        let (s2, sa) = (sleep.clone(), stop_after);
        d = d.child(
            card(&t)
                .id("rp-sleep")
                .flex()
                .items_center()
                .gap(px(8.))
                .text_color(t.accent)
                .text_size(px(13.))
                .cursor_pointer()
                .child(ic(Icon::Moon, 16., t.accent))
                .child(match &sl {
                    Some(l) => format!("Sleep timer · {l}"),
                    None => "Stopping after this song".into(),
                })
                .on_click(move |e, _, cx| state::show_menu(cx, e.position(), playerbar::sleep_menu(&s2, sa))),
        );
    }
    if let (Some(tr), true) = (&track, show_facts) {
        let mut facts: Vec<(&str, AnyElement)> = vec![];
        if !tr.album.is_empty() {
            let r = nav_album.clone();
            facts.push((
                "Album",
                crate::ui::link("f-album", tr.album.clone(), t.fg, t.fg, move |_, cx| {
                    if let Some(r) = r.clone() {
                        state::navigate(cx, r)
                    }
                })
                .whitespace_normal()
                .into_any_element(),
            ));
        }
        if let Some(y) = tr.year {
            facts.push(("Year", div().child(y.to_string()).into_any_element()));
        }
        if let Some(g) = tr.genre.clone().filter(|g| !g.is_empty()) {
            let g2 = g.clone();
            facts.push((
                "Genre",
                crate::ui::link("f-genre", g, t.fg, t.fg, move |_, cx| state::navigate(cx, Route::Genre { genre: g2.clone() }))
                    .into_any_element(),
            ));
        }
        if let Some(c) = tr.composer.clone().filter(|c| !c.is_empty()) {
            facts.push(("Composer", div().child(c).into_any_element()));
        }
        facts.push((
            "Quality",
            div()
                .flex()
                .child(
                    div()
                        .h(px(16.))
                        .px(px(4.))
                        .rounded(px(3.))
                        .flex()
                        .items_center()
                        .text_size(px(9.5))
                        .font_weight(gpui::FontWeight::BOLD)
                        .bg(if tr.lossless { t.accent } else { t.fg_3 })
                        .text_color(if tr.lossless { t.accent_fg } else { t.panel })
                        .child(format::quality(tr)),
                )
                .into_any_element(),
        ));
        facts.push((
            "Plays",
            div()
                .flex()
                .flex_wrap()
                .child(if tr.play_count > 0 { format::plural(tr.play_count as u64, "play") } else { "Never played".into() })
                .when_some(tr.last_played, |d, lp| {
                    d.child(div().text_color(t.fg_3).child(format!(" · last {}", format::relative_time(Some(lp)))))
                })
                .into_any_element(),
        ));
        facts.push(("Added", div().child(format::relative_time(Some(tr.added_at))).into_any_element()));
        if let Some(l) = tr.liked_at {
            facts.push(("Favorited", div().child(format::relative_time(Some(l))).into_any_element()));
        }
        if let Some(g) = tr.rg_track_gain {
            facts.push(("Loudness", div().child(format!("{}{:.1} dB ReplayGain", if g > 0. { "+" } else { "" }, g)).into_any_element()));
        }
        d = d.child(card(&t).child(card_title("About this track", &t)).child(
            div().flex().flex_col().gap(px(8.)).text_size(px(13.)).children(facts.into_iter().map(|(k, v)| {
                div()
                    .flex()
                    .gap(px(14.))
                    .child(div().w(px(72.)).flex_none().text_color(t.fg_2).child(k))
                    .child(div().flex_1().min_w_0().child(v))
            })),
        ));
    }
    if let Some(n) = next {
        d = d.child(
            card(&t)
                .child(
                    div().flex().items_center().justify_between().child(card_title("Next in queue", &t)).child(
                        div()
                            .id("rp-open-queue")
                            .mb(px(10.))
                            .text_size(px(12.5))
                            .text_color(t.fg_2)
                            .cursor_pointer()
                            .hover(|s| s.underline().text_color(t.fg))
                            .child("Open queue")
                            .on_click(|_, _, cx| app_state(cx).update(cx, |s, cx| s.set_drawer(Some(Panel::Queue), cx))),
                    ),
                )
                .child(
                    div()
                        .id("rp-next")
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .on_click(|e, _, cx| {
                            if e.click_count() == 2 {
                                cmd(cx, PlayerCommand::Next)
                            }
                        })
                        .child(
                            Artwork::new(n.art_hash.as_deref(), 96, if n.album.is_empty() { n.title.clone() } else { n.album.clone() })
                                .size(44.)
                                .radius(2.),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(div().overflow_hidden().whitespace_nowrap().text_size(px(14.)).child(truncated(n.title.clone())))
                                .child(
                                    div()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_size(px(12.5))
                                        .text_color(t.fg_2)
                                        .child(truncated(n.artist.clone())),
                                ),
                        )
                        .child(
                            IconButton::new("rp-skip", Icon::Next)
                                .size(16.)
                                .title("Skip to it")
                                .on_click(|_, _, cx| cmd(cx, PlayerCommand::Next)),
                        ),
                ),
        );
    }
    let _ = SleepTimer::Off;
    d.into_any_element()
}

impl Render for RightPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let app = app_state(cx).read(cx);
        let Some(_) = app.drawer else {
            return div().id("rightpanel");
        };
        let tab = app.drawer.unwrap_or(app.last_panel);
        let w = app.right_w;
        let np = app.route == Route::Nowplaying;
        let me = cx.entity();
        let toggle: crate::state::Callback = Rc::new(move |_, cx| {
            me.update(cx, |v, cx| {
                v.history = !v.history;
                cx.notify();
            })
        });
        let body: AnyElement = match tab {
            Panel::Lyrics => self.lyrics.clone().into_any_element(),
            Panel::Queue => div()
                .id("rp-scroll")
                .size_full()
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .child(div().px(px(14.)).pb(px(24.)).child(queue_list(false, self.history, toggle, cx)))
                .into_any_element(),
            Panel::Info => div()
                .id("rp-scroll")
                .size_full()
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .child(div().px(px(14.)).pb(px(24.)).child(info_panel(cx)))
                .into_any_element(),
        };
        let resizing = self.resizing;
        div()
            .id("rightpanel")
            .relative()
            .w(px(w))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(if np { gpui::hsla(0., 0., 0., 0.3) } else { t.panel })
            .border_t_1()
            .border_l_1()
            .border_color(if np { gpui::hsla(0., 0., 1., 0.08) } else { t.line })
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .h(px(56.))
                    .pl(px(14.))
                    .pr(px(8.))
                    .child(div().flex().gap(px(6.)).children(
                        [(Panel::Info, "Now playing"), (Panel::Queue, "Queue"), (Panel::Lyrics, "Lyrics")].into_iter().map(|(p, label)| {
                            pill_sized(SharedString::from(format!("rp-tab-{label}")), label, tab == p, true, &t)
                                .on_click(move |_, _, cx| app_state(cx).update(cx, |s, cx| s.set_drawer(Some(p), cx)))
                        }),
                    ))
                    .child(div().flex_1().min_w(px(4.)))
                    .child(
                        IconButton::new("rp-close", Icon::Close)
                            .size(16.)
                            .title("Close")
                            .on_click(|_, _, cx| app_state(cx).update(cx, |s, cx| s.set_drawer(None, cx))),
                    ),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(body)
                    .when(tab != Panel::Lyrics, |d| d.child(scroll::scrollbar("rp-bar", &self.scroll))),
            )
            .child(
                div()
                    .id("rp-resize")
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left_0()
                    .w(px(6.))
                    .cursor_col_resize()
                    .when(resizing, |d| d.child(div().absolute().top_0().bottom_0().left_0().w(px(2.)).bg(t.accent)))
                    .hover(|s| s.border_l_2().border_color(t.accent))
                    .tooltip(tooltip("Drag to resize"))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.resizing = true;
                            cx.notify();
                        }),
                    )
                    .when(resizing, |d| {
                        let me = cx.entity();
                        let me2 = me.clone();
                        d.child(mouse_tracker(
                            move |e, window, cx| {
                                let right = f32::from(window.viewport_size().width);
                                let w = right - f32::from(e.position.x);
                                app_state(cx)
                                    .update(cx, |s, cx| if w < RIGHT_MIN - 80. { s.set_drawer(None, cx) } else { s.set_right_w(w, cx) });
                                me.update(cx, |_, cx| cx.notify());
                            },
                            move |_, _, cx| {
                                me2.update(cx, |this, cx| {
                                    this.resizing = false;
                                    cx.notify();
                                })
                            },
                        ))
                    }),
            )
    }
}
