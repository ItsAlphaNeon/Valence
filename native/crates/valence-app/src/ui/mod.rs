//! Shared UI primitives (port of `components/ui.tsx`, `Icon.tsx`, `Heart.tsx` and the matching
//! rules in `app.css`): icon buttons, buttons, pills, the accent play button, artwork with its
//! placeholder, stars, toggles, segmented pills, the slider, spinner, progress, empty states.
//! Every colour and size comes from the [`Theme`](crate::theme::Theme).

pub mod art;
pub mod icons;
pub mod menu;
pub mod scroll;
pub mod text_input;
pub mod truncated;

use std::{rc::Rc, time::Duration};

use gpui::{
    Animation, AnimationExt, AnyElement, AnyView, App, AppContext, ClickEvent, Context, ElementId, Hsla, InteractiveElement, IntoElement,
    MouseButton, MouseDownEvent, ParentElement, Pixels, Render, RenderOnce, SharedString, StatefulInteractiveElement, Styled, Svg,
    Transformation, Window, div, percentage, prelude::FluentBuilder, px, svg,
};

pub use art::Artwork;
pub use icons::Icon;
pub use truncated::truncated;

use crate::theme::{Theme, theme};

pub type ClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
/// A callback that receives a value (slider position, star rating, …).
pub type ValueHandler<T> = Rc<dyn Fn(T, &mut Window, &mut App)>;

/// A Material icon tinted `color`.
pub fn ic(icon: Icon, size: f32, color: Hsla) -> Svg {
    svg().path(icon.path()).size(px(size)).flex_none().text_color(color)
}

/// The system's monospace font (template fields, paths).
pub const MONO: &str = if cfg!(windows) {
    "Consolas"
} else if cfg!(target_os = "macos") {
    "Menlo"
} else {
    "DejaVu Sans Mono"
};

/// Plain text tooltip (the web build's `title=""`).
pub struct Tooltip(SharedString);

impl Render for Tooltip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        div()
            .font_family("Roboto")
            .px_2()
            .py_1()
            .rounded(px(t.r_sm))
            .bg(t.elev_2)
            .text_color(t.fg)
            .text_size(px(12.))
            .shadow(vec![gpui::BoxShadow {
                color: t.shadow_pop.3,
                offset: gpui::point(px(0.), px(4.)),
                blur_radius: px(12.),
                spread_radius: px(0.),
            }])
            .child(self.0.clone())
    }
}

pub fn tooltip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text = text.into();
    move |_, cx| cx.new(|_| Tooltip(text.clone())).into()
}

// ---- icon button ----

#[derive(IntoElement)]
pub struct IconButton {
    id: ElementId,
    icon: Icon,
    size: f32,
    box_size: f32,
    color: Option<Hsla>,
    hover_color: Option<Hsla>,
    active: bool,
    active_color: Option<Hsla>,
    disabled: bool,
    bg: Option<Hsla>,
    hover_bg: Option<Option<Hsla>>,
    title: Option<SharedString>,
    on_click: Option<ClickHandler>,
}

impl IconButton {
    pub fn new(id: impl Into<ElementId>, icon: Icon) -> Self {
        Self {
            id: id.into(),
            icon,
            size: 18.,
            box_size: 32.,
            color: None,
            hover_color: None,
            active: false,
            active_color: None,
            disabled: false,
            bg: None,
            hover_bg: None,
            title: None,
            on_click: None,
        }
    }
    /// Glyph size (px).
    pub fn size(mut self, s: f32) -> Self {
        self.size = s;
        self
    }
    /// Button (hit area) size (px).
    pub fn box_size(mut self, s: f32) -> Self {
        self.box_size = s;
        self
    }
    pub fn color(mut self, c: Hsla) -> Self {
        self.color = Some(c);
        self
    }
    pub fn hover_color(mut self, c: Hsla) -> Self {
        self.hover_color = Some(c);
        self
    }
    pub fn active(mut self, a: bool) -> Self {
        self.active = a;
        self
    }
    pub fn active_color(mut self, c: Hsla) -> Self {
        self.active_color = Some(c);
        self
    }
    pub fn disabled(mut self, d: bool) -> Self {
        self.disabled = d;
        self
    }
    pub fn bg(mut self, c: Hsla) -> Self {
        self.bg = Some(c);
        self
    }
    pub fn hover_bg(mut self, c: Option<Hsla>) -> Self {
        self.hover_bg = Some(c);
        self
    }
    pub fn title(mut self, t: impl Into<SharedString>) -> Self {
        self.title = Some(t.into());
        self
    }
    pub fn on_click(mut self, f: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(f));
        self
    }
}

