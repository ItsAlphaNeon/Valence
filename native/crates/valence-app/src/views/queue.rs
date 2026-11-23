//! The queue (port of `components/QueueList.tsx` and `views/library/QueueView.tsx`): what's
//! playing, your "next" songs, the rest of the source you're playing from (both drag to reorder
//! and can be removed), autoplay picks and recently played. The right panel's Queue tab uses the
//! compact rows; the Queue page the phone's bigger rows with a handle and the options button.

use std::rc::Rc;

use gpui::{
    AnyElement, App, AppContext, Context, InteractiveElement, IntoElement, MouseButton, ParentElement, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};

use crate::ui::truncated;
use crate::{
    backend::{PlayItem, PlayerCommand, QueueSource, SourceKind},
    format,
    state::{self, MenuItem, app_state, cmd, playback},
    theme::{Theme, theme},
    ui::{Artwork, Icon, IconButton, button, empty, ic, scroll},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    UpNext,
    Context,
}

/// Payload while dragging a queue row.
#[derive(Clone)]
pub struct QueueDrag {
    section: Section,
    index: usize,
    title: SharedString,
}

impl Render for QueueDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        div().px(px(12.)).py(px(6.)).rounded(px(t.r_sm)).bg(t.elev).text_color(t.fg).text_size(px(13.)).child(self.title.clone())
    }
}

/// Everything left to play, starting with the current song (for "Save as playlist").
pub fn queue_track_ids(cx: &App) -> Vec<i64> {
    let st = &playback(cx).read(cx).state;
    st.current.iter().chain(st.queue.up_next.iter()).chain(st.queue.context.upcoming.iter()).filter_map(|i| i.track_id).collect()
}

pub fn save_queue_as_playlist(cx: &mut App) {
    let ids = queue_track_ids(cx);
    if !ids.is_empty() {
        state::new_playlist(cx, ids);
    }
}

struct RowOpts {
    current: bool,
    page: bool,
    on_play: Option<crate::state::Callback>,
    on_remove: Option<crate::state::Callback>,
    drag: Option<(Section, usize)>,
}

