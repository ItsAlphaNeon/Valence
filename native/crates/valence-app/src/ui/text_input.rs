//! Text fields. Editing (caret, selection, IME, clipboard) is gpui-component's `Input`, drawn
//! without its own chrome (`appearance(false)`) inside our boxes: the top bar's search pill, the
//! underlined form fields, outlined filter inputs. Its theme is kept in step with ours.

use gpui::{App, AppContext, Entity, Focusable, IntoElement, ParentElement, Pixels, Styled, Window, div, prelude::FluentBuilder, px};
use gpui_component::{
    Sizable, Size,
    input::{Input, InputState},
};

use crate::theme::{Theme, theme};

/// Copies our tokens into gpui-component's theme (caret, selection, placeholder, popovers).
pub fn sync_component_theme(cx: &mut App) {
    let t = theme(cx);
    let ct = gpui_component::Theme::global_mut(cx);
    ct.font_family = "Roboto".into();
    ct.font_size = px(14.);
    ct.radius = px(t.r_sm);
    ct.radius_lg = px(t.r_lg);
    ct.shadow = false;
    let c = &mut ct.colors;
    c.foreground = t.fg;
    c.muted_foreground = t.fg_2;
    c.caret = t.accent;
    c.selection = t.accent_soft;
    c.background = t.panel;
    c.input = t.border;
    c.ring = t.accent;
    c.primary = t.accent;
    c.primary_foreground = t.accent_fg;
    c.popover = t.elev;
    c.popover_foreground = t.fg;
    c.border = t.border;
    c.accent = t.surface_hover;
    c.accent_foreground = t.fg;
    c.muted = t.surface_2;
    c.scrollbar_thumb = t.scrollbar;
    c.scrollbar_thumb_hover = t.scrollbar_hover;
    c.list_active = t.surface_hover;
    c.list_hover = t.surface_2;
}

/// A bare input (no box): text `font_px`, fills its parent.
pub fn bare(state: &Entity<InputState>, font_px: f32) -> Input {
    Input::new(state).appearance(false).with_size(Size::Size(px(font_px / 0.875)))
}

pub fn new_state(window: &mut Window, cx: &mut App, placeholder: &str, initial: &str) -> Entity<InputState> {
    let p = placeholder.to_string();
    let v = initial.to_string();
    cx.new(|cx| InputState::new(window, cx).placeholder(p).default_value(v))
}

pub fn new_multiline(window: &mut Window, cx: &mut App, rows: usize, initial: &str) -> Entity<InputState> {
    let v = initial.to_string();
    cx.new(|cx| InputState::new(window, cx).multi_line(true).rows(rows).default_value(v))
}

/// `.field input`: Musicolet's underlined text box (dialogs and forms).
pub fn field(label: Option<&str>, state: &Entity<InputState>, focused: bool, t: &Theme) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .text_size(px(12.5))
        .text_color(t.fg_2)
        .when_some(label, |d, l| d.child(div().font_weight(gpui::FontWeight::MEDIUM).child(l.to_string())))
        .child(
            div()
                .h(px(36.))
                .flex()
                .items_center()
                .border_b_1()
                .border_color(if focused { t.accent } else { t.fg_3 })
                .when(focused, |d| {
                    d.shadow(vec![gpui::BoxShadow {
                        color: t.accent,
                        offset: gpui::point(px(0.), px(1.)),
                        blur_radius: px(0.),
                        spread_radius: px(0.),
                    }])
                })
                .text_color(t.fg)
                .child(bare(state, 13.5)),
        )
}

/// Outlined box (`input[type=text]`): 36px, radius r-sm, border; accent ring when focused.
pub fn boxed(state: &Entity<InputState>, focused: bool, width: Option<Pixels>, t: &Theme) -> impl IntoElement {
    div()
        .h(px(36.))
        .when_some(width, |d, w| d.w(w))
        .flex()
        .items_center()
        .rounded(px(t.r_sm))
        .border_1()
        .border_color(if focused { t.accent } else { t.border })
        .text_color(t.fg)
        .child(bare(state, 13.5))
}

/// `.filter-input`: a pill with a search glyph.
pub fn filter_box(state: &Entity<InputState>, focused: bool, t: &Theme) -> impl IntoElement {
    div()
        .h(px(34.))
        .min_w(px(200.))
        .flex()
        .items_center()
        .gap(px(8.))
        .pl(px(12.))
        .pr(px(10.))
        .rounded_full()
        .border_1()
        .border_color(if focused { t.accent } else { t.border })
        .text_color(if focused { t.accent } else { t.fg_2 })
        .child(crate::ui::ic(crate::ui::Icon::Search, 16., if focused { t.accent } else { t.fg_2 }))
        .child(div().flex_1().text_color(t.fg).child(bare(state, 13.5)))
}

pub fn is_focused(state: &Entity<InputState>, window: &Window, cx: &App) -> bool {
    state.read(cx).focus_handle(cx).is_focused(window)
}

pub fn value(state: &Entity<InputState>, cx: &App) -> String {
    state.read(cx).value().to_string()
}

pub fn set_value(state: &Entity<InputState>, v: &str, window: &mut Window, cx: &mut App) {
    let v = v.to_string();
    state.update(cx, |s, cx| s.set_value(v, window, cx));
}
