//! Left sidebar (port of `shell/Sidebar.tsx`): the phone's tabs, the desktop's sources, then your
//! playlists (Favorites first; drop songs on one to add them). Resizable from its right edge;
//! collapses to a 64px icon rail.

use std::rc::Rc;

use gpui::{
    AnyElement, App, Context, InteractiveElement, IntoElement, MouseButton, ParentElement, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};

use crate::ui::truncated;
use crate::{
    backend::{LikeTarget, PlaylistInfo, PlaylistKind, SourceKind},
    format,
    state::{self, MenuItem, Prompt, RAIL_W, Route, SIDEBAR_MIN, app_state, playback},
    theme::{Theme, theme},
    ui::{Icon, IconButton, ic, mouse_tracker, progress_bar, scroll, tooltip},
    views::DraggedTracks,
};

pub struct Sidebar {
    scroll: ScrollHandle,
    resizing: bool,
}

impl Sidebar {
    pub fn new(cx: &mut Context<Self>) -> Self {
        cx.observe(&app_state(cx), |_, _, cx| cx.notify()).detach();
        cx.observe(&playback(cx), |_, _, cx| cx.notify()).detach();
        Sidebar { scroll: ScrollHandle::new(), resizing: false }
    }
}

/// What dropping songs on a sidebar item does.
type DropHandler = Rc<dyn Fn(Vec<i64>, &mut App)>;

struct ItemSpec {
    id: SharedString,
    icon: Icon,
    label: SharedString,
    to: Route,
    section: Option<String>,
    extra: Option<AnyElement>,
    playing: bool,
    menu: Option<Rc<dyn Fn() -> Vec<MenuItem>>>,
    drop: Option<DropHandler>,
}

fn item(spec: ItemSpec, rail: bool, current: &str, t: &Theme) -> impl IntoElement {
    let on = spec.section.clone().unwrap_or_else(|| spec.to.section()) == current;
    let color = if spec.playing {
        t.accent
    } else if on {
        t.fg
    } else {
        t.fg_3
    };
    let to = spec.to.clone();
    let group: SharedString = "sb-item".into();
    let icon_color_hover = if spec.playing { t.accent } else { t.fg };
    let accent = t.accent;
    div()
        .id(spec.id.clone())
        .group(group.clone())
        .relative()
        .flex()
        .items_center()
        .gap(px(18.))
        .w_full()
        .h(px(if rail { 48. } else { 44. }))
        .when(rail, |d| d.justify_center())
        .when(!rail, |d| d.px(px(16.)))
        .text_color(color)
        .text_size(t.fs(15.))
        .cursor_pointer()
        .hover(|s| s.bg(t.surface_2).text_color(if spec.playing { t.accent } else { t.fg }))
        .when(on, |d| d.child(div().absolute().left_0().top(px(9.)).bottom(px(9.)).w(px(3.)).rounded_r(px(2.)).bg(t.accent)))
        .child(ic(spec.icon, if rail { 26. } else { 24. }, color).group_hover(group.clone(), move |s| s.text_color(icon_color_hover)))
        .when(!rail, |d| {
            d.child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().child(truncated(spec.label.clone()))).map(|d| {
                if spec.playing {
                    d.child(ic(Icon::Volume, 16., t.accent))
                } else if let Some(extra) = spec.extra {
                    d.child(extra)
                } else {
                    d
                }
            })
        })
        .when(rail, |d| d.tooltip(tooltip(spec.label.clone())))
        .on_click(move |_, _, cx| state::navigate(cx, to.clone()))
        .when_some(spec.menu, |d, menu| {
            d.on_mouse_down(MouseButton::Right, move |e, _, cx| {
                cx.stop_propagation();
                state::show_menu(cx, e.position, menu())
            })
        })
        .when_some(spec.drop, |d, f| {
            d.drag_over::<DraggedTracks>(move |s, _, _, _| s.border_2().border_color(accent))
                .on_drop(move |dt: &DraggedTracks, _, cx| f(dt.ids.clone(), cx))
        })
}

fn count(n: u32, t: &Theme) -> AnyElement {
    div().text_size(px(12.)).text_color(t.fg_3).child(format::num(n as u64)).into_any_element()
}