fn row(id: SharedString, item: &PlayItem, o: RowOpts, t: &Theme) -> AnyElement {
    let track_id = item.track_id;
    let (on_play, on_remove) = (o.on_play.clone(), o.on_remove.clone());
    let menu = Rc::new(move || {
        let mut v = vec![];
        if let Some(p) = on_play.clone() {
            v.push(MenuItem::new("Play now", move |w, cx| p(w, cx)).icon(Icon::Play));
        }
        if let Some(r) = on_remove.clone() {
            v.push(MenuItem::new("Remove from queue", move |w, cx| r(w, cx)).icon(Icon::Close));
        }
        if let Some(id) = track_id {
            v.push(MenuItem::new("Get Info", move |_, cx| state::open_get_info(cx, vec![id])).icon(Icon::Info));
        }
        v
    });
    let accent = o.current;
    let title_c = if accent { t.accent } else { t.fg };
    let sub_c = if accent {
        t.accent
    } else if o.page {
        t.fg
    } else {
        t.fg_2
    };
    let group: SharedString = "q-item".into();
    let art = if o.page { 52. } else { 44. };
    let m2 = menu.clone();
    let mut d = div()
        .id(id)
        .group(group.clone())
        .relative()
        .flex()
        .items_center()
        .gap(px(if o.page { 14. } else { 12. }))
        .when(o.page, |d| d.min_h(px(72.)).py(px(6.)).pr(px(4.)))
        .when(!o.page, |d| d.min_h(px(56.)).py(px(6.)).px(px(8.)))
        .rounded(px(t.r_md))
        .hover(|s| s.bg(t.surface_2))
        .when(accent, |d| d.child(div().absolute().top_0().left_0().size_full().rounded(px(t.r_md)).border_1().border_color(t.accent)))
        .on_mouse_down(MouseButton::Right, move |e, _, cx| {
            cx.stop_propagation();
            state::show_menu(cx, e.position, menu())
        });
    if o.page {
        d = d.child(
            div()
                .w(px(36.))
                .flex_none()
                .flex()
                .justify_center()
                .when(o.drag.is_some(), |d| d.cursor_grab().child(ic(Icon::DragHandle, 22., t.fg_2))),
        );
    }
    let play2 = o.on_play.clone();
    d = d
        .child(
            div()
                .relative()
                .size(px(art))
                .flex_none()
                .child(
                    Artwork::new(
                        item.art_hash.as_deref(),
                        if o.page { 128 } else { 96 },
                        if item.album.is_empty() { item.title.clone() } else { item.album.clone() },
                    )
                    .size(art)
                    .radius(2.),
                )
                .when_some(o.on_play.clone(), |d, p| {
                    d.child(
                        div()
                            .id("q-play")
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(2.))
                            .bg(gpui::hsla(0., 0., 0., 0.5))
                            .opacity(0.)
                            .group_hover(group.clone(), |s| s.opacity(1.))
                            .cursor_pointer()
                            .child(ic(Icon::Play, 16., gpui::white()))
                            .on_click(move |_, w, cx| {
                                cx.stop_propagation();
                                p(w, cx)
                            }),
                    )
                }),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(px(if o.page { 17. } else { 14.5 }))
                        .text_color(title_c)
                        .child(truncated(item.title.clone())),
                )
                .child(
                    div()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(px(if o.page { 13.5 } else { 12.5 }))
                        .text_color(sub_c)
                        .child(truncated(item.artist.clone())),
                )
                .when(o.page && !item.album.is_empty(), |d| {
                    d.child(
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(13.5))
                            .text_color(sub_c)
                            .child(truncated(item.album.clone())),
                    )
                }),
        )
        .child(
            div()
                .flex_none()
                .text_color(if accent {
                    t.accent
                } else if o.page {
                    t.fg
                } else {
                    t.fg_2
                })
                .when(o.page, |d| d.mt(px(16.)))
                .child(format::duration(item.duration_ms)),
        );
    if o.page {
        d = d.child(
            IconButton::new("q-more", Icon::More)
                .size(22.)
                .color(if accent { t.accent } else { t.fg })
                .title("Options")
                .on_click(move |e, _, cx| state::show_menu(cx, e.position(), m2())),
        );
    } else if let Some(r) = o.on_remove.clone() {
        d = d.child(
            div()
                .opacity(0.)
                .group_hover(group.clone(), |s| s.opacity(1.))
                .child(IconButton::new("q-remove", Icon::Close).size(16.).title("Remove").on_click(move |_, w, cx| r(w, cx))),
        );
    }
    if let Some((section, index)) = o.drag {
        let accent = t.accent;
        let title: SharedString = item.title.clone().into();
        d = d
            .on_drag(QueueDrag { section, index, title }, |q, _, _, cx| cx.new(|_| q.clone()))
            .drag_over::<QueueDrag>(
                move |s, q, _, _| if q.section == section && q.index != index { s.border_t_2().border_color(accent) } else { s },
            )
            .on_drop(move |q: &QueueDrag, _, cx| {
                if q.section != section || q.index == index {
                    return;
                }
                // Dropped on a row = insert before it (the index after the dragged row is taken out).
                let to = if index > q.index { index - 1 } else { index };
                cmd(
                    cx,
                    match section {
                        Section::UpNext => PlayerCommand::MoveUpNext(q.index, to),
                        Section::Context => PlayerCommand::MoveUpcoming(q.index, to),
                    },
                )
            });
        if let Some(p) = play2 {
            d = d.on_click(move |e, w, cx| {
                if e.click_count() == 2 {
                    p(w, cx)
                }
            });
        }
    } else if let Some(p) = play2 {
        d = d.on_click(move |e, w, cx| {
            if e.click_count() == 2 {
                p(w, cx)
            }
        });
    }
    d.into_any_element()
}

fn section_head(left: impl IntoElement, right: Option<AnyElement>, page: bool, t: &Theme) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .mt(px(16.))
        .mb(px(6.))
        .mx(px(4.))
        .when(page, |d| d.ml(px(50.)))
        .text_size(px(13.))
        .font_weight(gpui::FontWeight::BOLD)
        .text_color(t.accent)
        .child(left)
        .children(right)
}

