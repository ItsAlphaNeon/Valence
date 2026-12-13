//! Player bar (port of `shell/PlayerBar.tsx`): now playing (cover, title, heart) | shuffle,
//! previous, play, next, repeat and the seek line | sleep timer, panels, mini player, volume.
//! Shuffle and repeat are white when on and grey when off, like the phone.

use gpui::{
    App, Context, InteractiveElement, IntoElement, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder, px,
};

use crate::{
    backend::{LikeTarget, PlayerCommand, RepeatMode, SleepTimer, SourceKind},
    format,
    shell::hover_layer,
    state::{self, MenuItem, Panel, Route, album_route, app_state, cmd, playback},
    theme::theme,
    ui::{Artwork, Icon, IconButton, heart, ic, slider, spinner, tooltip},
};

pub struct PlayerBar {
    seek_drag: Option<f32>,
}

impl PlayerBar {
    pub fn new(cx: &mut Context<Self>) -> Self {
        cx.observe(&app_state(cx), |_, _, cx| cx.notify()).detach();
        cx.observe(&playback(cx), |_, _, cx| cx.notify()).detach();
        cx.observe(&crate::state::position_tick(cx), |_, _, cx| cx.notify()).detach();
        PlayerBar { seek_drag: None }
    }
}

pub fn sleep_label(t: &SleepTimer) -> Option<String> {
    match t {
        SleepTimer::Time { ends_at, .. } => {
            let left = (*ends_at - format::now_ms()).max(0);
            let m = left / 60000;
            Some(if m >= 60 { format!("{}:{:02} h", m / 60, m % 60) } else { format!("{m}:{:02}", (left % 60000) / 1000) })
        }
        SleepTimer::Track => Some("End of song".into()),
        SleepTimer::Album => Some("End of album".into()),
        SleepTimer::Off => None,
    }
}

pub fn sleep_menu(sleep: &SleepTimer, stop_after: bool) -> Vec<MenuItem> {
    let timed = |minutes: u32| {
        let label = if minutes >= 60 {
            format!("{} hour{}", minutes / 60, if minutes > 60 { "s" } else { "" })
        } else {
            format!("{minutes} minutes")
        };
        let checked = matches!(sleep, SleepTimer::Time { minutes: m, .. } if *m == minutes);
        MenuItem::new(label, move |_, cx| {
            cmd(cx, PlayerCommand::SetSleepTimer(SleepTimer::Time { ends_at: format::now_ms() + minutes as i64 * 60_000, minutes }))
        })
        .checked(checked)
    };
    let mut v = vec![MenuItem::header("Sleep timer")];
    for m in [5, 15, 30, 45, 60, 120] {
        v.push(timed(m));
    }
    v.push(
        MenuItem::new("End of song", |_, cx| cmd(cx, PlayerCommand::SetSleepTimer(SleepTimer::Track))).checked(*sleep == SleepTimer::Track),
    );
    v.push(
        MenuItem::new("End of album", |_, cx| cmd(cx, PlayerCommand::SetSleepTimer(SleepTimer::Album)))
            .checked(*sleep == SleepTimer::Album),
    );
    if *sleep != SleepTimer::Off {
        v.push(MenuItem::new("Turn off timer", |_, cx| cmd(cx, PlayerCommand::SetSleepTimer(SleepTimer::Off))).icon(Icon::Close));
    }
    v.push(MenuItem::separator());
    v.push(
        MenuItem::new("Stop after current song", move |_, cx| cmd(cx, PlayerCommand::SetStopAfterCurrent(!stop_after))).checked(stop_after),
    );
    v
}

pub fn open_now_playing(cx: &mut App) {
    let app = app_state(cx);
    app.update(cx, |s, cx| if s.route == Route::Nowplaying { s.go_back(cx) } else { s.navigate(Route::Nowplaying, cx) });
}

pub fn volume_icon(volume: f32, muted: bool) -> Icon {
    if muted || volume == 0. {
        Icon::Mute
    } else if volume < 0.5 {
        Icon::VolumeLow
    } else {
        Icon::Volume
    }
}

