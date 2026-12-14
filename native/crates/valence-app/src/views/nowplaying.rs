//! Now playing (port of `NowPlayingView` in `views/library/NowPlaying.tsx`): the phone's player
//! screen over the blurred cover — big art, title with artist and album under it, heart / info /
//! add to playlist / options and repeat / shuffle, the seek row and the controls; lyrics or what's
//! up next beside it on wide windows. Text is light over the darkened cover whatever the palette.

use std::rc::Rc;

use gpui::{
    AnyElement, App, AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Window, div, hsla, prelude::FluentBuilder, px,
};

use crate::ui::truncated;
use crate::{
    backend::{LikeTarget, PlayerCommand, RepeatMode},
    format,
    shell::{lyrics::LyricsView, playerbar},
    state::{self, ArtView, MenuItem, Route, album_route, app_state, cmd, playback},
    theme::theme,
    ui::{Artwork, Icon, IconButton, empty, heart, pill, slider, tooltip},
    views::{common::set_header, frame, queue::queue_list},
};

pub struct NowPlayingView {
    scroll: ScrollHandle,
    lyrics: Entity<LyricsView>,
    side_scroll: ScrollHandle,
    seek_drag: Option<f32>,
    history: bool,
}

impl NowPlayingView {
    pub fn new(scroll: ScrollHandle, cx: &mut Context<Self>) -> Self {
        cx.observe(&playback(cx), |_, _, cx| cx.notify()).detach();
        cx.observe(&crate::state::position_tick(cx), |_, _, cx| cx.notify()).detach();
        cx.observe(&app_state(cx), |_, _, cx| cx.notify()).detach();
        let title = playback(cx).read(cx).state.current.as_ref().map(|c| c.title.clone()).unwrap_or_else(|| "Now playing".into());
        set_header(None, false, Some(title), None, cx);
        NowPlayingView {
            scroll,
            lyrics: cx.new(|cx| LyricsView::new(true, cx)),
            side_scroll: ScrollHandle::new(),
            seek_drag: None,
            history: false,
        }
    }
}