fn playlist_menu(p: &PlaylistInfo) -> Vec<MenuItem> {
    let (id, name, kind, rules) = (p.id.clone(), p.name.clone(), p.kind, p.rules.clone());
    let mut items = vec![{
        let id = id.clone();
        let name = name.clone();
        MenuItem::new("Play", move |_, cx| {
            let (id, name) = (id.clone(), name.clone());
            let id2 = id.clone();
            state::lib_task(
                cx,
                move |l| l.playlist_tracks(&id2).into_iter().map(|t| t.id).collect::<Vec<_>>(),
                move |ids, cx| {
                    state::play_tracks(
                        cx,
                        ids,
                        0,
                        Some(crate::backend::QueueSource { kind: SourceKind::Playlist, id: Some(id), title: Some(name) }),
                    )
                },
            )
        })
        .icon(Icon::Play)
    }];
    if kind == PlaylistKind::Smart {
        let id = id.clone();
        items.push(MenuItem::new("Edit Rules…", move |_, cx| state::navigate(cx, Route::Smart { id: Some(id.clone()) })).icon(Icon::Smart));
    }
    {
        let (id, name) = (id.clone(), name.clone());
        items.push(
            MenuItem::new("Rename…", move |_, cx| {
                let (id, old, rules) = (id.clone(), name.clone(), rules.clone());
                let prompt = Prompt {
                    title: "Rename Playlist".into(),
                    label: "Name".into(),
                    ok: "Rename".into(),
                    initial: old.clone(),
                    on_ok: Rc::new(move |new_name, _, cx| {
                        if new_name == old {
                            return;
                        }
                        let (id, rules) = (id.clone(), rules.clone());
                        state::lib_task(
                            cx,
                            move |l| match (kind, rules) {
                                (PlaylistKind::Smart, Some(r)) => l.save_smart_playlist(&new_name, &r, Some(&id)).map(|_| ()),
                                _ => l.rename_playlist(&id, &new_name),
                            },
                            |r, cx| {
                                if let Err(e) = r {
                                    state::toast(cx, e.to_string(), state::ToastKind::Error)
                                }
                            },
                        );
                    }),
                };
                app_state(cx).update(cx, |s, cx| {
                    s.prompt = Some(prompt);
                    cx.notify();
                });
            })
            .icon(Icon::Edit),
        );
    }
    items.push(MenuItem::separator());
    items.push(
        MenuItem::new("Delete Playlist", move |_, cx| {
            let (id, name) = (id.clone(), name.clone());
            state::lib_task(
                cx,
                {
                    let id = id.clone();
                    move |l| l.delete_playlist(&id)
                },
                move |_, cx| {
                    state::toast(cx, format!("Deleted “{name}”"), state::ToastKind::Info);
                    let r = app_state(cx).read(cx).route.clone();
                    if matches!(&r, Route::Playlist { id: x } | Route::Smart { id: Some(x) } if *x == id) {
                        state::navigate(cx, Route::Playlists);
                    }
                },
            )
        })
        .icon(Icon::Trash)
        .danger(),
    );
    items
}

impl Render for Sidebar {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let app = app_state(cx);
        let s = app.read(cx);
        let rail = s.sidebar_collapsed;
        let width = if rail { RAIL_W } else { s.sidebar_w };
        let current = s.route.section();
        let source = playback(cx).read(cx).state.queue.context.source.clone();
        let playing_pl = |id: &str| source.as_ref().is_some_and(|s| s.kind == SourceKind::Playlist && s.id.as_deref() == Some(id));
        let shadowed = scroll::scroll_y(&self.scroll) > 2.;
        let closed = |g: &str| s.closed_groups.contains(g);
        let tab = |id: &str, icon: Icon, label: &str, to: Route| ItemSpec {
            id: id.to_string().into(),
            icon,
            label: label.to_string().into(),
            to,
            section: None,
            extra: None,
            playing: false,
            menu: None,
            drop: None,
        };

        let group_head = |id: &'static str, title: &'static str, action: Option<AnyElement>| {
            let is_closed = s.closed_groups.contains(id);
            div()
                .flex()
                .items_center()
                .pr(px(8.))
                .child(
                    div()
                        .id(SharedString::from(format!("sb-group-{id}")))
                        .flex()
                        .flex_1()
                        .items_center()
                        .gap(px(4.))
                        .h(px(36.))
                        .px(px(16.))
                        .text_color(t.accent)
                        .text_size(px(13.))
                        .font_weight(gpui::FontWeight::BOLD)
                        .cursor_pointer()
                        .child(title)
                        .child(ic(Icon::ChevronDown, 16., t.fg_3).with_transformation(gpui::Transformation::rotate(gpui::Radians(
                            if is_closed { -std::f32::consts::FRAC_PI_2 } else { 0. },
                        ))))
                        .on_click(move |_, _, cx| {
                            app_state(cx).update(cx, |s, cx| {
                                if !s.closed_groups.remove(id) {
                                    s.closed_groups.insert(id.to_string());
                                }
                                s.save_ui();
                                cx.notify();
                            })
                        }),
                )
                .children(action)
        };

