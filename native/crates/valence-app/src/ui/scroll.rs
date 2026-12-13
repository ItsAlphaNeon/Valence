//! Scrolling: virtualized bodies inside an ordinary scroll container, and the thin scrollbar.
//!
//! The web build scrolls a whole view (header, then a virtualized list) in one container. Here a
//! view renders `div().overflow_y_scroll().track_scroll(&handle)` whose first child is the header
//! block and whose second child is a body of `count × row_h` with only the visible rows in it,
//! absolutely positioned. [`visible_rows`] works out which rows those are from the handle (child
//! sizes don't change with scrolling, so last frame's header height is exact).

use std::ops::Range;

use gpui::{
    App, Bounds, ElementId, InteractiveElement, IntoElement, MouseButton, ParentElement, Pixels, Point, RenderOnce, ScrollHandle,
    StatefulInteractiveElement, Styled, Window, div, point, prelude::FluentBuilder, px,
};

use crate::theme::theme;

/// Scrolled distance (positive, px).
pub fn scroll_y(h: &ScrollHandle) -> f32 {
    -f32::from(h.offset().y)
}

pub fn viewport_h(h: &ScrollHandle) -> f32 {
    f32::from(h.bounds().size.height)
}

/// Height of the content before child `index` (sum of the earlier children's heights).
/// Measured from child 0 (so margins count); views keep child 0 at the very top (a spacer instead
/// of padding).
pub fn top_of_child(h: &ScrollHandle, index: usize) -> f32 {
    match (h.bounds_for_item(0), h.bounds_for_item(index)) {
        (Some(a), Some(b)) => f32::from(b.origin.y - a.origin.y),
        _ => (0..index).map(|i| h.bounds_for_item(i).map(|b| f32::from(b.size.height)).unwrap_or(0.)).sum(),
    }
}

/// Rows of a `row_h` body (the `body_index`-th child) that are on screen, plus `overscan`.
pub fn visible_rows(h: &ScrollHandle, body_index: usize, count: usize, row_h: f32, overscan: usize) -> Range<usize> {
    if count == 0 {
        return 0..0;
    }
    let top = top_of_child(h, body_index);
    let vh = viewport_h(h).max(800.);
    let y = scroll_y(h);
    let start = ((y - top).max(0.) / row_h).floor() as usize;
    let end = (((y + vh - top).max(0.)) / row_h).ceil() as usize;
    start.saturating_sub(overscan).min(count)..(end + overscan).min(count)
}

pub fn set_scroll_y(h: &ScrollHandle, y: f32) {
    let max = f32::from(h.max_offset().height);
    h.set_offset(point(px(0.), px(-y.clamp(0., max.max(y.max(0.))))));
}

#[derive(Default)]
struct DragState {
    start: Option<(f32, f32)>,
    hover: bool,
}

/// The thin overlay scrollbar (`::-webkit-scrollbar`: 10px, 2px inset thumb, radius 5).
#[derive(IntoElement)]
pub struct Scrollbar {
    id: ElementId,
    handle: ScrollHandle,
    top: f32,
}

pub fn scrollbar(id: impl Into<ElementId>, handle: &ScrollHandle) -> Scrollbar {
    Scrollbar { id: id.into(), handle: handle.clone(), top: 0. }
}

impl Scrollbar {
    /// Space at the top the bar shouldn't cover (the sticky header).
    pub fn inset_top(mut self, t: f32) -> Self {
        self.top = t;
        self
    }
}

impl RenderOnce for Scrollbar {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = theme(cx);
        let state = window.use_keyed_state(self.id.clone(), cx, |_, _| DragState::default());
        let h = self.handle.clone();
        let vh = viewport_h(&h);
        let max = f32::from(h.max_offset().height);
        if max <= 0.5 || vh <= 0. {
            return div().id(self.id);
        }
        let content = vh + max;
        let track = (vh - self.top).max(1.);
        let thumb = (track * vh / content).max(40.).min(track);
        let y = scroll_y(&h).clamp(0., max);
        let pos = self.top + (track - thumb) * (y / max);
        let st = state.read(cx);
        let hot = st.hover || st.start.is_some();
        let (s1, s2, s3, s4) = (state.clone(), state.clone(), state.clone(), state.clone());
        let (h1, h2) = (h.clone(), h.clone());
        let dragging = st.start.is_some();
        div()
            .id(self.id)
            .absolute()
            .top_0()
            .right_0()
            .bottom_0()
            .w(px(10.))
            .on_hover(move |hv, _, cx| {
                s4.update(cx, |s, cx| {
                    s.hover = *hv;
                    cx.notify();
                })
            })
            .on_mouse_down(MouseButton::Left, move |e, window, cx| {
                cx.stop_propagation();
                let my = f32::from(e.position.y) - f32::from(h1.bounds().origin.y);
                if my >= pos && my <= pos + thumb {
                    s1.update(cx, |s, _| s.start = Some((f32::from(e.position.y), scroll_y(&h1))));
                } else {
                    // Page towards the click.
                    let dir = if my < pos { -1. } else { 1. };
                    set_scroll_y(&h1, scroll_y(&h1) + dir * vh * 0.9);
                    window.refresh();
                }
            })
            .when(dragging, move |d| {
                d.child(crate::ui::mouse_tracker(
                    move |e, window, cx| {
                        let Some((y0, s0)) = s2.read(cx).start else { return };
                        let dy = f32::from(e.position.y) - y0;
                        let per_px = max / (track - thumb).max(1.);
                        set_scroll_y(&h2, s0 + dy * per_px);
                        window.refresh();
                    },
                    move |_, _, cx| {
                        s3.update(cx, |s, cx| {
                            s.start = None;
                            cx.notify();
                        })
                    },
                ))
            })
            .child(div().absolute().top(px(pos)).left(px(2.)).w(px(6.)).h(px(thumb)).rounded(px(3.)).bg(if hot {
                t.scrollbar_hover
            } else {
                t.scrollbar
            }))
    }
}

/// Bounds of a child as of the last frame, relative to the scroll container's viewport.
pub fn child_rect(h: &ScrollHandle, index: usize) -> Option<Bounds<Pixels>> {
    let b = h.bounds_for_item(index)?;
    let o = h.bounds().origin;
    Some(Bounds { origin: Point { x: b.origin.x - o.x, y: b.origin.y - o.y }, size: b.size })
}