impl Render for NowPlayingView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let pb = playback(cx).read(cx);
        let Some(cur) = pb.state.current.clone() else {
            return frame(
                "np",
                &self.scroll,
                vec![
                    empty(
                        Some(Icon::PlayCircle),
                        "Nothing playing",
                        Some(div().child("Pick a song in Albums, Artists or Playlists.").into_any_element()),
                        &t,
                    )
                    .into_any_element(),
                ],
                cx,
            );
        };
        // Light text over the darkened cover.
        let fg = gpui::white();
        let fg2 = hsla(0., 0., 1., 0.78);
        let fg3 = hsla(0., 0., 1., 0.55);
        let (playing, shuffle, repeat, volume, muted) =
            (pb.state.playing, pb.state.shuffle, pb.state.repeat, pb.state.volume, pb.state.muted);
        let (sleep, stop_after) = (pb.state.sleep.clone(), pb.state.stop_after_current);
        let hash = pb.art_hash();
        let (pos, dur) = (pb.position_ms, pb.duration());
        let app = app_state(cx).read(cx);
        let track = app.current.clone().filter(|tr| Some(tr.id) == cur.track_id);
        let side_next = app.setting_str("ui.np.side", "lyrics") == "next";
        let has_lyrics = matches!(&app.lyrics, Some((_, Some(_))));
        let remaining = app.setting_bool("ui.player.remaining", false);
        let vh = f32::from(window.viewport_size().height);
        let vw = f32::from(window.viewport_size().width);
        let wide = vw > 1100.;
        let art_size = (vh - t.topbar_h - 80. - 350.).clamp(200., 500.);
        let rip = track.as_ref().is_some_and(|x| !x.hq_rip.is_empty());
        let line2 = if rip { track.as_ref().and_then(|x| x.rip_game.clone()).unwrap_or(cur.artist.clone()) } else { cur.artist.clone() };
        let go_line2: Rc<dyn Fn(&mut App)> = {
            let (game, artist) = (
                track.as_ref().and_then(|x| x.rip_game.clone()).filter(|_| rip),
                track.as_ref().map(|x| x.album_artist.clone()).filter(|a| !a.is_empty()).unwrap_or(cur.artist.clone()),
            );
            Rc::new(move |cx| match &game {
                Some(g) => state::navigate(cx, Route::Game { game: g.clone() }),
                None => state::navigate(cx, Route::Artist { artist: artist.clone() }),
            })
        };
        let album_route_opt = track.as_ref().and_then(|x| x.album_id.map(|id| album_route(id, &x.hq_rip)));
        let av = ArtView {
            hash: hash.clone(),
            album_id: track.as_ref().and_then(|x| x.album_id),
            title: if cur.album.is_empty() { cur.title.clone() } else { cur.album.clone() },
            sub: cur.artist.clone(),
        };
        let line = |id: &'static str, text: String, f: Rc<dyn Fn(&mut App)>| {
            div()
                .id(id)
                .mt(px(4.))
                .text_size(px(17.))
                .text_color(fg2)
                .overflow_hidden()
                .whitespace_nowrap()
                .cursor_pointer()
                .hover(move |s| s.text_color(fg).underline())
                .child(truncated(text))
                .on_click(move |_, _, cx| f(cx))
        };
        let tid = track.as_ref().map(|x| x.id);
        let options = {
            let (r, l2, av2, sleep2) = (album_route_opt.clone(), go_line2.clone(), av.clone(), sleep.clone());
            move |pos: gpui::Point<gpui::Pixels>, cx: &mut App| {
                let mut items = vec![];
                if let Some(r) = r.clone() {
                    items.push(MenuItem::new("Go to album", move |_, cx| state::navigate(cx, r.clone())).icon(Icon::Albums));
                }
                let l2 = l2.clone();
                items.push(MenuItem::new(if rip { "Go to game" } else { "Go to artist" }, move |_, cx| l2(cx)).icon(if rip {
                    Icon::Rips
                } else {
                    Icon::Artists
                }));
                let av = av2.clone();
                items.push(MenuItem::new("View artwork", move |_, cx| state::open_art(cx, av.clone())).icon(Icon::Image));
                if let Some(id) = tid {
                    items.push(
                        MenuItem::new("Show in File Explorer", move |_, cx| state::lib_task(cx, move |l| l.reveal(id), |_, _| {}))
                            .icon(Icon::Folder),
                    );
                }
                items.push(MenuItem::separator());
                items.extend(playerbar::sleep_menu(&sleep2, stop_after));
                state::show_menu(cx, pos, items);
            }
        };
        let quick_btn = |id: &'static str, icon: Icon| {
            IconButton::new(id, icon).size(24.).box_size(44.).color(fg2).hover_color(fg).hover_bg(Some(hsla(0., 0., 1., 0.08)))
        };
        let quick = div()
            .flex()
            .items_center()
            .gap(px(2.))
            .mt(px(16.))
            .mx(px(-10.))
            .when_some(track.clone(), |d, tr| {
                d.child(heart("np-heart", LikeTarget::Tracks(vec![tr.id]), tr.liked, 24., cx).box_size(44.).color(fg2).active_color(fg))
            })
            .child(quick_btn("np-info", Icon::Info).title("Song info").disabled(tid.is_none()).on_click(move |_, _, cx| {
                if let Some(id) = tid {
                    state::open_get_info(cx, vec![id])
                }
            }))
            .child(quick_btn("np-add", Icon::PlaylistAdd).title("Add to playlists").disabled(tid.is_none()).on_click(move |e, _, cx| {
                if let Some(id) = tid {
                    let item = state::playlist_submenu(cx, Rc::new(vec![id]));
                    state::show_menu(cx, e.position(), item.submenu)
                }
            }))
            .child(quick_btn("np-more", Icon::More).title("Options for this song").on_click(move |e, _, cx| options(e.position(), cx)))
            .child(div().flex_1())
            .child(
                quick_btn("np-repeat", if repeat == RepeatMode::One { Icon::RepeatOne } else { Icon::Repeat })
                    .color(if repeat != RepeatMode::Off { fg } else { fg2 })
                    .title(match repeat {
                        RepeatMode::Off => "Repeat: off",
                        RepeatMode::All => "Repeat: queue",
                        RepeatMode::One => "Repeat: this song",
                    })
                    .on_click(|_, _, cx| cmd(cx, PlayerCommand::CycleRepeat)),
            )
            .child(
                quick_btn("np-shuffle", Icon::Shuffle)
                    .color(if shuffle { fg } else { fg2 })
                    .title(if shuffle { "Shuffle: on" } else { "Shuffle: off" })
                    .on_click(move |_, _, cx| cmd(cx, PlayerCommand::SetShuffle(!shuffle))),
            );
        let shown = self.seek_drag.map(|v| v as u64).unwrap_or(pos);
        let (me, me2) = (cx.entity(), cx.entity());
        let seek = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .mt(px(6.))
            .text_size(px(14.))
            .text_color(fg)
            .child(div().min_w(px(40.)).child(format::duration(shown)))
            .child(
                slider("np-seek", shown as f32, dur.max(1) as f32)
                    .colors(hsla(0., 0., 1., 0.26), fg)
                    .on_change(move |v, _, cx| {
                        me.update(cx, |this, cx| {
                            this.seek_drag = Some(v);
                            cx.notify();
                        })
                    })
                    .on_commit(move |v, _, cx| {
                        me2.update(cx, |this, cx| {
                            this.seek_drag = None;
                            cx.notify();
                        });
                        cmd(cx, PlayerCommand::Seek(v as u64))
                    }),
            )
            .child(
                div()
                    .id("np-total")
                    .min_w(px(40.))
                    .flex()
                    .justify_end()
                    .cursor_pointer()
                    .child(if remaining { format!("-{}", format::duration(dur.saturating_sub(shown))) } else { format::duration(dur) })
                    .on_click(move |_, _, cx| {
                        app_state(cx).update(cx, |s, cx| s.set_setting("ui.player.remaining", (!remaining).into(), cx))
                    }),
            );
        let ctl = |id: &'static str, icon: Icon, size: f32, boxs: f32, color| {
            IconButton::new(id, icon).size(size).box_size(boxs).color(color).hover_color(fg).hover_bg(Some(hsla(0., 0., 1., 0.08)))
        };
        let controls = div()
            .flex()
            .items_center()
            .justify_between()
            .mt(px(6.))
            .mx(px(-19.))
            .child(
                div()
                    .id("np-vol")
                    .tooltip(tooltip(format!(
                        "{} · volume {}% (scroll to change)",
                        if muted { "Unmute" } else { "Mute" },
                        (volume * 100.).round()
                    )))
                    .on_scroll_wheel(move |e, window, cx| {
                        let dy = f32::from(e.delta.pixel_delta(window.line_height()).y);
                        cmd(cx, PlayerCommand::SetVolume((volume + dy.signum() * 0.05).clamp(0., 1.)))
                    })
                    .child(
                        ctl("np-mute", playerbar::volume_icon(volume, muted), 22., 60., fg2)
                            .on_click(move |_, _, cx| cmd(cx, PlayerCommand::SetMuted(!muted))),
                    ),
            )
            .child(ctl("np-prev", Icon::Prev, 40., 60., fg).title("Previous").on_click(|_, _, cx| cmd(cx, PlayerCommand::Prev)))
            .child(
                ctl("np-play", if playing { Icon::Pause } else { Icon::Play }, 64., 92., fg)
                    .title(if playing { "Pause" } else { "Play" })
                    .on_click(|_, _, cx| cmd(cx, PlayerCommand::Toggle)),
            )
            .child(ctl("np-next", Icon::Next, 40., 60., fg).title("Next").on_click(|_, _, cx| cmd(cx, PlayerCommand::Next)))
            .child(
                ctl("np-eq", Icon::Eq, 22., 60., fg2)
                    .title("Equalizer")
                    .on_click(|_, _, cx| state::navigate(cx, Route::Settings { section: Some("playback".into()) })),
            );
        let av2 = av.clone();
        let player = div()
            .flex()
            .flex_col()
            .min_w(px(320.))
            .w(px(if wide { 500. } else { 520. }))
            .flex_none()
            .child(
                div().flex().justify_center().child(
                    div()
                        .id("np-art")
                        .cursor_pointer()
                        .child(Artwork::new(hash.as_deref(), 1000, cur.album.clone()).size(art_size).radius(2.))
                        .tooltip(tooltip("View artwork"))
                        .on_click(move |_, _, cx| state::open_art(cx, av2.clone())),
                ),
            )
            .child(
                div()
                    .mt(px(18.))
                    .text_center()
                    .text_size(px(24.))
                    .font_weight(gpui::FontWeight::BOLD)
                    .line_height(gpui::relative(1.25))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_color(fg)
                    .child(truncated(cur.title.clone())),
            )
            .child(div().flex().justify_center().child(line("np-line2", line2, go_line2.clone())))
            .when(!cur.album.is_empty(), |d| {
                let r = album_route_opt.clone();
                d.child(div().flex().justify_center().child(line(
                    "np-album",
                    cur.album.clone(),
                    Rc::new(move |cx| {
                        if let Some(r) = r.clone() {
                            state::navigate(cx, r)
                        }
                    }),
                )))
            })
            .child(quick)
            .child(seek)
            .child(controls);
        let me3 = cx.entity();
        let toggle: crate::state::Callback = Rc::new(move |_, cx| {
            me3.update(cx, |v, cx| {
                v.history = !v.history;
                cx.notify();
            })
        });
        let side_body: AnyElement = if side_next {
            div()
                .id("np-next")
                .size_full()
                .overflow_y_scroll()
                .track_scroll(&self.side_scroll)
                .child(queue_list(false, self.history, toggle, cx))
                .into_any_element()
        } else if has_lyrics {
            self.lyrics.clone().into_any_element()
        } else {
            empty(
                Some(Icon::Lyrics),
                "No lyrics for this song",
                Some(div().text_color(fg2).child("Valence looks lyrics up on import. You can add them in Get Info.").into_any_element()),
                &t,
            )
            .into_any_element()
        };
        let side_h = vh - t.topbar_h - 80. - t.sticky_top - 12.;
        let side = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h(px(if wide { side_h } else { vh * 0.6 }))
            .child(div().flex().gap(px(8.)).mb(px(10.)).children([("lyrics", "Lyrics"), ("next", "Up next")].into_iter().map(
                |(v, label)| {
                    pill(SharedString::from(format!("np-side-{v}")), label, (v == "next") == side_next, &t)
                        .on_click(move |_, _, cx| app_state(cx).update(cx, |s, cx| s.set_setting("ui.np.side", v.into(), cx)))
                },
            )))
            // gpui hands a wheel event to every scroll area under the mouse, so without this the
            // whole page scrolls along with the lyrics or the queue.
            .child(div().id("np-side-body").flex_1().min_h_0().on_scroll_wheel(|_, _, cx| cx.stop_propagation()).child(side_body));
        let _ = fg3;
        let body = div()
            .flex()
            .when(!wide, |d| d.flex_col().items_center())
            .gap(px(if wide { 56. } else { 24. }))
            .items_start()
            .pt(px(-20.))
            .px(px(16.))
            .pb(px(24.))
            .child(player)
            .child(side);
        frame("np", &self.scroll, vec![body.into_any_element()], cx)
    }
}
