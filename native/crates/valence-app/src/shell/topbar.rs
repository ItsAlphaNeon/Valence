//! Top bar (port of `shell/TopBar.tsx`): brand, back/forward, the search box in the middle,
//! activity and settings on the right, then the window's caption buttons. Empty space drags the
//! window (`WindowControlArea::Drag`); everything clickable occludes it.

use std::time::Duration;

use gpui::{
    Context, Entity, InteractiveElement, IntoElement, ParentElement, Render, StatefulInteractiveElement, Styled, Subscription, Task,
    Window, WindowControlArea, div, prelude::FluentBuilder, px,
};
use gpui_component::input::{InputEvent, InputState};

use crate::{
    state::{Route, app_state},
    theme::theme,
    ui::{Icon, IconButton, ic, spinner, text_input, tooltip},
};

pub struct TopBar {
    input: Entity<InputState>,
    debounce: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

impl TopBar {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = text_input::new_state(window, cx, "Search songs, albums, artists and rips", "");
        let app = app_state(cx);
        let subs = vec![
            cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => this.search(false, window, cx),
                InputEvent::PressEnter { .. } => this.search(true, window, cx),
                _ => cx.notify(),
            }),
            // Leaving search clears the box.
            cx.observe_in(&app, window, |this, app, window, cx| {
                if !matches!(app.read(cx).route, Route::Search { .. })
                    && !text_input::value(&this.input, cx).is_empty()
                    && !text_input::is_focused(&this.input, window, cx)
                {
                    text_input::set_value(&this.input, "", window, cx);
                }
                cx.notify();
            }),
        ];
        TopBar { input, debounce: None, _subs: subs }
    }

    fn search(&mut self, now: bool, _window: &mut Window, cx: &mut Context<Self>) {
        let text = text_input::value(&self.input, cx);
        let go = move |cx: &mut gpui::App| {
            let app = app_state(cx);
            app.update(cx, |s, cx| {
                let on_search = matches!(s.route, Route::Search { .. });
                if text.trim().is_empty() {
                    if on_search {
                        s.go_back(cx);
                    }
                    return;
                }
                s.go(Route::Search { q: text.trim().to_string() }, on_search, cx);
            });
        };
        if now {
            self.debounce = None;
            go(cx);
        } else {
            self.debounce = Some(cx.spawn(async move |_, cx| {
                cx.background_executor().timer(Duration::from_millis(200)).await;
                let _ = cx.update(go);
            }));
        }
        cx.notify();
    }

    pub fn focus_search(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |i, cx| {
            i.focus(window, cx);
        });
    }
}