impl RenderOnce for IconButton {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = theme(cx);
        let base = self.color.unwrap_or(t.fg_2);
        let color = if self.active { self.active_color.unwrap_or(t.accent) } else { base };
        let hover = if self.active { color } else { self.hover_color.unwrap_or(t.fg) };
        let hover_bg = self.hover_bg.unwrap_or(Some(t.surface_2));
        let group: SharedString = "icon-btn".into();
        div()
            .id(self.id)
            .group(group.clone())
            .relative()
            .size(px(self.box_size))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .when_some(self.bg, |d, bg| d.bg(bg))
            .when(self.disabled, |d| d.opacity(0.35))
            .when(!self.disabled, |d| d.cursor_pointer().when_some(hover_bg, |d, hb| d.hover(move |s| s.bg(hb))))
            .child(ic(self.icon, self.size, color).when(!self.disabled, |s| s.group_hover(group.clone(), move |s| s.text_color(hover))))
            .when_some(self.title, |d, title| d.tooltip(tooltip(title)))
            .when_some(self.on_click.filter(|_| !self.disabled), |d, f| {
                d.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()).on_click(move |e, w, cx| {
                    cx.stop_propagation();
                    f(e, w, cx)
                })
            })
    }
}

// ---- buttons ----

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BtnKind {
    Default,
    Primary,
    Ghost,
    Danger,
}

#[derive(IntoElement)]
pub struct Button {
    id: ElementId,
    label: Option<SharedString>,
    icon: Option<Icon>,
    kind: BtnKind,
    small: bool,
    disabled: bool,
    title: Option<SharedString>,
    on_click: Option<ClickHandler>,
}

pub fn button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    Button {
        id: id.into(),
        label: Some(label.into()),
        icon: None,
        kind: BtnKind::Default,
        small: false,
        disabled: false,
        title: None,
        on_click: None,
    }
}

impl Button {
    pub fn icon(mut self, i: Icon) -> Self {
        self.icon = Some(i);
        self
    }
    pub fn kind(mut self, k: BtnKind) -> Self {
        self.kind = k;
        self
    }
    pub fn primary(self) -> Self {
        self.kind(BtnKind::Primary)
    }
    pub fn ghost(self) -> Self {
        self.kind(BtnKind::Ghost)
    }
    #[allow(dead_code)] // `.btn-danger`, kept with the other kinds
    pub fn danger(self) -> Self {
        self.kind(BtnKind::Danger)
    }
    pub fn small(mut self) -> Self {
        self.small = true;
        self
    }
    pub fn disabled(mut self, d: bool) -> Self {
        self.disabled = d;
        self
    }
    #[allow(dead_code)]
    pub fn title(mut self, t: impl Into<SharedString>) -> Self {
        self.title = Some(t.into());
        self
    }
    pub fn on_click(mut self, f: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(f));
        self
    }
}