impl Render for PlayerBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let t = if app_state(cx).read(cx).route == Route::Nowplaying { std::sync::Arc::new(t.over_cover()) } else { t };
        let pb = playback(cx).read(cx);
        let st = &pb.state;
        let cur = st.current.clone();
        let playing = st.playing;
        let (shuffle, repeat, volume, muted, buffering) = (st.shuffle, st.repeat, st.volume, st.muted, st.buffering);
        let (sleep, stop_after) = (st.sleep.clone(), st.stop_after_current);
        let autoplay = st.queue.context.source.as_ref().is_some_and(|s| s.kind == SourceKind::Autoplay);
        let pos = pb.position_ms;
        let dur = pb.duration();
        let art = pb.art_hash();
        let app = app_state(cx).read(cx);
        let route_np = app.route == Route::Nowplaying;
        let drawer = app.drawer;
        let track = app.current.clone().filter(|tr| Some(tr.id) == cur.as_ref().and_then(|c| c.track_id));
        let remaining = app.setting_bool("ui.player.remaining", false);
        let narrow = f32::from(window.viewport_size().width) < 860.;
        let has = cur.is_some();
        let shown = self.seek_drag.map(|v| v as u64).unwrap_or(pos);

        // ---- left: now playing ----
        let now = div().flex().items_center().gap(px(12.)).min_w_0().map(|d| match &cur {
            None => d.child(div().text_color(t.fg_3).text_size(px(13.)).child("Pick something to play")),
            Some(c) => {
                let (album_id, hq) =
                    (track.as_ref().and_then(|t| t.album_id), track.as_ref().map(|t| t.hq_rip.clone()).unwrap_or_default());
                let artist = track.as_ref().map(|t| t.album_artist.clone()).filter(|a| !a.is_empty()).unwrap_or_else(|| c.artist.clone());
                d.child(
                    div()
                        .id("pb-art")
                        .group("pb-art")
                        .relative()
                        .size(px(56.))
                        .flex_none()
                        .cursor_pointer()
                        .child(
                            Artwork::new(art.as_deref(), 128, if c.album.is_empty() { c.title.clone() } else { c.album.clone() })
                                .size(56.)
                                .radius(2.),
                        )
                        .child(hover_layer(if route_np { Icon::ChevronDown } else { Icon::PlayCircle }, &t, "pb-art"))
                        .tooltip(tooltip(if route_np { "Close Now Playing" } else { "Now Playing" }))
                        .on_click(|_, _, cx| open_now_playing(cx)),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .min_w_0()
                        .child(
                            div().flex().min_w_0().child(
                                crate::ui::link("pb-title", c.title.clone(), t.fg, t.fg, move |_, cx| match album_id {
                                    Some(id) => state::navigate(cx, album_route(id, &hq)),
                                    None => open_now_playing(cx),
                                })
                                .text_size(t.fs(15.)),
                            ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .min_w_0()
                                .text_size(t.fs(13.))
                                .child(crate::ui::link("pb-artist", c.artist.clone(), t.fg_2, t.fg, move |_, cx| {
                                    state::navigate(cx, Route::Artist { artist: artist.clone() })
                                }))
                                .when(autoplay, |d| {
                                    d.child(
                                        div()
                                            .id("pb-flag")
                                            .flex_none()
                                            .flex()
                                            .items_center()
                                            .gap(px(3.))
                                            .text_size(px(11.))
                                            .text_color(t.accent)
                                            .child(ic(Icon::Sparkle, 11., t.accent))
                                            .child("Autoplay")
                                            .tooltip(tooltip("Autoplay picked this from similar music in your library")),
                                    )
                                }),
                        ),
                )
                .when_some(track.clone(), |d, tr| {
                    d.child(div().ml(px(2.)).child(heart("pb-heart", LikeTarget::Tracks(vec![tr.id]), tr.liked, 18., cx)))
                })
            }
        });

        // ---- center: transport + seek ----
        let toggle_color = |on: bool| if on { t.fg } else { t.fg_3 };
        let transport = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                IconButton::new("pb-shuffle", Icon::Shuffle)
                    .size(22.)
                    .box_size(40.)
                    .color(toggle_color(shuffle))
                    .title(if shuffle { "Shuffle: on" } else { "Shuffle: off" })
                    .on_click(move |_, _, cx| cmd(cx, PlayerCommand::SetShuffle(!shuffle))),
            )
            .child(
                IconButton::new("pb-prev", Icon::Prev)
                    .size(30.)
                    .box_size(40.)
                    .color(t.fg)
                    .disabled(!has)
                    .title("Previous (Ctrl+←)")
                    .on_click(|_, _, cx| cmd(cx, PlayerCommand::Prev)),
            )
            .child(
                IconButton::new("pb-play", if playing { Icon::Pause } else { Icon::Play })
                    .size(40.)
                    .box_size(48.)
                    .color(t.fg)
                    .disabled(!has)
                    .title(if playing { "Pause (Space)" } else { "Play (Space)" })
                    .on_click(|_, _, cx| cmd(cx, PlayerCommand::Toggle)),
            )
            .child(
                IconButton::new("pb-next", Icon::Next)
                    .size(30.)
                    .box_size(40.)
                    .color(t.fg)
                    .disabled(!has)
                    .title("Next (Ctrl+→)")
                    .on_click(|_, _, cx| cmd(cx, PlayerCommand::Next)),
            )
            .child(
                IconButton::new("pb-repeat", if repeat == RepeatMode::One { Icon::RepeatOne } else { Icon::Repeat })
                    .size(22.)
                    .box_size(40.)
                    .color(toggle_color(repeat != RepeatMode::Off))
                    .title(match repeat {
                        RepeatMode::Off => "Repeat: off",
                        RepeatMode::All => "Repeat: queue",
                        RepeatMode::One => "Repeat: this song",
                    })
                    .on_click(|_, _, cx| cmd(cx, PlayerCommand::CycleRepeat)),
            );
        let me = cx.entity();
        let me2 = me.clone();
        let seek = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .w_full()
            .max_w(px(720.))
            .text_size(px(12.5))
            .text_color(t.fg_2)
            .child(div().min_w(px(40.)).flex_none().flex().justify_end().child(if has { format::duration(shown) } else { "-:--".into() }))
            .child(
                slider("pb-seek", if has { shown as f32 } else { 0. }, dur.max(1) as f32)
                    .colors(crate::theme::Theme::alpha(t.fg, 0.26), t.fg)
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
                        if has {
                            cmd(cx, PlayerCommand::Seek(v as u64))
                        }
                    }),
            )
            .child(
                div()
                    .id("pb-total")
                    .min_w(px(40.))
                    .flex_none()
                    .cursor_pointer()
                    .tooltip(tooltip(if remaining { "Show total time" } else { "Show time remaining" }))
                    .child(if !has {
                        "-:--".to_string()
                    } else if remaining {
                        format!("-{}", format::duration(dur.saturating_sub(shown)))
                    } else {
                        format::duration(dur)
                    })
                    .on_click(move |_, _, cx| {
                        app_state(cx).update(cx, |s, cx| s.set_setting("ui.player.remaining", (!remaining).into(), cx))
                    }),
            );
        let center = div().flex().flex_col().items_center().gap(px(2.)).min_w_0().child(transport).child(seek);

        // ---- right ----
        let sl = sleep_label(&sleep);
        let chip_on = sleep != SleepTimer::Off || stop_after;
        let panel_btn = |id: &'static str, panel: Panel, icon: Icon, title: &'static str| {
            IconButton::new(id, icon)
                .size(22.)
                .box_size(36.)
                .color(t.fg_2)
                .hover_color(t.fg)
                .active(drawer == Some(panel))
                .title(title)
                .on_click(move |_, _, cx| app_state(cx).update(cx, |s, cx| s.toggle_drawer(panel, cx)))
        };
        let (sleep2, sleep_title) = (
            sleep.clone(),
            sl.clone()
                .map(|l| format!("Sleep timer: {l}"))
                .unwrap_or_else(|| if stop_after { "Stopping after this song".into() } else { "Sleep timer".into() }),
        );
        let right = div()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(2.))
            .min_w_0()
            .when(buffering, |d| d.child(div().mr(px(4.)).child(spinner(14., &t))))
            .child(
                div()
                    .id("pb-sleep")
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .h(px(26.))
                    .px(px(9.))
                    .rounded_full()
                    .text_size(px(12.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(if chip_on { t.accent } else { t.fg_2 })
                    .when(chip_on, |d| d.border_1().border_color(t.accent))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.surface_2))
                    .child(ic(
                        if stop_after && sl.is_none() { Icon::StopCircle } else { Icon::Moon },
                        22.,
                        if chip_on { t.accent } else { t.fg_2 },
                    ))
                    .when_some(sl.clone(), |d, l| d.child(l))
                    .tooltip(tooltip(sleep_title))
                    .on_click(move |e, _, cx| {
                        let p = e.position();
                        state::show_menu(cx, gpui::point(p.x, p.y - px(380.)), sleep_menu(&sleep2, stop_after))
                    }),
            )
            .when(!narrow, |d| {
                d.child(
                    IconButton::new("pb-np", Icon::PlayCircle)
                        .size(22.)
                        .box_size(36.)
                        .color(t.fg_2)
                        .hover_color(t.fg)
                        .title("Now playing")
                        .active(route_np)
                        .on_click(|_, _, cx| open_now_playing(cx)),
                )
            })
            .child(panel_btn("pb-lyrics", Panel::Lyrics, Icon::Lyrics, "Lyrics (Ctrl+L)"))
            .child(panel_btn("pb-queue", Panel::Queue, Icon::Queue, "Queue (Ctrl+U)"))
            .child(panel_btn("pb-info", Panel::Info, Icon::Panel, "Now playing info (Ctrl+I)"))
            .when(!narrow, |d| {
                d.child(
                    IconButton::new("pb-mini", Icon::Mini)
                        .size(22.)
                        .box_size(36.)
                        .color(t.fg_2)
                        .hover_color(t.fg)
                        .title("Mini player")
                        .on_click(|_, _, cx| crate::mini::toggle(cx)),
                )
            })
            .child(
                IconButton::new("pb-mute", volume_icon(volume, muted))
                    .size(22.)
                    .box_size(36.)
                    .color(t.fg_2)
                    .hover_color(t.fg)
                    .title(if muted { "Unmute".to_string() } else { format!("Mute ({}%)", (volume * 100.).round()) })
                    .on_click(move |_, _, cx| cmd(cx, PlayerCommand::SetMuted(!muted))),
            )
            .when(!narrow, |d| {
                d.child(
                    div()
                        .id("pb-volume")
                        .w(px(96.))
                        .min_w(px(48.))
                        .flex()
                        .items_center()
                        .tooltip(tooltip(SharedString::from(format!("Volume {}%", ((if muted { 0. } else { volume }) * 100.).round()))))
                        .on_scroll_wheel(move |e, window, cx| {
                            let dy = f32::from(e.delta.pixel_delta(window.line_height()).y);
                            let v = (volume + dy.signum() * 0.05).clamp(0., 1.);
                            cmd(cx, PlayerCommand::SetVolume(v))
                        })
                        .child(
                            slider("pb-vol", if muted { 0. } else { volume }, 1.)
                                .colors(crate::theme::Theme::alpha(t.fg, 0.26), t.fg)
                                .on_change(|v, _, cx| cmd(cx, PlayerCommand::SetVolume(v)))
                                .on_commit(|v, _, cx| cmd(cx, PlayerCommand::SetVolume(v))),
                        ),
                )
            });

        let np_style = route_np;
        div()
            .id("playerbar")
            .w_full()
            .h(px(t.playerbar_h))
            .flex_none()
            .flex()
            .items_center()
            .px(px(12.))
            .border_t_1()
            .border_color(t.line)
            .when(np_style, |d| d.border_color(t.sep))
            .child(div().w(gpui::relative(0.3)).min_w(px(180.)).flex_none().child(now))
            .child(div().w(gpui::relative(0.4)).flex_none().min_w_0().child(center))
            .child(div().w(gpui::relative(0.3)).min_w(px(180.)).flex_none().child(right))
    }
}
