//! Keyboard shortcuts overlay (press ?; port of `shell/Shortcuts.tsx`).

use gpui::{AnyElement, App, IntoElement, ParentElement, Styled, div, px};

use crate::{shell::modal, state::app_state, theme::theme};

/// (label, keys) rows under a group heading.
type Group = (&'static str, &'static [(&'static str, &'static [&'static str])]);

pub const SHORTCUTS: &[Group] = &[
    (
        "Playback",
        &[
            ("Play / pause", &["Space"]),
            ("Next song", &["Ctrl", "→"]),
            ("Previous song", &["Ctrl", "←"]),
            ("Seek forward 10 s", &["Shift", "→"]),
            ("Seek back 10 s", &["Shift", "←"]),
            ("Volume up", &["Ctrl", "↑"]),
            ("Volume down", &["Ctrl", "↓"]),
            ("Mute", &["M"]),
            ("Shuffle", &["Ctrl", "S"]),
            ("Repeat", &["Ctrl", "R"]),
            ("Like current song", &["Alt", "Shift", "B"]),
        ],
    ),
    (
        "Navigation",
        &[
            ("Command palette", &["Ctrl", "K"]),
            ("Search", &["Ctrl", "F"]),
            ("Back", &["Alt", "←"]),
            ("Forward", &["Alt", "→"]),
            ("Settings", &["Ctrl", ","]),
            ("New playlist", &["Ctrl", "N"]),
            ("Keyboard shortcuts", &["?"]),
        ],
    ),
    (
        "Layout",
        &[
            ("Queue", &["Ctrl", "U"]),
            ("Lyrics", &["Ctrl", "L"]),
            ("Now playing info", &["Ctrl", "I"]),
            ("Collapse the sidebar", &["Alt", "Shift", "L"]),
            ("Toggle right panel", &["Alt", "Shift", "R"]),
            ("Mini player", &["Ctrl", "Shift", "M"]),
            ("Mini player (anywhere)", &["Ctrl", "Alt", "M"]),
            ("Zoom in / out", &["Ctrl", "+ / −"]),
            ("Reset zoom", &["Ctrl", "0"]),
        ],
    ),
    ("Lists", &[("Select all", &["Ctrl", "A"]), ("Play selection", &["Enter"]), ("Get Info", &["Ctrl", "I"]), ("Close / clear", &["Esc"])]),
];

pub fn render(cx: &mut App) -> AnyElement {
    let t = theme(cx);
    let mut body = div().px(px(24.)).pt(px(8.)).pb(px(18.)).flex().flex_col();
    for (group, rows) in SHORTCUTS {
        body = body.child(div().mt(px(14.)).mb(px(4.)).text_size(px(13.)).text_color(t.fg_2).child(group.to_uppercase()));
        let mut grid = div().flex().flex_wrap().gap_x(px(28.));
        for (label, keys) in rows.iter() {
            grid = grid.child(
                div()
                    .w(px(330.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .py(px(6.))
                    .text_size(px(13.5))
                    .border_b_1()
                    .border_color(t.sep)
                    .child(label.to_string())
                    .child(div().flex().gap(px(4.)).children(keys.iter().map(|k| {
                        div()
                            .min_w(px(22.))
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(px(t.r_xs))
                            .bg(t.surface_2)
                            .border_b_1()
                            .border_color(t.sep)
                            .text_size(px(12.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_center()
                            .child(k.to_string())
                    }))),
            );
        }
        body = body.child(grid);
    }
    crate::shell::scrim(modal("shortcuts", "Keyboard shortcuts", 760., &t).child(body), |_, cx| {
        app_state(cx).update(cx, |s, cx| {
            s.shortcuts = false;
            cx.notify();
        })
    })
    .into_any_element()
}