impl RenderOnce for Button {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = theme(cx);
        let (bg, border, fg, hover_bg, hover_border, hover_fg) = match self.kind {
            BtnKind::Default => (None, Some(t.border), t.fg, Some(t.surface_2), Some(t.fg_2), t.fg),
            BtnKind::Primary => (Some(t.accent), None, t.accent_fg, Some(t.accent_hover), None, t.accent_fg),
            BtnKind::Ghost => (None, None, t.fg_2, Some(t.surface_2), None, t.fg),
            BtnKind::Danger => (None, Some(Theme::alpha(t.danger, 0.5)), t.danger, Some(t.surface_2), Some(t.danger), t.danger),
        };
        let group: SharedString = "btn".into();
        div()
            .id(self.id)
            .group(group.clone())
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .h(px(if self.small { 28. } else { 34. }))
            .px(px(if self.small { 10. } else { 14. }))
            .rounded(px(t.r_sm))
            .border_1()
            .border_color(border.unwrap_or(gpui::transparent_black()))
            .when_some(bg, |d, bg| d.bg(bg))
            .text_color(fg)
            .text_size(t.fs(if self.small { 12.5 } else { 13.5 }))
            .font_weight(gpui::FontWeight::MEDIUM)
            .whitespace_nowrap()
            .when(self.disabled, |d| d.opacity(0.45))
            .when(!self.disabled, |d| {
                d.cursor_pointer().hover(move |s| {
                    let s = s.text_color(hover_fg);
                    let s = if let Some(b) = hover_bg { s.bg(b) } else { s };
                    if let Some(b) = hover_border { s.border_color(b) } else { s }
                })
            })
            .when_some(self.icon, |d, i| {
                d.child(ic(i, if self.small { 14. } else { 16. }, fg).group_hover(group.clone(), move |s| s.text_color(hover_fg)))
            })
            .when_some(self.label, |d, l| d.child(l))
            .when_some(self.title, |d, title| d.tooltip(tooltip(title)))
            .when_some(self.on_click.filter(|_| !self.disabled), |d, f| d.on_click(move |e, w, cx| f(e, w, cx)))
    }
}

/// Musicolet's outlined pill; the chosen one in the accent.
pub fn pill(id: impl Into<ElementId>, label: impl IntoElement, on: bool, t: &Theme) -> gpui::Stateful<gpui::Div> {
    pill_sized(id, label, on, false, t)
}

pub fn pill_sized(id: impl Into<ElementId>, label: impl IntoElement, on: bool, small: bool, t: &Theme) -> gpui::Stateful<gpui::Div> {
    let (fg, border) = if on { (t.accent, t.accent) } else { (t.fg_2, t.border) };
    let hover_fg = if on { t.accent } else { t.fg };
    let hover_bg = if on { gpui::transparent_black() } else { t.surface_2 };
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .h(px(if small { 28. } else { 34. }))
        .px(px(if small { 12. } else { 14. }))
        .rounded_full()
        .border_1()
        .border_color(border)
        .text_color(fg)
        .text_size(t.fs(if small { 13. } else { 14. }))
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
        .child(label)
}

/// The accent play button: round (sizes 48 / 40 / 32) or labelled ("Play" / "Pause" / "Resume").
#[derive(IntoElement)]
pub struct PlayButton {
    id: ElementId,
    size: Option<f32>,
    playing: bool,
    current: bool,
    title: Option<SharedString>,
    on_click: Option<ClickHandler>,
}

pub fn play_button(id: impl Into<ElementId>) -> PlayButton {
    PlayButton { id: id.into(), size: None, playing: false, current: false, title: None, on_click: None }
}

impl PlayButton {
    pub fn round(mut self, size: f32) -> Self {
        self.size = Some(size);
        self
    }
    pub fn state(mut self, current: bool, playing: bool) -> Self {
        self.current = current;
        self.playing = playing;
        self
    }
    pub fn title(mut self, t: impl Into<SharedString>) -> Self {
        self.title = Some(t.into());
        self
    }
    pub fn on_click(mut self, f: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(f));
        self
    }
}

