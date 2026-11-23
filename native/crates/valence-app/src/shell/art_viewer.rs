//! Full-window album art viewer (port of `shell/ArtViewer.tsx`): the archived original (or the full
//! embedded art), wheel to zoom around the cursor, drag to pan, double-click for 100%, a bar with
//! the title and zoom controls.

use gpui::{
    AnyElement, App, AppContext, Bounds, InteractiveElement, IntoElement, MouseButton, ObjectFit, ParentElement, Pixels, Styled,
    StyledImage, Window, deferred, div, img, prelude::FluentBuilder, px,
};

use crate::ui::truncated;
use crate::{
    state::{ArtView, app_state, backend},
    theme::theme,
    ui::{Icon, IconButton, mouse_tracker},
};

const MAX_ZOOM: f32 = 16.;

#[derive(Default)]
struct ViewState {
    key: String,
    original: Option<Option<std::path::PathBuf>>,
    /// Zoom relative to "fit" (1 = fit), pan in px from centre.
    zoom: f32,
    pan: (f32, f32),
    drag: Option<(f32, f32, f32, f32)>,
    stage: Bounds<Pixels>,
}

fn close(cx: &mut App) {
    app_state(cx).update(cx, |s, cx| {
        s.art_view = None;
        cx.notify();
    });
}