/// The queue's rows (for the right panel and the Queue page).
pub fn queue_list(page: bool, show_history: bool, toggle_history: crate::state::Callback, cx: &App) -> AnyElement {
    let t = theme(cx);
    let pb = playback(cx).read(cx);
    let st = &pb.state;
    let q = &st.queue;
    let mut out = div().flex().flex_col();
    let prefix = if page { "qp" } else { "qr" };
    if let Some(cur) = &st.current {
        out = out.child(section_head("Now playing", None, page, &t)).child(row(
            format!("{prefix}-cur").into(),
            cur,
            RowOpts { current: true, page, on_play: None, on_remove: None, drag: None },
            &t,
        ));
    }
    if !q.up_next.is_empty() {
        out = out.child(section_head(
            "Next in queue",
            Some(
                button(SharedString::from(format!("{prefix}-clear")), "Clear")
                    .ghost()
                    .small()
                    .on_click(|_, _, cx| cmd(cx, PlayerCommand::ClearUpNext))
                    .into_any_element(),
            ),
            page,
            &t,
        ));
        for (i, it) in q.up_next.iter().enumerate() {
            out = out.child(row(
                format!("{prefix}-u{i}").into(),
                it,
                RowOpts {
                    current: false,
                    page,
                    on_play: Some(Rc::new(move |_, cx| cmd(cx, PlayerCommand::PlayUpNextAt(i)))),
                    on_remove: Some(Rc::new(move |_, cx| cmd(cx, PlayerCommand::RemoveUpNext(i)))),
                    drag: Some((Section::UpNext, i)),
                },
                &t,
            ));
        }
    }
    if !q.context.upcoming.is_empty() {
        let src = q.context.source.as_ref();
        let label = match src {
            Some(s) if s.kind == SourceKind::Autoplay => "Autoplay".to_string(),
            Some(QueueSource { title: Some(title), .. }) => format!("Next from: {title}"),
            _ => "Next up".to_string(),
        };
        let left = (q.context.length as i64 - q.context.position - 1).max(0);
        out = out.child(section_head(
            div().overflow_hidden().whitespace_nowrap().child(truncated(label)),
            Some(
                div()
                    .text_color(t.fg_3)
                    .text_size(px(12.5))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(format::num(left as u64))
                    .into_any_element(),
            ),
            page,
            &t,
        ));
        let base = q.context.position;
        for (i, it) in q.context.upcoming.iter().enumerate() {
            out = out.child(row(
                format!("{prefix}-c{i}").into(),
                it,
                RowOpts {
                    current: false,
                    page,
                    on_play: Some(Rc::new(move |_, cx| cmd(cx, PlayerCommand::JumpTo(base + 1 + i as i64)))),
                    on_remove: Some(Rc::new(move |_, cx| cmd(cx, PlayerCommand::RemoveUpcoming(i)))),
                    drag: Some((Section::Context, i)),
                },
                &t,
            ));
        }
    }
    if let Some((_, upcoming)) = q.continuation.as_ref().filter(|c| !c.1.is_empty()) {
        out = out.child(section_head(
            div().flex().items_center().gap(px(6.)).child(ic(Icon::Sparkle, 15., t.accent)).child("Autoplay · similar music"),
            None,
            page,
            &t,
        ));
        for (i, it) in upcoming.iter().take(10).enumerate() {
            out = out.child(row(
                format!("{prefix}-a{i}").into(),
                it,
                RowOpts { current: false, page, on_play: None, on_remove: None, drag: None },
                &t,
            ));
        }
    }
    let total = st.current.iter().count() + q.up_next.len() + q.context.upcoming.len();
    if total == 0 {
        out = out.child(empty(
            Some(Icon::Queue),
            "Your queue is empty",
            Some(div().child("Play an album, a playlist or a song. Right-click a song for Play Next and Add to Queue.").into_any_element()),
            &t,
        ));
    }
    if !page && total > 1 {
        out = out.child(
            div().flex().justify_center().mt(px(14.)).child(
                button(SharedString::from("q-save"), "Save as playlist")
                    .small()
                    .icon(Icon::PlaylistAdd)
                    .on_click(|_, _, cx| save_queue_as_playlist(cx)),
            ),
        );
    }
    if !q.history.is_empty() {
        let th = toggle_history.clone();
        out = out.child(section_head(
            "Recently played",
            Some(
                button(SharedString::from(format!("{prefix}-hist")), if show_history { "Hide" } else { "Show" })
                    .ghost()
                    .small()
                    .on_click(move |_, w, cx| th(w, cx))
                    .into_any_element(),
            ),
            page,
            &t,
        ));
        if show_history {
            for (i, it) in q.history.iter().rev().enumerate() {
                let id = it.track_id;
                out = out.child(row(
                    format!("{prefix}-h{i}").into(),
                    it,
                    RowOpts {
                        current: false,
                        page,
                        on_play: Some(Rc::new(move |_, cx| {
                            if let Some(id) = id {
                                state::play_tracks(cx, vec![id], 0, Some(QueueSource::new(SourceKind::Other, None, "Recently played")))
                            }
                        })),
                        on_remove: None,
                        drag: None,
                    },
                    &t,
                ));
            }
        }
    }
    out.into_any_element()
}