impl RenderOnce for PlayButton {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = theme(cx);
        let icon = if self.playing { Icon::Pause } else { Icon::Play };
        let current = self.current;
        let mut d = div()
            .id(self.id)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .bg(t.accent)
            .text_color(t.accent_fg)
            .cursor_pointer()
            .hover(|s| s.bg(t.accent_hover));
        d = match self.size {
            Some(s) => d.size(px(s)).rounded_full().child(ic(
                icon,
                if s <= 32. {
                    14.
                } else if s <= 40. {
                    20.
                } else {
                    22.
                },
                t.accent_fg,
            )),
            None => d
                .gap(px(6.))
                .h(px(40.))
                .pl(px(14.))
                .pr(px(20.))
                .rounded(px(t.r_sm))
                .text_size(t.fs(14.5))
                .font_weight(gpui::FontWeight::MEDIUM)
                .child(ic(icon, 22., t.accent_fg))
                .child(if self.playing {
                    "Pause"
                } else if current {
                    "Resume"
                } else {
                    "Play"
                }),
        };
        let title = if self.playing { Some("Pause".into()) } else { self.title };
        d.when_some(title, |d, title: SharedString| d.tooltip(tooltip(title))).when_some(self.on_click, |d, f| {
            d.on_click(move |e, w, cx| {
                cx.stop_propagation();
                if current {
                    crate::state::cmd(cx, crate::backend::PlayerCommand::Toggle);
                } else {
                    f(e, w, cx)
                }
            })
        })
    }
}

// ---- stars ----

/// Five stars; `on_rate` makes them clickable (clicking the current rating clears it).
pub fn stars(
    id: impl Into<ElementId>,
    rating: u8,
    size: f32,
    show_empty: bool,
    on_rate: Option<ValueHandler<u8>>,
    t: &Theme,
) -> impl IntoElement {
    let n = crate::format::stars(rating);
    let id: ElementId = id.into();
    div().id(id.clone()).flex().flex_none().items_center().children((1..=5u8).map(move |k| {
        let on = k <= n;
        let color = if on { t.accent } else { t.fg_3 };
        let rate = on_rate.clone();
        div()
            .id(ElementId::Name(format!("{id:?}-{k}").into()))
            .px(px(1.))
            .when(!on, |d| d.opacity(if show_empty { 0.6 } else { 0. }))
            .child(ic(if on { Icon::Star } else { Icon::StarOutline }, size, color))
            .when_some(rate, |d, f| {
                d.cursor_pointer().on_click(move |_, w, cx| {
                    cx.stop_propagation();
                    f(if k == n { 0 } else { k }, w, cx)
                })
            })
    }))
}

// ---- toggle / segmented ----

pub fn toggle(id: impl Into<ElementId>, on: bool, t: &Theme, f: impl Fn(bool, &mut Window, &mut App) + 'static) -> impl IntoElement {
    div()
        .id(id)
        .relative()
        .flex_none()
        .w(px(40.))
        .h(px(22.))
        .rounded(px(11.))
        .bg(if on { t.accent } else { t.fg_3 })
        .cursor_pointer()
        .child(div().absolute().top(px(3.)).left(px(if on { 21. } else { 3. })).size(px(16.)).rounded_full().bg(if on {
            t.accent_fg
        } else {
            t.panel
        }))
        .on_click(move |_, w, cx| f(!on, w, cx))
}

// ---- slider ----

#[derive(Default)]
pub struct SliderState {
    pub drag: Option<f32>,
    pub bounds: gpui::Bounds<Pixels>,
    pub hover: bool,
}

/// Horizontal slider (seek / volume). `on_change` while dragging, `on_commit` on release.
#[derive(IntoElement)]
pub struct Slider {
    id: ElementId,
    value: f32,
    max: f32,
    on_change: Option<ValueHandler<f32>>,
    on_commit: Option<ValueHandler<f32>>,
    track_color: Option<Hsla>,
    fill_color: Option<Hsla>,
}

pub fn slider(id: impl Into<ElementId>, value: f32, max: f32) -> Slider {
    Slider { id: id.into(), value, max, on_change: None, on_commit: None, track_color: None, fill_color: None }
}