        let mut tabs = div().flex().flex_col().pt(px(4.)).pb(px(6.)).mb(px(6.)).border_b_1().border_color(t.line);
        for spec in [
            tab("sb-queue", Icon::Queue, "Queue", Route::Queue),
            tab("sb-np", Icon::PlayCircle, "Now playing", Route::Nowplaying),
            tab("sb-albums", Icon::Albums, "Albums", Route::Albums),
            tab("sb-artists", Icon::Artists, "Artists", Route::Artists),
            tab("sb-genres", Icon::Genres, "Genres", Route::Genres),
            tab("sb-rips", Icon::Rips, "SiivaGunner", Route::Rips { tab: None }),
            tab("sb-playlists", Icon::Library, "Playlists", Route::Playlists),
            tab("sb-stats", Icon::Chart, "Listening stats", Route::Stats { range: None }),
        ] {
            tabs = tabs.child(item(spec, rail, &current, &t));
        }

        let mut sources = div().flex().flex_col().pt(px(2.)).pb(px(6.)).when(rail, |d| d.border_t_1().border_color(t.line).pt(px(6.)));
        if !rail {
            sources = sources.child(group_head("sources", "Get music", None));
        }
        if rail || !closed("sources") {
            for spec in [
                tab("sb-hqrip", Icon::Download, "Get Rips", Route::Hqrip { tab: None }),
                tab("sb-tidal", Icon::Wave, "TIDAL", Route::tidal()),
                tab("sb-bandcamp", Icon::Store, "Bandcamp", Route::bandcamp()),
                tab("sb-import", Icon::Inbox, "Import", Route::import()),
            ] {
                sources = sources.child(item(spec, rail, &current, &t));
            }
        }