/// The phone's Queues page: the queue bar, then the list with bigger rows.
pub struct QueueView {
    scroll: ScrollHandle,
    history: bool,
}

impl QueueView {
    pub fn new(scroll: ScrollHandle, cx: &mut Context<Self>) -> Self {
        cx.observe(&playback(cx), |_, _, cx| cx.notify()).detach();
        QueueView { scroll, history: false }
    }
}

impl Render for QueueView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let st = playback(cx).read(cx).state.clone();
        let total = st.current.iter().count() + st.queue.up_next.len() + st.queue.context.upcoming.len();
        let left_ms: u64 = st.queue.up_next.iter().chain(st.queue.context.upcoming.iter()).map(|i| i.duration_ms).sum();
        let title = st.queue.context.source.as_ref().and_then(|s| s.title.clone()).unwrap_or_else(|| "Queue".into());
        let me = cx.entity();
        let toggle: crate::state::Callback = Rc::new(move |_, cx| {
            me.update(cx, |v, cx| {
                v.history = !v.history;
                cx.notify();
            })
        });
        let shuffle = st.shuffle;
        let head = div()
            .mx(px(-24.))
            .mb(px(6.))
            .pt(px(4.))
            .px(px(24.))
            .border_b_1()
            .border_color(t.sep)
            .bg(t.panel)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .h(px(46.))
                    .px(px(12.))
                    .rounded(px(t.r_lg))
                    .border_1()
                    .border_color(t.border)
                    .text_size(px(18.))
                    .font_weight(gpui::FontWeight::BOLD)
                    .child(ic(Icon::Queue, 22., t.fg))
                    .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().child(truncated(title))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .h(px(56.))
                    .child(
                        IconButton::new("qv-save", Icon::PlaylistAdd)
                            .size(24.)
                            .box_size(44.)
                            .color(t.fg)
                            .title("Save as playlist")
                            .on_click(|_, _, cx| save_queue_as_playlist(cx)),
                    )
                    .child(
                        IconButton::new("qv-shuffle", Icon::Shuffle)
                            .size(24.)
                            .box_size(44.)
                            .color(if shuffle { t.fg } else { t.fg_3 })
                            .title("Shuffle")
                            .on_click(move |_, _, cx| cmd(cx, PlayerCommand::SetShuffle(!shuffle))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .items_center()
                            .text_size(px(14.))
                            .child(format::plural(total as u64, "song"))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(3.))
                                    .text_size(px(12.5))
                                    .text_color(t.fg_3)
                                    .child(ic(Icon::Clock, 13., t.fg_3))
                                    .child(format::long_duration(left_ms)),
                            ),
                    )
                    .child(
                        IconButton::new("qv-clear", Icon::Trash)
                            .size(24.)
                            .box_size(44.)
                            .color(t.fg)
                            .title("Clear what's next")
                            .on_click(|_, _, cx| cmd(cx, PlayerCommand::ClearUpNext)),
                    )
                    .child(
                        IconButton::new("qv-np", Icon::PlayCircle)
                            .size(24.)
                            .box_size(44.)
                            .color(t.fg)
                            .title("Now playing")
                            .on_click(|_, _, cx| state::navigate(cx, state::Route::Nowplaying)),
                    ),
            );
        let list = queue_list(true, self.history, toggle, cx);
        let _ = app_state(cx);
        div()
            .id("queue-view")
            .size_full()
            .relative()
            .child(
                div()
                    .id("queue-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(div().pt(px(t.sticky_top)).px(px(24.)).pb(px(40.)).child(head).child(list)),
            )
            .child(scroll::scrollbar("queue-bar", &self.scroll).inset_top(t.sticky_top))
    }
}