impl Slider {
    pub fn on_change(mut self, f: impl Fn(f32, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(f));
        self
    }
    pub fn on_commit(mut self, f: impl Fn(f32, &mut Window, &mut App) + 'static) -> Self {
        self.on_commit = Some(Rc::new(f));
        self
    }
    pub fn colors(mut self, track: Hsla, fill: Hsla) -> Self {
        self.track_color = Some(track);
        self.fill_color = Some(fill);
        self
    }
}

impl RenderOnce for Slider {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = theme(cx);
        let state = window.use_keyed_state(self.id.clone(), cx, |_, _| SliderState::default());
        let st = state.read(cx);
        let max = self.max.max(f32::EPSILON);
        let v = st.drag.unwrap_or(self.value);
        let pct = (v / max).clamp(0., 1.);
        let dragging = st.drag.is_some();
        let hot = dragging || st.hover;
        let fill = if hot { t.accent } else { self.fill_color.unwrap_or(t.fg) };
        let track = self.track_color.unwrap_or(Theme::alpha(t.fg, 0.26));
        let at = move |x: Pixels, b: gpui::Bounds<Pixels>| -> f32 {
            let w = f32::from(b.size.width).max(1.);
            ((f32::from(x - b.origin.x)) / w).clamp(0., 1.) * max
        };
        let (s1, s2, s3, s4) = (state.clone(), state.clone(), state.clone(), state.clone());
        let (ch1, ch2) = (self.on_change.clone(), self.on_change.clone());
        let (cm1, cm2) = (self.on_commit.clone(), self.on_commit.clone());
        let s7 = state.clone();
        // Ends the drag once (the slider's own release and the window-wide tracker can both fire).
        let release = move |s: &gpui::Entity<SliderState>, on_commit: &Option<ValueHandler<f32>>, w: &mut Window, cx: &mut App| {
            let Some(v) = s.read(cx).drag else { return };
            s.update(cx, |s, cx| {
                s.drag = None;
                cx.notify();
            });
            if let Some(f) = on_commit {
                f(v, w, cx)
            }
        };
        div()
            .id(self.id)
            .relative()
            .flex_1()
            .h(px(16.))
            .flex()
            .items_center()
            .cursor_pointer()
            .on_hover(move |h, _, cx| {
                s4.update(cx, |s, cx| {
                    s.hover = *h;
                    cx.notify();
                })
            })
            .child(
                gpui::canvas(
                    move |b, _, cx| {
                        s1.update(cx, |s, _| s.bounds = b);
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(
                div()
                    .relative()
                    .h(px(3.))
                    .w_full()
                    .rounded(px(2.))
                    .bg(track)
                    .overflow_hidden()
                    .child(div().absolute().left_0().top_0().bottom_0().w(gpui::relative(pct)).bg(fill)),
            )
            .child(
                div()
                    .absolute()
                    .top(px(2.))
                    .left(gpui::relative(pct))
                    .ml(px(if hot { -7.2 } else { -6. }))
                    .mt(px(if hot { -1.2 } else { 0. }))
                    .size(px(if hot { 14.4 } else { 12. }))
                    .rounded_full()
                    .bg(t.fg),
            )
            .on_mouse_down(MouseButton::Left, move |e: &MouseDownEvent, w, cx| {
                cx.stop_propagation();
                let b = s2.read(cx).bounds;
                let nv = at(e.position.x, b);
                s2.update(cx, |s, cx| {
                    s.drag = Some(nv);
                    cx.notify();
                });
                if let Some(f) = &ch1 {
                    f(nv, w, cx)
                }
            })
            // A quick click can be released before the tracker below is mounted (next frame).
            .on_mouse_up(MouseButton::Left, move |_, w, cx| release(&s7, &cm1, w, cx))
            .when(dragging, move |d| {
                let (s5, s6) = (s3.clone(), s3.clone());
                d.child(mouse_tracker(
                    move |e, w, cx| {
                        let b = s5.read(cx).bounds;
                        let nv = at(e.position.x, b);
                        s5.update(cx, |s, cx| {
                            s.drag = Some(nv);
                            cx.notify();
                        });
                        if let Some(f) = &ch2 {
                            f(nv, w, cx)
                        }
                    },
                    move |_, w, cx| release(&s6, &cm2, w, cx),
                ))
            })
    }
}

/// While mounted, reports every mouse move and the button release anywhere in the window (drags
/// that leave the element: sliders, scrollbars, resize handles, reordering). The release is caught
/// in the capture phase, so no element under the mouse can swallow it; and a move with the button
/// already up (a release that was missed) ends the drag too, so it can never stick to the mouse.
pub fn mouse_tracker(
    on_move: impl Fn(&gpui::MouseMoveEvent, &mut Window, &mut App) + 'static,
    on_up: impl Fn(&gpui::MouseUpEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    gpui::canvas(
        |_, _, _| {},
        move |_, _, window, _| {
            let on_up = Rc::new(on_up);
            let done = Rc::new(std::cell::Cell::new(false));
            let (up2, done2) = (on_up.clone(), done.clone());
            window.on_mouse_event(move |e: &gpui::MouseMoveEvent, phase, w, cx| {
                if phase != gpui::DispatchPhase::Bubble || done.get() {
                    return;
                }
                if e.pressed_button == Some(MouseButton::Left) {
                    on_move(e, w, cx)
                } else {
                    done.set(true);
                    let up = gpui::MouseUpEvent { button: MouseButton::Left, position: e.position, modifiers: e.modifiers, click_count: 1 };
                    on_up(&up, w, cx)
                }
            });
            window.on_mouse_event(move |e: &gpui::MouseUpEvent, phase, w, cx| {
                if phase == gpui::DispatchPhase::Capture && !done2.get() {
                    done2.set(true);
                    up2(e, w, cx)
                }
            });
        },
    )
    .absolute()
    .size_0()
}

// ---- spinner / progress / empty ----

pub fn spinner(size: f32, t: &Theme) -> impl IntoElement {
    div().relative().size(px(size)).flex_none().child(ic(Icon::SpinnerRing, size, t.surface_active).absolute()).child(
        ic(Icon::SpinnerArc, size, t.accent).absolute().with_animation(
            "spin",
            Animation::new(Duration::from_millis(800)).repeat(),
            |s, delta| s.with_transformation(Transformation::rotate(percentage(delta))),
        ),
    )
}

pub fn progress_bar(value: f32, t: &Theme) -> impl IntoElement {
    div()
        .h(px(4.))
        .min_w(px(60.))
        .w_full()
        .rounded(px(2.))
        .bg(t.surface_active)
        .overflow_hidden()
        .child(div().h_full().w(gpui::relative(value.clamp(0., 1.))).bg(t.accent).rounded(px(2.)))
}

pub fn empty(icon: Option<Icon>, title: impl Into<SharedString>, body: Option<AnyElement>, t: &Theme) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(8.))
        .py(px(80.))
        .px(px(24.))
        .text_color(t.fg_3)
        .when_some(icon, |d, i| d.child(ic(i, 44., t.fg_3)))
        .child(div().mt(px(8.)).text_color(t.fg).text_size(px(22.)).font_weight(gpui::FontWeight::BOLD).child(title.into()))
        .when_some(body, |d, b| {
            d.child(
                div()
                    .max_w(px(460.))
                    .text_color(t.fg_2)
                    .text_size(t.fs(14.))
                    .text_center()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(14.))
                    .child(b),
            )
        })
}