pub fn render(a: ArtView, window: &mut Window, cx: &mut App) -> AnyElement {
    let t = theme(cx);
    let key = format!("{:?}:{:?}", a.hash, a.album_id);
    let st = window.use_keyed_state("art-viewer", cx, |_, _| ViewState { zoom: 1., ..Default::default() });
    if st.read(cx).key != key {
        st.update(cx, |s, _| {
            *s = ViewState { key: key.clone(), zoom: 1., ..Default::default() };
        });
        // Best source: the album's archived original, else the full-size embedded art.
        let lib = backend(cx).lib.clone();
        let (album, hash) = (a.album_id, a.hash.clone());
        let st2 = st.clone();
        cx.spawn(async move |cx| {
            let p = cx
                .background_spawn(
                    async move { album.and_then(|id| lib.art_original(id)).or_else(|| hash.and_then(|h| lib.art_path(&h, 0))) },
                )
                .await;
            let _ = st2.update(cx, |s, cx| {
                s.original = Some(p);
                cx.notify();
            });
        })
        .detach();
    }
    let s = st.read(cx);
    let original = s.original.clone().flatten();
    let (zoom, pan, dragging, stage) = (s.zoom, s.pan, s.drag.is_some(), s.stage);
    let path = original.or_else(|| a.hash.as_deref().and_then(|h| crate::ui::art::art_path(h, 640, cx)));
    let side = (f32::from(stage.size.width).min(f32::from(stage.size.height)) * 0.92).max(100.);
    let size = side * zoom;
    let bg = crate::shell::main_area::mix(t.art_rgb.hsla(), gpui::hsla(0., 0., 0., 1.), 0.22);
    let (s1, s2, s3, s4) = (st.clone(), st.clone(), st.clone(), st.clone());
    let set_zoom = move |z: f32, cx: &mut App| {
        s4.update(cx, |s, cx| {
            s.zoom = z.clamp(0.5, MAX_ZOOM);
            if s.zoom <= 1. {
                s.pan = (0., 0.);
            }
            cx.notify();
        })
    };
    let (z1, z2, z3) = (set_zoom.clone(), set_zoom.clone(), set_zoom.clone());
    let image: AnyElement = match path {
        Some(p) => img(p).size(px(size)).object_fit(ObjectFit::Contain).into_any_element(),
        None => crate::ui::art::placeholder(&a.title, Some(size), 2.).size(px(size)).into_any_element(),
    };
    deferred(
        div()
            .id("art-viewer")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .flex()
            .flex_col()
            .bg(bg)
            .text_color(gpui::white())
            .child(
                div()
                    .id("av-stage")
                    .relative()
                    .flex_1()
                    .overflow_hidden()
                    .when(!dragging, |d| d.cursor_grab())
                    .when(dragging, |d| d.cursor_grabbing())
                    .child(gpui::canvas(move |b, _, cx| s1.update(cx, |s, _| s.stage = b), |_, _, _, _| {}).absolute().size_full())
                    .child(
                        div()
                            .absolute()
                            .left(gpui::relative(0.5))
                            .top(gpui::relative(0.5))
                            .ml(px(-size / 2. + pan.0))
                            .mt(px(-size / 2. + pan.1))
                            .shadow(vec![gpui::BoxShadow {
                                color: gpui::hsla(0., 0., 0., 0.6),
                                offset: gpui::point(px(0.), px(30.)),
                                blur_radius: px(90.),
                                spread_radius: px(0.),
                            }])
                            .child(image),
                    )
                    .child(
                        div().absolute().top_0().right_0().p(px(12.)).flex().gap(px(6.)).child(
                            IconButton::new("av-close", Icon::Close)
                                .size(20.)
                                .box_size(36.)
                                .color(gpui::white())
                                .hover_color(gpui::white())
                                .bg(gpui::hsla(0., 0., 0., 0.4))
                                .title("Close (Esc)")
                                .on_click(|_, _, cx| close(cx)),
                        ),
                    )
                    .on_scroll_wheel(move |e, window, cx| {
                        let dy = f32::from(e.delta.pixel_delta(window.line_height()).y);
                        let z = s2.read(cx).zoom * if dy > 0. { 1.15 } else { 1. / 1.15 };
                        z1(z, cx)
                    })
                    .on_mouse_down(MouseButton::Left, move |e, _, cx| {
                        if e.click_count >= 2 {
                            let cur = s3.read(cx).zoom;
                            z2(if cur > 1.01 { 1. } else { 2. }, cx);
                            return;
                        }
                        s3.update(cx, |s, cx| {
                            s.drag = Some((f32::from(e.position.x), f32::from(e.position.y), s.pan.0, s.pan.1));
                            cx.notify();
                        })
                    })
                    .when(dragging, |d| {
                        let (a1, a2) = (st.clone(), st.clone());
                        d.child(mouse_tracker(
                            move |e, _, cx| {
                                a1.update(cx, |s, cx| {
                                    if let Some((x0, y0, px0, py0)) = s.drag {
                                        s.pan = (px0 + f32::from(e.position.x) - x0, py0 + f32::from(e.position.y) - y0);
                                        cx.notify();
                                    }
                                })
                            },
                            move |_, _, cx| {
                                a2.update(cx, |s, cx| {
                                    s.drag = None;
                                    cx.notify();
                                })
                            },
                        ))
                    }),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .pt(px(12.))
                    .px(px(18.))
                    .pb(px(16.))
                    .bg(gpui::linear_gradient(
                        180.,
                        gpui::linear_color_stop(gpui::hsla(0., 0., 0., 0.), 0.),
                        gpui::linear_color_stop(gpui::hsla(0., 0., 0., 0.5), 1.),
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_size(px(15.))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .child(truncated(a.title.clone())),
                            )
                            .child(div().text_size(px(12.5)).text_color(gpui::hsla(0., 0., 1., 0.7)).child(a.sub.clone())),
                    )
                    .child(
                        IconButton::new("av-out", Icon::ZoomOut)
                            .size(20.)
                            .color(gpui::white())
                            .hover_color(gpui::white())
                            .title("Zoom out")
                            .on_click({
                                let z = z3.clone();
                                move |_, _, cx| z(zoom / 1.25, cx)
                            }),
                    )
                    .child(
                        div()
                            .min_w(px(56.))
                            .text_center()
                            .text_size(px(13.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(format!("{}%", (zoom * 100.).round())),
                    )
                    .child(
                        IconButton::new("av-in", Icon::ZoomIn)
                            .size(20.)
                            .color(gpui::white())
                            .hover_color(gpui::white())
                            .title("Zoom in")
                            .on_click({
                                let z = z3.clone();
                                move |_, _, cx| z(zoom * 1.25, cx)
                            }),
                    )
                    .child(
                        IconButton::new("av-fit", Icon::Fit)
                            .size(20.)
                            .color(gpui::white())
                            .hover_color(gpui::white())
                            .title("Fit")
                            .on_click(move |_, _, cx| z3(1., cx)),
                    ),
            ),
    )
    .with_priority(8)
    .into_any_element()
}
