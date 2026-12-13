//! Mini player (port of `src/renderer/mini` + `src/main/windows/mini.ts`): a small frameless,
//! always-on-top window (400×124) with the art, title, transport, volume and seek. It shares the
//! main window's player state directly (same process); its position is remembered per machine.

use gpui::{
    AnyWindowHandle, App, AppContext, Bounds, Context, InteractiveElement, IntoElement, KeyBinding, ParentElement, Render,
    StatefulInteractiveElement, Styled, Window, WindowBackgroundAppearance, WindowBounds, WindowControlArea, WindowHandle, WindowKind,
    WindowOptions, actions, div, linear_color_stop, linear_gradient, point, prelude::FluentBuilder, px, size,
};

use crate::ui::truncated;
use crate::{
    backend::PlayerCommand,
    format,
    shell::playerbar::volume_icon,
    state::{app_state, cmd, playback},
    theme::{ArtTheme, theme},
    ui::{Artwork, Icon, IconButton, slider, tooltip},
};

pub const MINI_W: f32 = 400.;
pub const MINI_H: f32 = 124.;

actions!(mini, [MiniToggle, MiniNext, MiniPrev, MiniClose]);

#[derive(Default)]
struct MiniState {
    window: Option<AnyWindowHandle>,
}
impl gpui::Global for MiniState {}

pub fn window(cx: &App) -> Option<AnyWindowHandle> {
    cx.try_global::<MiniState>().and_then(|m| m.window)
}

pub fn is_open(cx: &App) -> bool {
    window(cx).is_some()
}

pub fn toggle(cx: &mut App) {
    if let Some(w) = window(cx) {
        let _ = w.update(cx, |_, window, _| window.remove_window());
        cx.set_global(MiniState { window: None });
        crate::tray::refresh(cx);
    } else {
        open(cx);
    }
}

pub fn set_on_top(on: bool, cx: &mut App) {
    if let Some(w) = window(cx) {
        let _ = w.update(cx, |_, window, _| crate::platform::set_always_on_top(window, on));
    }
}

pub fn open(cx: &mut App) {
    if let Some(w) = window(cx) {
        let _ = w.update(cx, |_, window, _| window.activate_window());
        return;
    }
    cx.bind_keys([
        KeyBinding::new("space", MiniToggle, Some("Mini")),
        KeyBinding::new("ctrl-right", MiniNext, Some("Mini")),
        KeyBinding::new("ctrl-left", MiniPrev, Some("Mini")),
        KeyBinding::new("escape", MiniClose, Some("Mini")),
    ]);
    let app = app_state(cx);
    let (saved, on_top) = {
        let s = app.read(cx);
        (
            s.settings.get("ui.mini.position").and_then(|v| Some((v.get("x")?.as_f64()? as f32, v.get("y")?.as_f64()? as f32))),
            s.setting_bool("ui.mini.onTop", true),
        )
    };
    let display = cx.primary_display();
    let origin = match (saved, display.as_ref()) {
        (Some((x, y)), Some(d)) if d.bounds().contains(&point(px(x + 20.), px(y + 20.))) => point(px(x), px(y)),
        (_, Some(d)) => {
            let b = d.bounds();
            point(b.origin.x + b.size.width - px(MINI_W + 24.), b.origin.y + b.size.height - px(MINI_H + 72.))
        }
        _ => point(px(100.), px(100.)),
    };
    let handle: Option<WindowHandle<Mini>> = cx
        .open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds { origin, size: size(px(MINI_W), px(MINI_H)) })),
                titlebar: Some(gpui::TitlebarOptions {
                    title: Some("Valence Mini Player".into()),
                    appears_transparent: true,
                    traffic_light_position: None,
                }),
                kind: WindowKind::PopUp,
                is_resizable: false,
                is_minimizable: false,
                focus: true,
                show: true,
                window_background: WindowBackgroundAppearance::Opaque,
                ..Default::default()
            },
            |window, cx| {
                crate::platform::set_always_on_top(window, on_top);
                crate::platform::set_dark_frame(window, theme(cx).dark);
                cx.new(|cx| Mini::new(window, cx))
            },
        )
        .ok();
    cx.set_global(MiniState { window: handle.map(Into::into) });
    crate::tray::refresh(cx);
}