/// The heart (like) button for tracks, albums and artists.
pub fn heart(id: impl Into<ElementId>, target: crate::backend::LikeTarget, liked: bool, size: f32, cx: &App) -> IconButton {
    let key = like_key(&target);
    let liked = crate::state::app_state(cx).read(cx).liked_override(&key).unwrap_or(liked);
    IconButton::new(id, Icon::Heart)
        .size(size)
        .active(liked)
        .title(if liked { "Remove from Favorites" } else { "Add to Favorites" })
        .on_click(move |_, _, cx| {
            let key = key.clone();
            crate::state::app_state(cx).update(cx, |s, cx| s.set_liked_override(key, !liked, cx));
            crate::state::set_liked(cx, target.clone(), !liked);
        })
        .icon_variant(if liked { Icon::Heart } else { Icon::HeartOutline })
}

pub fn like_key(t: &crate::backend::LikeTarget) -> String {
    use crate::backend::LikeTarget::*;
    match t {
        Tracks(v) => format!("t:{}", v.first().copied().unwrap_or_default()),
        Albums(v) => format!("a:{}", v.first().copied().unwrap_or_default()),
        Artists(v) => format!("r:{}", v.first().map(|s| s.to_lowercase()).unwrap_or_default()),
    }
}

impl IconButton {
    pub fn icon_variant(mut self, i: Icon) -> Self {
        self.icon = i;
        self
    }
}

