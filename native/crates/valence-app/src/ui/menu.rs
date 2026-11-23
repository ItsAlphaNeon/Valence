//! Context menus (`MenuHost` / `.menu` in the web build): flat `--elev` card, 40px rows, an icon
//! slot, separators, check marks and one level of submenus. Opened through
//! [`AppState::show_menu`](crate::state::AppState::show_menu); rendered on top of the window by
//! the shell.

use gpui::{
    AnyElement, App, Bounds, Corner, InteractiveElement, IntoElement, MouseButton, ParentElement, Pixels, Point,
    StatefulInteractiveElement, Styled, Window, anchored, deferred, div, point, prelude::FluentBuilder, px,
};

use crate::ui::truncated;
use crate::{
    state::{MenuItem, OpenMenu, app_state},
    theme::{Theme, theme},
    ui::{Icon, ic},
};

fn item_height(it: &MenuItem) -> f32 {
    if it.separator { 13. } else { 40. }
}

fn list(items: &[MenuItem], level: usize, t: &Theme, sub_open: Option<usize>, origin: Point<Pixels>) -> gpui::Stateful<gpui::Div> {
    let mut y = 6.;
    div()
        .id(("menu", level))
        .occlude()
        .min_w(px(220.))
        .max_w(px(340.))
        .py(px(6.))
        .rounded(px(t.r_lg))
        .bg(t.elev)
        .shadow(vec![gpui::BoxShadow {
            color: t.shadow_pop.3,
            offset: point(px(t.shadow_pop.0), px(t.shadow_pop.1)),
            blur_radius: px(t.shadow_pop.2),
            spread_radius: px(0.),
        }])
        .flex()
        .flex_col()
        .font_family("Roboto")
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .children(items.iter().enumerate().map(|(i, it)| {
            let top = y;
            y += item_height(it);
            if it.separator {
                return div().h(px(13.)).py(px(6.)).px(px(16.)).child(div().h(px(1.)).bg(t.menu_sep)).into_any_element();
            }
            let has_sub = !it.submenu.is_empty();
            let color = if it.danger { t.danger } else { t.fg };
            let f = it.on_click.clone();
            let disabled = it.disabled;
            let group: gpui::SharedString = "menu-item".into();
            div()
                .id(("menu-item", level * 1000 + i))
                .group(group.clone())
                .flex()
                .items_center()
                .gap(px(16.))
                .h(px(40.))
                .px(px(16.))
                .text_size(px(14.5))
                .text_color(color)
                .when(disabled, |d| d.opacity(0.4))
                .when(!disabled, |d| d.cursor_pointer().hover(|s| s.bg(t.surface_hover)))
                .when(sub_open == Some(i), |d| d.bg(t.surface_hover))
                .child(div().w(px(20.)).flex_none().flex().justify_center().children(if it.checked {
                    Some(ic(Icon::Check, 14., t.fg_2).group_hover(group.clone(), |s| s.text_color(t.fg)))
                } else {
                    it.icon.map(|i| ic(i, 15., t.fg_2).group_hover(group.clone(), |s| s.text_color(t.fg)))
                }))
                .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().child(truncated(it.label.clone())))
                .when(has_sub, |d| d.child(ic(Icon::ChevronRight, 12., t.fg_2)))
                .on_hover(move |h, _, cx| {
                    if !*h {
                        return;
                    }
                    let app = app_state(cx);
                    app.update(cx, |s, cx| {
                        if let Some(m) = s.menu.as_mut()
                            && level == 0
                        {
                            let want = has_sub.then(|| (i, point(origin.x + px(216.), origin.y + px(top - 6.))));
                            if m.sub.map(|x| x.0) != want.map(|x| x.0) {
                                m.sub = want;
                                cx.notify();
                            }
                        }
                    });
                })
                .when(!disabled && !has_sub, |d| {
                    d.on_click(move |_, w, cx| {
                        cx.stop_propagation();
                        app_state(cx).update(cx, |s, cx| s.close_menu(cx));
                        if let Some(f) = &f {
                            f(w, cx);
                        }
                    })
                })
                .into_any_element()
        }))
}

/// Remembers where the menu actually landed (after `anchored` keeps it on screen).
struct Landed(Bounds<Pixels>);

pub fn render_menu(menu: &OpenMenu, window: &mut Window, cx: &mut App) -> AnyElement {
    let t = theme(cx);
    let landed = window.use_keyed_state("menu-landed", cx, |_, _| Landed(Bounds::default()));
    let origin = landed.read(cx).0.origin;
    let l2 = landed.clone();
    let root = list(&menu.items, 0, &t, menu.sub.map(|s| s.0), origin)
        .child(gpui::canvas(move |b, _, cx| l2.update(cx, |l, _| l.0 = b), |_, _, _, _| {}).absolute().top_0().left_0().size_full());
    let sub = menu.sub.and_then(|(i, p)| menu.items.get(i).map(|it| (it.submenu.clone(), p)));
    deferred(
        div()
            .id("menu-scrim")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .on_mouse_down(MouseButton::Left, |_, _, cx| app_state(cx).update(cx, |s, cx| s.close_menu(cx)))
            .on_mouse_down(MouseButton::Right, |_, _, cx| app_state(cx).update(cx, |s, cx| s.close_menu(cx)))
            .child(anchored().position(menu.pos).anchor(Corner::TopLeft).snap_to_window_with_margin(px(8.)).child(root))
            .when_some(sub, |d, (items, p)| {
                d.child(
                    anchored().position(p).anchor(Corner::TopLeft).snap_to_window_with_margin(px(8.)).child(list(&items, 1, &t, None, p)),
                )
            }),
    )
    .with_priority(10)
    .into_any_element()
}