pub struct Mini {
    focus: gpui::FocusHandle,
    seek_drag: Option<f32>,
    last_origin: Option<gpui::Point<gpui::Pixels>>,
}

impl Mini {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&playback(cx), |_, _, cx| cx.notify()).detach();
        cx.observe(&crate::state::position_tick(cx), |_, _, cx| cx.notify()).detach();
        cx.observe(&app_state(cx), |_, _, cx| cx.notify()).detach();
        let focus = cx.focus_handle();
        window.focus(&focus);
        // Remember where it was moved (debounced through the settings store).
        cx.observe_window_bounds(window, |this: &mut Mini, window: &mut Window, cx: &mut Context<Mini>| {
            let o = window.bounds().origin;
            if this.last_origin != Some(o) {
                this.last_origin = Some(o);
                let v = serde_json::json!({ "x": f32::from(o.x), "y": f32::from(o.y) });
                app_state(cx).update(cx, |s, cx| s.set_setting("ui.mini.position", v, cx));
            }
        })
        .detach();
        window.on_window_should_close(cx, |_, cx| {
            cx.set_global(MiniState { window: None });
            crate::tray::refresh(cx);
            true
        });
        Mini { focus, seek_drag: None, last_origin: None }
    }
}

fn show_main(cx: &mut App) {
    crate::tray::show_main(cx);
}

fn close(window: &mut Window, cx: &mut App) {
    cx.set_global(MiniState { window: None });
    window.remove_window();
    crate::tray::refresh(cx);
}