/// A link-ish text span: underline + full colour on hover.
pub fn link(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    color: Hsla,
    hover: Hsla,
    f: impl Fn(&mut Window, &mut App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    // The wrapper takes whatever width the parent gives it (a column stretches its children);
    // only the text itself is clickable, so a link under a title doesn't claim the row beside it.
    div().id(id).flex().min_w_0().overflow_hidden().text_color(color).child(
        div()
            .id("link")
            .min_w_0()
            .overflow_hidden()
            .cursor_pointer()
            .hover(move |s| s.underline().text_color(hover))
            .child(truncated(text))
            .on_click(move |_, w, cx| {
                cx.stop_propagation();
                f(w, cx)
            }),
    )
}

/// A view-head: title, count line, actions on the right (Musicolet's page header).
pub fn view_head(title: impl Into<SharedString>, sub: Option<SharedString>, actions: Vec<AnyElement>, t: &Theme) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap(px(16.))
        .mt(px(4.))
        .mb(px(16.))
        .child(
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .child(
                    div()
                        .text_size(px(28.))
                        .font_weight(gpui::FontWeight::BOLD)
                        .line_height(gpui::relative(1.15))
                        .text_color(t.fg)
                        .child(title.into()),
                )
                .when_some(sub, |d, s| d.child(div().mt(px(4.)).text_size(t.fs(13.5)).text_color(t.fg_2).child(s))),
        )
        .child(div().ml_auto().flex().items_center().gap(px(8.)).children(actions))
}

/// The Music | SiivaGunner (| Everything) mode switch: a filled track with the accent thumb and
/// equal-width options (`.segmented.scope-switch`).
pub fn scope_switch<T: Copy + PartialEq + 'static>(
    id: &str,
    value: T,
    options: Vec<(T, Icon, &'static str, Option<String>)>,
    t: &Theme,
    on_change: impl Fn(T, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let f = Rc::new(on_change);
    let longest = options.iter().map(|o| o.2.chars().count() + o.3.as_ref().map(|c| c.len() + 1).unwrap_or(0)).max().unwrap_or(8) as f32;
    let w = (longest * 8.2 + 16. + 8. + 36.).round();
    div().flex().flex_none().p(px(3.)).rounded_full().bg(t.surface_2).border_1().border_color(t.border).children(
        options.into_iter().enumerate().map(|(i, (v, icon, label, count))| {
            let on = v == value;
            let f = f.clone();
            let fg = if on { t.accent_fg } else { t.fg_2 };
            let hover = if on { t.accent_fg } else { t.fg };
            div()
                .id((SharedString::from(id.to_string()), i))
                .w(px(w))
                .h(px(36.))
                .flex()
                .items_center()
                .justify_center()
                .gap(px(8.))
                .px(px(18.))
                .rounded_full()
                .when(on, |d| d.bg(t.accent))
                .text_color(fg)
                .text_size(px(14.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .whitespace_nowrap()
                .cursor_pointer()
                .hover(move |s| s.text_color(hover))
                .child(ic(icon, 16., fg))
                .child(label)
                .when_some(count, |d, c| d.child(div().text_size(px(12.)).opacity(0.75).child(c)))
                .on_click(move |_, w, cx| f(v, w, cx))
        }),
    )
}