impl Render for TopBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let app = app_state(cx);
        let s = app.read(cx);
        let (back, fwd) = (!s.back.is_empty(), !s.fwd.is_empty());
        let on_settings = matches!(s.route, Route::Settings { .. });
        let scan = s.scan;
        let focused = text_input::is_focused(&self.input, window, cx);
        let has_text = !text_input::value(&self.input, cx).is_empty();
        let maximized = window.is_maximized();
        let fg = t.fg;
        let caption =
            |id: &'static str, glyph: &'static str, area: WindowControlArea, close: bool| {
                div()
                    .id(id)
                    .occlude()
                    .w(px(48.))
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .font_family("Segoe Fluent Icons")
                    .text_size(px(10.))
                    .text_color(fg)
                    .hover(move |s| {
                        if close { s.bg(gpui::rgb(0xc42b1c)).text_color(gpui::white()) } else { s.bg(crate::theme::Theme::alpha(fg, 0.1)) }
                    })
                    .window_control_area(area)
                    .child(glyph)
            };
        let input = self.input.clone();
        div()
            .id("topbar")
            .relative()
            .w_full()
            .h(px(t.topbar_h))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .pl(px(8.))
            .window_control_area(WindowControlArea::Drag)
            .child(
                div()
                    .id("tb-brand")
                    .occlude()
                    .flex()
                    .items_center()
                    .pl(px(6.))
                    .pr(px(8.))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_size(px(16.))
                    .text_color(t.fg)
                    .cursor_pointer()
                    .tooltip(tooltip("Albums"))
                    .child("Valence")
                    .on_click(|_, _, cx| crate::state::navigate(cx, Route::Albums)),
            )
            .child(
                div()
                    .occlude()
                    .flex()
                    .gap(px(2.))
                    .child(
                        IconButton::new("tb-back", Icon::ChevronLeft)
                            .size(18.)
                            .box_size(36.)
                            .color(t.fg)
                            .disabled(!back)
                            .title("Back (Alt+←)")
                            .on_click(|_, _, cx| app_state(cx).update(cx, |s, cx| s.go_back(cx))),
                    )
                    .child(
                        IconButton::new("tb-fwd", Icon::ChevronRight)
                            .size(18.)
                            .box_size(36.)
                            .color(t.fg)
                            .disabled(!fwd)
                            .title("Forward (Alt+→)")
                            .on_click(|_, _, cx| app_state(cx).update(cx, |s, cx| s.go_forward(cx))),
                    ),
            )
            .child(div().flex_1())
            .child(
                div()
                    .occlude()
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .when_some(scan.filter(|s| s.1 > 0), |d, (done, total)| {
                        d.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .h(px(32.))
                                .px(px(12.))
                                .rounded(px(t.r_sm))
                                .bg(t.panel)
                                .text_color(t.fg_2)
                                .text_size(px(12.5))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .child(spinner(13., &t))
                                .child(format!("Scanning {}%", (done as f32 / total as f32 * 100.).round())),
                        )
                    })
                    .child(IconButton::new("tb-keys", Icon::Keyboard).size(18.).box_size(36.).title("Keyboard shortcuts (?)").on_click(
                        |_, _, cx| {
                            app_state(cx).update(cx, |s, cx| {
                                s.shortcuts = true;
                                cx.notify();
                            })
                        },
                    ))
                    .child(
                        IconButton::new("tb-settings", Icon::Settings)
                            .size(18.)
                            .box_size(36.)
                            .active(on_settings)
                            .title("Settings (Ctrl+,)")
                            .on_click(|_, _, cx| crate::state::navigate(cx, Route::Settings { section: None })),
                    ),
            )
            .child(
                div()
                    .h_full()
                    .flex()
                    .child(caption("cap-min", "\u{e921}", WindowControlArea::Min, false))
                    .child(caption("cap-max", if maximized { "\u{e923}" } else { "\u{e922}" }, WindowControlArea::Max, false))
                    .child(caption("cap-close", "\u{e8bb}", WindowControlArea::Close, true)),
            )
            // The search box, centered on the window (absolute, like `.tb-center`).
            .child(
                div().absolute().top_0().bottom_0().left_0().right_0().flex().items_center().justify_center().child(
                    div()
                        .id("tb-search")
                        .occlude()
                        .w(px(560.))
                        .max_w(gpui::relative(0.45))
                        .min_w(px(320.))
                        .h(px(40.))
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .pl(px(12.))
                        .pr(px(8.))
                        .rounded(px(t.r_sm))
                        .bg(t.panel)
                        .cursor_text()
                        .when(!focused, |d| d.hover(|s| s.border_1().border_color(t.border)))
                        .when(focused, |d| d.border_b_2().border_color(t.accent))
                        .child(ic(Icon::Search, 20., if focused { t.accent } else { t.fg_2 }))
                        .child(div().flex_1().min_w_0().text_color(t.fg).child(text_input::bare(&self.input, 15.)))
                        .child(if has_text {
                            IconButton::new("tb-clear", Icon::Close)
                                .size(14.)
                                .title("Clear")
                                .on_click(move |_, window, cx| {
                                    text_input::set_value(&input, "", window, cx);
                                    let app = app_state(cx);
                                    app.update(cx, |s, cx| {
                                        if matches!(s.route, Route::Search { .. }) {
                                            s.go_back(cx)
                                        }
                                    });
                                })
                                .into_any_element()
                        } else {
                            div()
                                .id("tb-kbd")
                                .text_size(px(11.))
                                .text_color(t.fg_3)
                                .border_1()
                                .border_color(t.sep)
                                .rounded(px(t.r_xs))
                                .px(px(5.))
                                .py(px(1.))
                                .whitespace_nowrap()
                                .cursor_pointer()
                                .tooltip(tooltip("Command palette"))
                                .child("Ctrl K")
                                .on_click(|_, _, cx| {
                                    app_state(cx).update(cx, |s, cx| {
                                        s.palette = true;
                                        cx.notify();
                                    })
                                })
                                .into_any_element()
                        })
                        .on_action(cx.listener(|this, _: &gpui_component::input::Escape, window, cx| {
                            text_input::set_value(&this.input, "", window, cx);
                            this.search(true, window, cx);
                            window.blur();
                        })),
                ),
            )
    }
}