impl Render for Mini {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let pb = playback(cx).read(cx);
        let cur = pb.state.current.clone();
        let (playing, volume, muted) = (pb.state.playing, pb.state.volume, pb.state.muted);
        let (pos, dur) = (pb.position_ms, pb.duration());
        let art = pb.art_hash();
        let has = cur.is_some();
        // The mini player always takes a wash of the album colour unless art theming is off.
        let wash = t.art_theme != ArtTheme::Off;
        let art_rgb = cx.global::<crate::theme::ThemeState>().0.art.map(crate::theme::header_color).unwrap_or(t.art_rgb);
        let shown = self.seek_drag.map(|v| v as u64).unwrap_or(pos);
        let me = cx.entity();
        let me2 = me.clone();
        div()
            .id("mini")
            .key_context("Mini")
            .track_focus(&self.focus)
            .group("mini")
            .size_full()
            .relative()
            .flex()
            .gap(px(14.))
            .pt(px(14.))
            .px(px(14.))
            .pb(px(12.))
            .font_family("Roboto")
            .text_size(px(14.))
            .text_color(t.fg)
            .bg(t.panel)
            .window_control_area(WindowControlArea::Drag)
            .on_action(|_: &MiniToggle, _, cx| cmd(cx, PlayerCommand::Toggle))
            .on_action(|_: &MiniNext, _, cx| cmd(cx, PlayerCommand::Next))
            .on_action(|_: &MiniPrev, _, cx| cmd(cx, PlayerCommand::Prev))
            .on_action(|_: &MiniClose, w, cx| close(w, cx))
            .when(wash && has, |d| {
                d.child(div().absolute().top_0().left_0().size_full().bg(linear_gradient(
                    100.,
                    linear_color_stop(art_rgb.alpha(0.55), 0.),
                    linear_color_stop(art_rgb.alpha(0.), 0.85),
                )))
            })
            .child(
                div()
                    .id("mini-art")
                    .occlude()
                    .size(px(96.))
                    .flex_none()
                    .rounded(px(2.))
                    .overflow_hidden()
                    .cursor_pointer()
                    .tooltip(tooltip("Show Valence"))
                    .child(
                        Artwork::new(art.as_deref(), 300, cur.as_ref().map(|c| c.album.clone()).unwrap_or_else(|| "Valence".into()))
                            .size(96.),
                    )
                    .on_click(|_, _, cx| show_main(cx)),
            )
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .gap(px(6.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_size(px(15.))
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(if has { t.fg } else { t.fg_3 })
                                            .child(truncated(
                                                cur.as_ref().map(|c| c.title.clone()).unwrap_or_else(|| "Not playing".into()),
                                            )),
                                    )
                                    .child(
                                        div()
                                            .mt(px(2.))
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_size(px(12.5))
                                            .text_color(if has { t.fg_2 } else { t.fg_3 })
                                            .child(truncated(match &cur {
                                                Some(c) => [c.artist.clone(), c.album.clone()]
                                                    .into_iter()
                                                    .filter(|s| !s.is_empty())
                                                    .collect::<Vec<_>>()
                                                    .join(" — "),
                                                None => "Pick something in Valence".into(),
                                            })),
                                    ),
                            )
                            .child(
                                div()
                                    .occlude()
                                    .flex()
                                    .gap(px(2.))
                                    .mt(px(-4.))
                                    .mr(px(-4.))
                                    .opacity(0.)
                                    .group_hover("mini", |s| s.opacity(1.))
                                    .child(
                                        IconButton::new("mini-expand", Icon::Expand)
                                            .size(16.)
                                            .box_size(24.)
                                            .title("Show Valence")
                                            .on_click(|_, _, cx| show_main(cx)),
                                    )
                                    .child(
                                        IconButton::new("mini-close", Icon::Close)
                                            .size(16.)
                                            .box_size(24.)
                                            .title("Close mini player")
                                            .on_click(|_, w, cx| close(w, cx)),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .occlude()
                            .mt_auto()
                            .flex()
                            .items_center()
                            .gap(px(2.))
                            .child(
                                IconButton::new("mini-prev", Icon::Prev)
                                    .size(24.)
                                    .box_size(32.)
                                    .color(t.fg)
                                    .disabled(!has)
                                    .title("Previous")
                                    .on_click(|_, _, cx| cmd(cx, PlayerCommand::Prev)),
                            )
                            .child(
                                IconButton::new("mini-play", if playing { Icon::Pause } else { Icon::Play })
                                    .size(32.)
                                    .box_size(40.)
                                    .color(t.fg)
                                    .disabled(!has)
                                    .title(if playing { "Pause" } else { "Play" })
                                    .on_click(|_, _, cx| cmd(cx, PlayerCommand::Toggle)),
                            )
                            .child(
                                IconButton::new("mini-next", Icon::Next)
                                    .size(24.)
                                    .box_size(32.)
                                    .color(t.fg)
                                    .disabled(!has)
                                    .title("Next")
                                    .on_click(|_, _, cx| cmd(cx, PlayerCommand::Next)),
                            )
                            .child(div().flex_1())
                            .child(
                                IconButton::new("mini-mute", volume_icon(volume, muted))
                                    .size(18.)
                                    .box_size(32.)
                                    .color(t.fg)
                                    .title(if muted { "Unmute" } else { "Mute" })
                                    .on_click(move |_, _, cx| cmd(cx, PlayerCommand::SetMuted(!muted))),
                            )
                            .child(
                                div().w(px(76.)).pr(px(2.)).flex().child(
                                    slider("mini-vol", if muted { 0. } else { volume }, 1.)
                                        .on_change(|v, _, cx| cmd(cx, PlayerCommand::SetVolume(v)))
                                        .on_commit(|v, _, cx| cmd(cx, PlayerCommand::SetVolume(v))),
                                ),
                            ),
                    )
                    .when(has, |d| {
                        d.child(
                            div()
                                .id("mini-seek")
                                .occlude()
                                .mt(px(6.))
                                .flex()
                                .tooltip(tooltip(format!("{} / {}", format::duration(shown), format::duration(dur))))
                                .child(
                                    slider("mini-seek-s", shown as f32, dur.max(1) as f32)
                                        .on_change(move |v, _, cx| {
                                            me.update(cx, |m, cx| {
                                                m.seek_drag = Some(v);
                                                cx.notify();
                                            })
                                        })
                                        .on_commit(move |v, _, cx| {
                                            me2.update(cx, |m, cx| {
                                                m.seek_drag = None;
                                                cx.notify();
                                            });
                                            cmd(cx, PlayerCommand::Seek(v as u64))
                                        }),
                                ),
                        )
                    }),
            )
            .on_click(|e, _, cx| {
                if e.click_count() == 2 {
                    show_main(cx)
                }
            })
    }
}