        let mut pls = div().flex().flex_col().pt(px(2.)).pb(px(6.)).when(rail, |d| d.border_t_1().border_color(t.line).pt(px(6.)));
        if !rail {
            let plus = IconButton::new("sb-new", Icon::Plus).size(20.).box_size(30.).title("New playlist").on_click(|e, _, cx| {
                let pos = e.position();
                state::show_menu(
                    cx,
                    gpui::point(pos.x, pos.y + px(6.)),
                    vec![
                        MenuItem::new("Playlist", |_, cx| state::new_playlist(cx, vec![])).icon(Icon::PlaylistAdd),
                        MenuItem::new("Smart Playlist", |_, cx| state::navigate(cx, Route::Smart { id: None })).icon(Icon::Smart),
                    ],
                )
            });
            pls = pls.child(group_head("playlists", "Your playlists", Some(plus.into_any_element())));
        }
        if rail || !closed("playlists") {
            let fav = ItemSpec {
                id: "sb-liked".into(),
                icon: Icon::Heart,
                label: "Favorites".into(),
                to: Route::Liked { tab: None },
                section: None,
                extra: (s.fav_counts.tracks > 0).then(|| count(s.fav_counts.tracks, &t)),
                playing: playing_pl("liked"),
                menu: None,
                drop: Some(Rc::new(|ids, cx| state::set_liked(cx, LikeTarget::Tracks(ids), true))),
            };
            pls = pls.child(item(fav, rail, &current, &t));
            for p in &s.playlists {
                let pc = p.clone();
                let (id, name) = (p.id.clone(), p.name.clone());
                pls = pls.child(item(
                    ItemSpec {
                        id: SharedString::from(format!("sb-pl-{}", p.id)),
                        icon: if p.kind == PlaylistKind::Smart { Icon::Smart } else { Icon::Playlist },
                        label: p.name.clone().into(),
                        to: Route::Playlist { id: p.id.clone() },
                        section: None,
                        extra: Some(count(p.count, &t)),
                        playing: playing_pl(&p.id),
                        menu: Some(Rc::new(move || playlist_menu(&pc))),
                        drop: (p.kind != PlaylistKind::Smart)
                            .then(|| -> DropHandler { Rc::new(move |ids, cx| state::add_to_playlist(cx, id.clone(), name.clone(), ids)) }),
                    },
                    rail,
                    &current,
                    &t,
                ));
            }
            if !rail {
                pls = pls.child(
                    div()
                        .id("sb-newpl")
                        .flex()
                        .items_center()
                        .gap(px(18.))
                        .h(px(44.))
                        .px(px(16.))
                        .text_color(t.fg_3)
                        .text_size(t.fs(15.))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.surface_2).text_color(t.fg))
                        .child(ic(Icon::Plus, 24., t.fg_3))
                        .child("New Playlist")
                        .on_click(|_, _, cx| state::new_playlist(cx, vec![])),
                );
            }
        }

        let foot_text: Option<AnyElement> = if rail {
            None
        } else if let Some((done, total)) = s.scan.filter(|s| s.1 > 0) {
            Some(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(format!("Scanning {} / {}", format::num(done as u64), format::num(total as u64)))
                    .child(div().mt(px(4.)).child(progress_bar(done as f32 / total as f32, &t)))
                    .into_any_element(),
            )
        } else {
            Some(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        s.stats
                            .as_ref()
                            .map(|st| {
                                format!("{} · {}", format::plural(st.tracks as u64, "song"), format::plural(st.albums as u64, "album"))
                            })
                            .unwrap_or_default(),
                    )
                    .into_any_element(),
            )
        };

        let resizing = self.resizing;
        div()
            .id("sidebar")
            .relative()
            .w(px(width))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(t.base)
            .border_t_1()
            .border_r_1()
            .border_color(t.line)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("sb-scroll")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .when(shadowed, |d| d.border_t_1().border_color(t.sep))
                            .child(div().pt(px(6.)).pb(px(8.)).pr(px(if rail { 0. } else { 10. })).child(tabs).child(sources).child(pls)),
                    )
                    .when(!rail, |d| d.child(scroll::scrollbar("sb-bar", &self.scroll))),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .min_h(px(44.))
                    .py(px(4.))
                    .when(rail, |d| d.justify_center())
                    .when(!rail, |d| d.pl(px(16.)).pr(px(18.)))
                    .border_t_1()
                    .border_color(t.line)
                    .text_size(px(12.))
                    .text_color(t.fg_3)
                    .children(foot_text)
                    .child(
                        IconButton::new("sb-collapse", if rail { Icon::ChevronRight } else { Icon::Collapse })
                            .size(20.)
                            .title(if rail { "Expand the sidebar" } else { "Collapse the sidebar" })
                            .on_click(move |_, _, cx| app_state(cx).update(cx, |s, cx| s.set_sidebar(Some(!rail), None, cx))),
                    ),
            )
            // Resize handle on the right edge.
            .child(
                div()
                    .id("sb-resize")
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right(px(-3.))
                    .w(px(6.))
                    .cursor_ew_resize()
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left(px(2.))
                            .w(px(2.))
                            .rounded(px(1.))
                            .when(resizing, |d| d.bg(t.accent))
                            .hover(|s| s.bg(t.accent)),
                    )
                    .tooltip(tooltip("Drag to resize · double-click to collapse"))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, e: &gpui::MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            if e.click_count >= 2 {
                                app_state(cx).update(cx, |s, cx| {
                                    let c = s.sidebar_collapsed;
                                    s.set_sidebar(Some(!c), None, cx)
                                });
                                return;
                            }
                            this.resizing = true;
                            cx.notify();
                        }),
                    )
                    .when(resizing, |d| {
                        let me = cx.entity();
                        let me2 = me.clone();
                        d.child(mouse_tracker(
                            move |e, _, cx| {
                                let w = f32::from(e.position.x);
                                app_state(cx).update(cx, |s, cx| {
                                    if w < SIDEBAR_MIN - 60. {
                                        s.set_sidebar(Some(true), None, cx)
                                    } else {
                                        s.set_sidebar(Some(false), Some(w), cx)
                                    }
                                });
                                me.update(cx, |_, cx| cx.notify());
                            },
                            move |_, _, cx| {
                                me2.update(cx, |this, cx| {
                                    this.resizing = false;
                                    cx.notify();
                                })
                            },
                        ))
                    }),
            )
    }
}
