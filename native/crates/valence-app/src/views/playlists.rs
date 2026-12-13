//! Playlists (port of `views/library/PlaylistsView.tsx` and `Playlist.tsx`): the phone's Playlists
//! tab (built-in lists, then yours), the built-in lists (recently / most / never played, listening
//! history), a playlist's page, and the smart playlist editor.

use std::rc::Rc;

use gpui::{
    AnyElement, App, AppContext, Context, Entity, InteractiveElement, IntoElement, MouseButton, ParentElement, Render, ScrollHandle,
    SharedString, StatefulInteractiveElement, Styled, Subscription, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::input::{InputEvent, InputState};
use valence_core::model::{HistoryEntry, PlayedFilter, TrackQuery, TrackRow};

use crate::ui::truncated;
use crate::{
    backend::{
        LikeTarget, PlaylistInfo, PlaylistKind, QueueSource, SmartField, SmartMatch, SmartOp, SmartRule, SmartRules, SmartSort, SourceKind,
    },
    format,
    state::{self, ArtView, AutoList, MenuItem, Prompt, Route, app_state, backend, playback},
    theme::{Theme, theme},
    ui::{Artwork, Icon, IconButton, button, empty, ic, pill, play_button, text_input, view_head},
    views::{
        common::{HeroOpts, action_bar, hero, is_source, loading, set_header, source_playing},
        frame,
        track_table::{Col, Source, TrackTable, opts, table},
    },
};

fn pl_src(p: &PlaylistInfo) -> QueueSource {
    QueueSource::new(SourceKind::Playlist, Some(p.id.clone()), p.name.clone())
}

fn playlist_menu(p: &PlaylistInfo) -> Vec<MenuItem> {
    let (p1, p2) = (p.clone(), p.clone());
    let mut v = vec![
        MenuItem::new("Play", move |_, cx| {
            state::play_query(cx, TrackQuery { playlist_id: Some(p1.id.clone()), ..Default::default() }, None, Some(pl_src(&p1)), false)
        })
        .icon(Icon::Play),
        MenuItem::new("Shuffle", move |_, cx| {
            state::play_query(cx, TrackQuery { playlist_id: Some(p2.id.clone()), ..Default::default() }, None, Some(pl_src(&p2)), true)
        })
        .icon(Icon::Shuffle),
    ];
    if p.kind == PlaylistKind::Smart {
        let id = p.id.clone();
        v.push(MenuItem::new("Edit Rules…", move |_, cx| state::navigate(cx, Route::Smart { id: Some(id.clone()) })).icon(Icon::Smart));
    }
    v.push(MenuItem::separator());
    let (id, name) = (p.id.clone(), p.name.clone());
    v.push(
        MenuItem::new("Delete Playlist", move |_, cx| {
            let (id, name) = (id.clone(), name.clone());
            state::lib_task(
                cx,
                move |l| l.delete_playlist(&id),
                move |r, cx| match r {
                    Ok(()) => state::toast(cx, format!("Deleted “{name}”"), state::ToastKind::Info),
                    Err(e) => state::toast(cx, e.to_string(), state::ToastKind::Error),
                },
            )
        })
        .icon(Icon::Trash)
        .danger(),
    );
    v
}

fn pl_row(
    id: impl Into<SharedString>,
    icon: Icon,
    label: String,
    extra: Option<String>,
    playing: bool,
    t: &Theme,
) -> gpui::Stateful<gpui::Div> {
    let color = if playing { t.accent } else { t.fg };
    div()
        .id(id.into())
        .flex()
        .items_center()
        .gap(px(20.))
        .h(px(52.))
        .px(px(12.))
        .rounded(px(t.r_md))
        .text_size(px(16.))
        .text_color(color)
        .cursor_pointer()
        .hover(|s| s.bg(t.surface_2))
        .child(ic(icon, 28., color))
        .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().child(truncated(label)))
        .when_some(extra, |d, e| d.child(div().text_size(px(13.)).text_color(t.fg_3).child(e)))
}

pub struct PlaylistsView {
    scroll: ScrollHandle,
}

impl PlaylistsView {
    pub fn new(scroll: ScrollHandle, cx: &mut Context<Self>) -> Self {
        cx.observe(&app_state(cx), |_, _, cx| cx.notify()).detach();
        cx.observe(&playback(cx), |_, _, cx| cx.notify()).detach();
        set_header(None, false, Some("Playlists".into()), None, cx);
        PlaylistsView { scroll }
    }
}

impl Render for PlaylistsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let app = app_state(cx).read(cx);
        let pls = app.playlists.clone();
        let fav = app.fav_counts.tracks;
        let source = playback(cx).read(cx).state.queue.context.source.clone();
        let builtins: Vec<(Icon, &str, Route)> = vec![
            (Icon::Library, "All songs", Route::Songs),
            (Icon::Heart, "Favorites", Route::Liked { tab: None }),
            (Icon::MoreTime, "Recently added", Route::Recent),
            (Icon::History, "Recently played", Route::Auto { list: AutoList::RecentlyPlayed }),
            (Icon::Fire, "Most played", Route::Auto { list: AutoList::MostPlayed }),
            (Icon::Block, "Not played", Route::Auto { list: AutoList::NotPlayed }),
            (Icon::Clock, "Listening history", Route::Auto { list: AutoList::History }),
        ];
        let list1 = div().flex().flex_col().max_w(px(760.)).children(builtins.into_iter().map(|(icon, label, to)| {
            let extra = (matches!(to, Route::Liked { .. }) && fav > 0).then(|| format::num(fav as u64));
            pl_row(SharedString::from(format!("pl-b-{label}")), icon, label.to_string(), extra, false, &t)
                .on_click(move |_, _, cx| state::navigate(cx, to.clone()))
        }));
        let list2 = div().flex().flex_col().max_w(px(760.)).children(pls.iter().map(|p| {
            let playing = source.as_ref().is_some_and(|s| s.kind == SourceKind::Playlist && s.id.as_deref() == Some(&p.id));
            let kind = match p.kind {
                PlaylistKind::Smart => "Smart · ",
                PlaylistKind::Mirror => "Mirrored · ",
                PlaylistKind::Static => "",
            };
            let (id, pc) = (p.id.clone(), p.clone());
            pl_row(
                SharedString::from(format!("pl-{}", p.id)),
                if p.kind == PlaylistKind::Smart { Icon::Smart } else { Icon::Playlist },
                p.name.clone(),
                Some(format!("{kind}{}", format::plural(p.count as u64, "song"))),
                playing,
                &t,
            )
            .on_click(move |_, _, cx| state::navigate(cx, Route::Playlist { id: id.clone() }))
            .on_mouse_down(MouseButton::Right, move |e, _, cx| {
                cx.stop_propagation();
                state::show_menu(cx, e.position, playlist_menu(&pc))
            })
        }));
        let children = vec![
            view_head("Playlists", Some(format::plural(pls.len() as u64, "playlist").into()), vec![], &t).into_any_element(),
            list1.into_any_element(),
            div()
                .mt(px(18.))
                .mb(px(6.))
                .mx(px(12.))
                .text_size(px(14.))
                .font_weight(gpui::FontWeight::BOLD)
                .text_color(t.accent)
                .child("Your playlists")
                .into_any_element(),
            list2.into_any_element(),
            div()
                .flex()
                .gap(px(8.))
                .mt(px(14.))
                .mx(px(12.))
                .child(button("pl-new", "New Playlist").icon(Icon::Plus).on_click(|_, _, cx| state::new_playlist(cx, vec![])))
                .child(
                    button("pl-new-smart", "New Smart Playlist")
                        .ghost()
                        .icon(Icon::Smart)
                        .on_click(|_, _, cx| state::navigate(cx, Route::Smart { id: None })),
                )
                .into_any_element(),
        ];
        frame("playlists", &self.scroll, children, cx)
    }
}

// ---- built-in lists ----

pub struct AutoListView {
    list: AutoList,
    scroll: ScrollHandle,
    table: Option<Entity<TrackTable>>,
    history: Option<Vec<HistoryEntry>>,
}

fn auto_def(list: AutoList) -> (&'static str, PlayedFilter, &'static str, Vec<Col>) {
    match list {
        AutoList::RecentlyPlayed => (
            "Recently played",
            PlayedFilter::Recent,
            "Songs you play on any of your devices show up here.",
            vec![Col::Index, Col::Title, Col::Album, Col::Heart, Col::Time, Col::LastPlayed, Col::Plays],
        ),
        AutoList::MostPlayed => (
            "Most played",
            PlayedFilter::Most,
            "Songs you play on any of your devices show up here.",
            vec![Col::Index, Col::Title, Col::Album, Col::Heart, Col::Time, Col::Plays, Col::LastPlayed],
        ),
        _ => (
            "Not played",
            PlayedFilter::Never,
            "You have played every song in your library.",
            vec![Col::Index, Col::Title, Col::Album, Col::Heart, Col::Time, Col::Genre, Col::Year, Col::Added],
        ),
    }
}

impl AutoListView {
    pub fn new(list: AutoList, scroll: ScrollHandle, cx: &mut Context<Self>) -> Self {
        let mut v = AutoListView { list, scroll: scroll.clone(), table: None, history: None };
        if list == AutoList::History {
            cx.observe(&app_state(cx), |this: &mut Self, _, cx| this.load_history(cx)).detach();
            cx.observe(&playback(cx), |_, _, cx| cx.notify()).detach();
            v.load_history(cx);
            set_header(None, false, Some("Listening history".into()), None, cx);
        } else {
            let (title, played, empty_text, cols) = auto_def(list);
            let mut o = opts(&cols, QueueSource::new(SourceKind::Other, Some(format!("{list:?}")), title), 2);
            o.show_art = true;
            o.empty_text = empty_text;
            v.table = Some(table(&scroll, Source::Query(TrackQuery { played: Some(played), ..Default::default() }), o, cx));
            set_header(None, false, Some(title.into()), None, cx);
        }
        v
    }

    fn load_history(&mut self, cx: &mut Context<Self>) {
        let lib = backend(cx).lib.clone();
        cx.spawn(async move |this, cx| {
            let h = cx.background_spawn(async move { lib.history(500) }).await;
            let _ = this.update(cx, |v, cx| {
                v.history = Some(h);
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for AutoListView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        if let Some(table) = &self.table {
            let (title, played, _, _) = auto_def(self.list);
            let n = table.read(cx).total();
            let src = QueueSource::new(SourceKind::Other, Some(format!("{:?}", self.list)), title);
            let (s1, s2) = (src.clone(), src);
            let head = view_head(
                title,
                Some(format::plural(n as u64, "song").into()),
                vec![
                    button("auto-play", "Play")
                        .primary()
                        .icon(Icon::Play)
                        .on_click(move |_, _, cx| {
                            state::play_query(cx, TrackQuery { played: Some(played), ..Default::default() }, None, Some(s1.clone()), false)
                        })
                        .into_any_element(),
                    button("auto-shuffle", "Shuffle")
                        .icon(Icon::Shuffle)
                        .on_click(move |_, _, cx| {
                            state::play_query(cx, TrackQuery { played: Some(played), ..Default::default() }, None, Some(s2.clone()), true)
                        })
                        .into_any_element(),
                ],
                &t,
            );
            return frame("auto", &self.scroll, vec![head.into_any_element(), table.clone().into_any_element()], cx);
        }
        // Listening history.
        let cur = playback(cx).read(cx).current_track_id();
        let ids: Vec<i64> = self.history.iter().flatten().map(|h| h.track.id).collect();
        let src = QueueSource::new(SourceKind::Other, Some("history".into()), "Listening history");
        let actions = if ids.is_empty() {
            vec![]
        } else {
            let (ids, src) = (ids.clone(), src.clone());
            vec![
                button("hist-play", "Play")
                    .primary()
                    .icon(Icon::Play)
                    .on_click(move |_, _, cx| state::play_tracks(cx, ids.clone(), 0, Some(src.clone())))
                    .into_any_element(),
            ]
        };
        let head = view_head("Listening history", Some("Every play, from all your devices".into()), actions, &t);
        let body: AnyElement = match &self.history {
            None => loading(&t),
            Some(h) if h.is_empty() => empty(
                Some(Icon::History),
                "Nothing played yet",
                Some(div().child("Plays from all your devices show up here.").into_any_element()),
                &t,
            )
            .into_any_element(),
            Some(h) => div()
                .flex()
                .flex_col()
                .children(h.iter().enumerate().map(|(i, e)| {
                    let is_cur = Some(e.track.id) == cur;
                    let (ids1, ids2, src1, src2, tid) = (ids.clone(), ids.clone(), src.clone(), src.clone(), e.track.id);
                    div()
                        .id(("hist", i))
                        .relative()
                        .flex()
                        .items_center()
                        .gap(px(14.))
                        .min_h(px(72.))
                        .px(px(12.))
                        .py(px(6.))
                        .rounded(px(t.r_md))
                        .hover(|s| s.bg(t.surface_2))
                        .when(is_cur, |d| {
                            d.child(div().absolute().top_0().left_0().size_full().rounded(px(t.r_md)).border_1().border_color(t.accent))
                        })
                        .child(
                            Artwork::new(
                                e.track.art_hash.as_deref(),
                                96,
                                if e.track.album.is_empty() { e.track.title.clone() } else { e.track.album.clone() },
                            )
                            .size(52.)
                            .radius(2.),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_size(px(16.))
                                        .text_color(if is_cur { t.accent } else { t.fg })
                                        .child(truncated(e.track.title.clone())),
                                )
                                .child(
                                    div()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_size(px(13.))
                                        .text_color(t.fg)
                                        .child(truncated(e.track.artist.clone())),
                                )
                                .child(
                                    div()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_size(px(13.))
                                        .text_color(t.fg)
                                        .child(truncated(e.track.album.clone())),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .items_end()
                                .gap(px(2.))
                                .text_size(px(13.))
                                .text_color(t.fg_2)
                                .child(format::relative_time(Some(e.played_at)))
                                .child(div().text_color(t.fg_3).child(format::duration(e.track.duration_ms))),
                        )
                        .on_click(move |ev, _, cx| {
                            if ev.click_count() == 2 {
                                state::play_tracks(cx, ids1.clone(), i, Some(src1.clone()))
                            }
                        })
                        .on_mouse_down(MouseButton::Right, move |ev, _, cx| {
                            cx.stop_propagation();
                            let (ids, src) = (ids2.clone(), src2.clone());
                            state::show_menu(
                                cx,
                                ev.position,
                                vec![
                                    MenuItem::new("Play from here", move |_, cx| state::play_tracks(cx, ids.clone(), i, Some(src.clone())))
                                        .icon(Icon::Play),
                                    MenuItem::new("Get Info", move |_, cx| state::open_get_info(cx, vec![tid])).icon(Icon::Info),
                                ],
                            )
                        })
                }))
                .into_any_element(),
        };
        frame("history", &self.scroll, vec![head.into_any_element(), body], cx)
    }
}

// ---- a playlist ----

pub struct PlaylistView {
    id: String,
    rel_path: Option<String>,
    scroll: ScrollHandle,
    rows: Option<Vec<TrackRow>>,
    table: Entity<TrackTable>,
    pv: u64,
    v: u64,
}

impl PlaylistView {
    pub fn new(id: String, scroll: ScrollHandle, cx: &mut Context<Self>) -> Self {
        let mut o = opts(
            &[Col::Index, Col::Title, Col::Album, Col::Heart, Col::Time, Col::Rating],
            QueueSource::new(SourceKind::Playlist, Some(id.clone()), ""),
            3,
        );
        o.show_art = true;
        o.playlist_id = Some(id.clone());
        o.empty_text = "Drag songs onto this playlist in the sidebar, or use “Add to playlist” from a song’s menu.";
        let table = table(&scroll, Source::Rows(Rc::new(vec![])), o, cx);
        let app = app_state(cx);
        cx.observe(&app, |this: &mut Self, app, cx| {
            let (pv, v) = (app.read(cx).playlists_version, app.read(cx).version);
            // Editing a mirrored playlist makes it a regular one with a new id: follow it by its file.
            let s = app.read(cx);
            if !s.playlists.iter().any(|p| p.id == this.id)
                && let Some(rel) = &this.rel_path
                && let Some(p) = s.playlists.iter().find(|p| p.rel_path.as_ref() == Some(rel))
            {
                let r = Route::Playlist { id: p.id.clone() };
                app.update(cx, |s, cx| s.go(r, true, cx));
                return;
            }
            if pv != this.pv || v != this.v {
                this.pv = pv;
                this.v = v;
                this.load(cx);
            }
            cx.notify();
        })
        .detach();
        let (pv, v) = (app.read(cx).playlists_version, app.read(cx).version);
        let mut view = PlaylistView { id, rel_path: None, scroll, rows: None, table, pv, v };
        view.load(cx);
        view
    }

    fn info(&self, cx: &App) -> Option<PlaylistInfo> {
        app_state(cx).read(cx).playlists.iter().find(|p| p.id == self.id).cloned()
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let lib = backend(cx).lib.clone();
        let id = self.id.clone();
        cx.spawn(async move |this, cx| {
            let rows = cx.background_spawn(async move { lib.playlist_tracks(&id) }).await;
            let _ = this.update(cx, |v, cx| {
                v.table.update(cx, |t, cx| t.set_rows(rows.clone(), cx));
                let ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
                if let Some(info) = v.info(cx) {
                    v.rel_path = info.rel_path.clone();
                    let src = pl_src(&info);
                    v.table.update(cx, |t, _| t.set_source_title(info.name.clone()));
                    let play: Option<state::Callback> = (!ids.is_empty())
                        .then(|| -> state::Callback { Rc::new(move |_, cx| state::play_tracks(cx, ids.clone(), 0, Some(src.clone()))) });
                    set_header(rows.iter().find_map(|r| r.art_hash.clone()), true, Some(info.name.clone()), play, cx);
                }
                v.rows = Some(rows);
                cx.notify();
            });
        })
        .detach();
    }
}

fn rename_prompt(info: PlaylistInfo) -> Prompt {
    Prompt {
        title: "Rename playlist".into(),
        label: "Name".into(),
        ok: "Rename".into(),
        initial: info.name.clone(),
        on_ok: Rc::new(move |name, _, cx| {
            if name == info.name {
                return;
            }
            let info = info.clone();
            state::lib_task(
                cx,
                move |l| match (info.kind, &info.rules) {
                    (PlaylistKind::Smart, Some(r)) => l.save_smart_playlist(&name, r, Some(&info.id)).map(|_| ()),
                    _ => l.rename_playlist(&info.id, &name),
                },
                |r, cx| {
                    if let Err(e) = r {
                        state::toast(cx, e.to_string(), state::ToastKind::Error)
                    }
                },
            );
        }),
    }
}

impl Render for PlaylistView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let Some(info) = self.info(cx) else {
            let body = if self.rows.is_none() {
                loading(&t)
            } else {
                empty(Some(Icon::Playlist), "Playlist not found", None, &t).into_any_element()
            };
            return frame("playlist", &self.scroll, vec![body], cx);
        };
        let list = self.rows.clone().unwrap_or_default();
        let ids: Vec<i64> = list.iter().map(|r| r.id).collect();
        let total: u64 = list.iter().map(|r| r.duration_ms).sum();
        let kicker = match info.kind {
            PlaylistKind::Smart => "Smart playlist",
            PlaylistKind::Mirror => "Mirrored playlist",
            PlaylistKind::Static => "Playlist",
        };
        let mut hashes: Vec<String> = vec![];
        for r in &list {
            if let Some(h) = &r.art_hash
                && !hashes.contains(h)
            {
                hashes.push(h.clone());
            }
        }
        let vw = f32::from(window.viewport_size().width);
        let size = (vw * 0.14).clamp(132., 176.);
        let tile: AnyElement = if hashes.is_empty() {
            div()
                .size(px(size))
                .flex_none()
                .rounded(px(t.r_xs))
                .bg(t.surface_2)
                .flex()
                .items_center()
                .justify_center()
                .child(ic(if info.kind == PlaylistKind::Smart { Icon::Smart } else { Icon::Playlist }, 72., t.fg_3))
                .into_any_element()
        } else {
            let first = hashes[0].clone();
            let name = info.name.clone();
            let inner: AnyElement = if hashes.len() < 4 {
                Artwork::new(Some(&first), 640, info.name.clone()).size(size).radius(t.r_xs).into_any_element()
            } else {
                let h = size / 2.;
                div()
                    .size(px(size))
                    .rounded(px(t.r_xs))
                    .overflow_hidden()
                    .flex()
                    .flex_wrap()
                    .children(hashes.iter().take(4).map(|x| Artwork::new(Some(x), 300, "").size(h)))
                    .into_any_element()
            };
            div()
                .id("pl-mosaic")
                .flex_none()
                .cursor_pointer()
                .child(inner)
                .on_click(move |_, _, cx| {
                    state::open_art(cx, ArtView { hash: Some(first.clone()), album_id: None, title: name.clone(), sub: String::new() })
                })
                .into_any_element()
        };
        let info_line = format!(
            "{}{}{}",
            format::plural(list.len() as u64, "song"),
            if total > 0 { format!(", {}", format::long_duration(total)) } else { String::new() },
            info.rel_path.as_ref().map(|p| format!(" · {p}")).unwrap_or_default()
        );
        let head = hero(
            HeroOpts {
                art: None,
                tile: Some(tile),
                round: false,
                kicker: Some(kicker.into()),
                title: info.name.clone(),
                sub: None,
                info: Some(info_line),
                art_sub: String::new(),
            },
            window,
            cx,
        );
        let src = pl_src(&info);
        let (cur, playing) = source_playing(cx, is_source(SourceKind::Playlist, &info.id));
        let (ids1, src1, ids2, src2) = (ids.clone(), src.clone(), ids.clone(), src.clone());
        let ids_rc = Rc::new(ids.clone());
        let more = {
            let info = info.clone();
            let ids = ids_rc.clone();
            move |pos: gpui::Point<gpui::Pixels>, cx: &mut App| {
                let n = ids.len();
                let mut items = vec![];
                let i1 = ids.clone();
                items.push(MenuItem::new("Play next", move |_, cx| state::play_next(cx, (*i1).clone())).icon(Icon::Queue).disabled(n == 0));
                let i2 = ids.clone();
                items.push(MenuItem::new("Add to queue", move |_, cx| state::add_to_queue(cx, (*i2).clone())).disabled(n == 0));
                let i3 = ids.clone();
                items.push(
                    MenuItem::new("Add all to Favorites", move |_, cx| state::set_liked(cx, LikeTarget::Tracks((*i3).clone()), true))
                        .icon(Icon::Heart)
                        .disabled(n == 0),
                );
                let i4 = ids.clone();
                items.push(
                    MenuItem::new("Get Info", move |_, cx| state::open_get_info(cx, (*i4).clone())).icon(Icon::Info).disabled(n == 0),
                );
                items.push(MenuItem::separator());
                if info.kind == PlaylistKind::Smart {
                    let id = info.id.clone();
                    items.push(
                        MenuItem::new("Edit rules", move |_, cx| state::navigate(cx, Route::Smart { id: Some(id.clone()) }))
                            .icon(Icon::Smart),
                    );
                }
                let ri = info.clone();
                items.push(
                    MenuItem::new("Rename…", move |_, cx| {
                        let p = rename_prompt(ri.clone());
                        app_state(cx).update(cx, |s, cx| {
                            s.prompt = Some(p);
                            cx.notify();
                        })
                    })
                    .icon(Icon::Edit),
                );
                let di = info.clone();
                items.push(
                    MenuItem::new("Delete playlist", move |_, cx| {
                        let pls = app_state(cx).read(cx).playlists.clone();
                        let i = pls.iter().position(|p| p.id == di.id).unwrap_or(0);
                        let next =
                            pls.get(i + 1).or(if i > 0 { pls.get(i - 1) } else { None }).filter(|p| p.id != di.id).map(|p| p.id.clone());
                        let (id, name) = (di.id.clone(), di.name.clone());
                        state::lib_task(
                            cx,
                            move |l| l.delete_playlist(&id),
                            move |_, cx| {
                                state::toast(cx, format!("Deleted “{name}”"), state::ToastKind::Ok);
                                state::navigate(cx, next.clone().map(|id| Route::Playlist { id }).unwrap_or(Route::Albums));
                            },
                        )
                    })
                    .icon(Icon::Trash)
                    .danger(),
                );
                state::show_menu(cx, pos, items);
            }
        };
        let mut bar = vec![
            div()
                .mr(px(8.))
                .child(
                    play_button("pl-play")
                        .state(cur, playing)
                        .title(format!("Play {}", info.name))
                        .on_click(move |_, _, cx| state::play_tracks(cx, ids1.clone(), 0, Some(src1.clone()))),
                )
                .into_any_element(),
            IconButton::new("pl-shuffle", Icon::Shuffle)
                .size(26.)
                .box_size(40.)
                .color(t.fg)
                .disabled(ids.is_empty())
                .title("Shuffle")
                .on_click(move |_, _, cx| state::play_shuffled(cx, ids2.clone(), Some(src2.clone())))
                .into_any_element(),
        ];
        if info.kind == PlaylistKind::Smart {
            let id = info.id.clone();
            bar.push(
                button("pl-rules", "Edit rules")
                    .icon(Icon::Smart)
                    .on_click(move |_, _, cx| state::navigate(cx, Route::Smart { id: Some(id.clone()) }))
                    .into_any_element(),
            );
        }
        bar.push(
            IconButton::new("pl-more", Icon::More)
                .size(26.)
                .box_size(40.)
                .color(t.fg)
                .title(format!("More options for {}", info.name))
                .on_click(move |e, _, cx| more(e.position(), cx))
                .into_any_element(),
        );
        frame("playlist", &self.scroll, vec![head, action_bar(bar), self.table.clone().into_any_element()], cx)
    }
}

// ---- smart playlist editor ----

#[derive(Clone, Copy, PartialEq)]
enum FieldType {
    Text,
    Number,
    Date,
    Bool,
    Rating,
    Duration,
}

const FIELDS: &[(SmartField, &str, FieldType)] = &[
    (SmartField::Title, "Title", FieldType::Text),
    (SmartField::Artist, "Artist", FieldType::Text),
    (SmartField::AlbumArtist, "Album artist", FieldType::Text),
    (SmartField::Album, "Album", FieldType::Text),
    (SmartField::Genre, "Genre", FieldType::Text),
    (SmartField::Year, "Year", FieldType::Number),
    (SmartField::Rating, "Rating", FieldType::Rating),
    (SmartField::PlayCount, "Plays", FieldType::Number),
    (SmartField::SkipCount, "Skips", FieldType::Number),
    (SmartField::AddedAt, "Date added", FieldType::Date),
    (SmartField::LastPlayed, "Last played", FieldType::Date),
    (SmartField::DurationMs, "Duration (s)", FieldType::Duration),
    (SmartField::Codec, "Format", FieldType::Text),
    (SmartField::Lossless, "Lossless", FieldType::Bool),
    (SmartField::Source, "Source", FieldType::Text),
    (SmartField::Compilation, "Compilation", FieldType::Bool),
    (SmartField::HqRip, "High Quality Rip collection", FieldType::Text),
    (SmartField::Liked, "In Favorites", FieldType::Bool),
];

fn type_of(f: SmartField) -> FieldType {
    FIELDS.iter().find(|x| x.0 == f).map(|x| x.2).unwrap_or(FieldType::Text)
}

fn ops(t: FieldType) -> &'static [(SmartOp, &'static str)] {
    match t {
        FieldType::Text => &[
            (SmartOp::Contains, "contains"),
            (SmartOp::NotContains, "does not contain"),
            (SmartOp::Is, "is"),
            (SmartOp::IsNot, "is not"),
            (SmartOp::StartsWith, "starts with"),
        ],
        FieldType::Number => {
            &[(SmartOp::Is, "is"), (SmartOp::Gt, "is greater than"), (SmartOp::Lt, "is less than"), (SmartOp::Between, "is between")]
        }
        FieldType::Rating => &[(SmartOp::Is, "is"), (SmartOp::Gt, "is more than"), (SmartOp::Lt, "is less than")],
        FieldType::Duration => &[(SmartOp::Gt, "is longer than"), (SmartOp::Lt, "is shorter than")],
        FieldType::Date => &[(SmartOp::InLast, "in the last (days)"), (SmartOp::NotInLast, "not in the last (days)")],
        FieldType::Bool => &[(SmartOp::Is, "is")],
    }
}

struct RuleUi {
    field: SmartField,
    op: SmartOp,
    value: Entity<InputState>,
    value2: Entity<InputState>,
    flag: bool,
}

pub struct SmartEditor {
    id: Option<String>,
    scroll: ScrollHandle,
    name: Entity<InputState>,
    match_: SmartMatch,
    sort: Option<SmartSort>,
    limit: Entity<InputState>,
    rules: Vec<RuleUi>,
    _subs: Vec<Subscription>,
}

fn value_text(t: FieldType, v: &serde_json::Value) -> String {
    match t {
        FieldType::Duration => v.as_f64().map(|x| ((x / 1000.).round() as i64).to_string()).unwrap_or_default(),
        FieldType::Text => v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()),
        _ => v.as_f64().map(|x| (x.round() as i64).to_string()).unwrap_or_default(),
    }
}

impl SmartEditor {
    pub fn new(id: Option<String>, scroll: ScrollHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let existing = id.as_ref().and_then(|id| app_state(cx).read(cx).playlists.iter().find(|p| &p.id == id).cloned());
        let name =
            text_input::new_state(window, cx, "Playlist name", existing.as_ref().map(|p| p.name.as_str()).unwrap_or("New Smart Playlist"));
        let rules = existing.as_ref().and_then(|p| p.rules.clone()).unwrap_or(SmartRules {
            match_: SmartMatch::All,
            rules: vec![],
            limit: None,
            sort: Some(SmartSort::Random),
        });
        let limit = text_input::new_state(window, cx, "No limit", &rules.limit.map(|l| (l as i64).to_string()).unwrap_or_default());
        let mut subs = vec![cx.subscribe_in(&name, window, |_, _, _: &InputEvent, _, cx| cx.notify())];
        let mut ui_rules = vec![];
        let list = if rules.rules.is_empty() {
            vec![SmartRule { field: SmartField::Genre, op: SmartOp::Contains, value: "".into(), value2: None }]
        } else {
            rules.rules.clone()
        };
        for r in list {
            let t = type_of(r.field);
            let v = text_input::new_state(window, cx, "", &value_text(t, &r.value));
            let v2 = text_input::new_state(window, cx, "", &r.value2.map(|x| (x as i64).to_string()).unwrap_or_default());
            subs.push(cx.subscribe_in(&v, window, |_, _, _: &InputEvent, _, cx| cx.notify()));
            ui_rules.push(RuleUi { field: r.field, op: r.op, value: v, value2: v2, flag: r.value.as_bool().unwrap_or(true) });
        }
        set_header(None, false, Some(if id.is_some() { "Edit smart playlist".into() } else { "New smart playlist".into() }), None, cx);
        SmartEditor { id, scroll, name, match_: rules.match_, sort: rules.sort, limit, rules: ui_rules, _subs: subs }
    }

    fn add_rule(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let v = text_input::new_state(window, cx, "", "");
        let v2 = text_input::new_state(window, cx, "", "");
        self.rules.push(RuleUi { field: SmartField::Genre, op: SmartOp::Contains, value: v, value2: v2, flag: true });
        cx.notify();
    }

    fn build(&self, cx: &App) -> SmartRules {
        let rules = self
            .rules
            .iter()
            .map(|r| {
                let t = type_of(r.field);
                let txt = text_input::value(&r.value, cx);
                let num = txt.trim().parse::<f64>().unwrap_or(0.);
                let value = match t {
                    FieldType::Text => serde_json::Value::from(txt),
                    FieldType::Bool => serde_json::Value::from(r.flag),
                    FieldType::Duration => serde_json::Value::from(num * 1000.),
                    _ => serde_json::Value::from(num),
                };
                let value2 = (r.op == SmartOp::Between).then(|| text_input::value(&r.value2, cx).trim().parse::<f64>().unwrap_or(0.));
                SmartRule { field: r.field, op: r.op, value, value2 }
            })
            .collect();
        let limit = text_input::value(&self.limit, cx).trim().parse::<f64>().ok().filter(|l| *l > 0.);
        SmartRules { match_: self.match_, rules, limit, sort: self.sort }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let name = text_input::value(&self.name, cx).trim().to_string();
        let name = if name.is_empty() { "Smart Playlist".to_string() } else { name };
        let rules = self.build(cx);
        let id = self.id.clone();
        state::lib_task(
            cx,
            move |l| l.save_smart_playlist(&name, &rules, id.as_deref()),
            |r, cx| match r {
                Ok(id) => {
                    state::toast(cx, "Smart playlist saved", state::ToastKind::Ok);
                    state::navigate(cx, Route::Playlist { id })
                }
                Err(e) => state::toast(cx, e.to_string(), state::ToastKind::Error),
            },
        );
    }
}

/// A dropdown-like button that opens a menu of choices (`<select>`).
fn select_button(id: SharedString, label: String, items: Vec<MenuItem>, t: &Theme) -> impl IntoElement {
    let items = Rc::new(items);
    div()
        .id(id)
        .h(px(36.))
        .flex()
        .items_center()
        .gap(px(6.))
        .pl(px(12.))
        .pr(px(6.))
        .rounded(px(t.r_sm))
        .border_1()
        .border_color(t.border)
        .text_size(px(13.5))
        .text_color(t.fg)
        .cursor_pointer()
        .hover(|s| s.border_color(t.fg_3))
        .child(div().flex_1().whitespace_nowrap().child(label))
        .child(ic(Icon::ArrowDropDown, 20., t.fg_2))
        .on_click(move |e, _, cx| {
            let p = e.position();
            state::show_menu(cx, p, (*items).clone())
        })
}

impl Render for SmartEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let me = cx.entity();
        let name_focused = text_input::is_focused(&self.name, window, cx);
        let head = div()
            .mt(px(4.))
            .mb(px(16.))
            .child(div().text_size(px(11.5)).font_weight(gpui::FontWeight::BOLD).text_color(t.accent).child(if self.id.is_some() {
                "EDIT SMART PLAYLIST"
            } else {
                "NEW SMART PLAYLIST"
            }))
            .child(
                div()
                    .mt(px(6.))
                    .max_w(px(560.))
                    .h(px(44.))
                    .flex()
                    .items_center()
                    .border_b_1()
                    .border_color(if name_focused { t.accent } else { t.border })
                    .text_color(t.fg)
                    .font_weight(gpui::FontWeight::BOLD)
                    .child(text_input::bare(&self.name, 28.)),
            );
        let match_row = div().flex().items_center().gap(px(8.)).mb(px(14.)).child("Match").children(
            [(SmartMatch::All, "All rules"), (SmartMatch::Any, "Any rule")].into_iter().map(|(m, label)| {
                pill(SharedString::from(format!("sm-match-{label}")), label, self.match_ == m, &t).on_click(cx.listener(
                    move |v, _, _, cx| {
                        v.match_ = m;
                        cx.notify();
                    },
                ))
            }),
        );
        let rules = div().flex().flex_col().gap(px(10.)).children(self.rules.iter().enumerate().map(|(i, r)| {
            let ft = type_of(r.field);
            let field_label = FIELDS.iter().find(|f| f.0 == r.field).map(|f| f.1).unwrap_or("Field");
            let op_label = ops(ft).iter().find(|o| o.0 == r.op).map(|o| o.1).unwrap_or(ops(ft)[0].1);
            let field_items: Vec<MenuItem> = FIELDS
                .iter()
                .map(|(f, label, _)| {
                    let (me, f) = (me.clone(), *f);
                    MenuItem::new(*label, move |_, cx| {
                        me.update(cx, |v, cx| {
                            let r = &mut v.rules[i];
                            r.field = f;
                            r.op = ops(type_of(f))[0].0;
                            cx.notify();
                        })
                    })
                    .checked(f == r.field)
                })
                .collect();
            let op_items: Vec<MenuItem> = ops(ft)
                .iter()
                .map(|(o, label)| {
                    let (me, o) = (me.clone(), *o);
                    MenuItem::new(*label, move |_, cx| {
                        me.update(cx, |v, cx| {
                            v.rules[i].op = o;
                            cx.notify();
                        })
                    })
                    .checked(o == r.op)
                })
                .collect();
            let value: AnyElement = match ft {
                FieldType::Bool => {
                    let flag = r.flag;
                    select_button(
                        SharedString::from(format!("sm-bool-{i}")),
                        if flag { "true".into() } else { "false".into() },
                        [true, false]
                            .into_iter()
                            .map(|b| {
                                let me = me.clone();
                                MenuItem::new(if b { "true" } else { "false" }, move |_, cx| {
                                    me.update(cx, |v, cx| {
                                        v.rules[i].flag = b;
                                        cx.notify();
                                    })
                                })
                                .checked(b == flag)
                            })
                            .collect(),
                        &t,
                    )
                    .into_any_element()
                }
                _ => {
                    let focused = text_input::is_focused(&r.value, window, cx);
                    let mut d = div().flex().items_center().gap(px(8.)).child(
                        div().w(px(if ft == FieldType::Text { 220. } else { 100. })).child(text_input::boxed(&r.value, focused, None, &t)),
                    );
                    if r.op == SmartOp::Between {
                        let f2 = text_input::is_focused(&r.value2, window, cx);
                        d = d.child("and").child(div().w(px(100.)).child(text_input::boxed(&r.value2, f2, None, &t)));
                    }
                    if ft == FieldType::Rating {
                        d = d.child(div().text_color(t.fg_2).child("stars"));
                    }
                    d.into_any_element()
                }
            };
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(div().w(px(220.)).child(select_button(
                    SharedString::from(format!("sm-field-{i}")),
                    field_label.into(),
                    field_items,
                    &t,
                )))
                .child(div().w(px(180.)).child(select_button(SharedString::from(format!("sm-op-{i}")), op_label.into(), op_items, &t)))
                .child(value)
                .child(IconButton::new(("sm-del", i), Icon::Close).size(16.).title("Remove rule").on_click(cx.listener(
                    move |v, _, _, cx| {
                        if v.rules.len() > 1 {
                            v.rules.remove(i);
                        }
                        cx.notify();
                    },
                )))
        }));
        let sort_label = match self.sort {
            None | Some(SmartSort::Random) => "Random",
            Some(SmartSort::Title) => "Title",
            Some(SmartSort::Artist) => "Artist",
            Some(SmartSort::AddedAt) => "Recently added",
            Some(SmartSort::LastPlayed) => "Recently played",
            Some(SmartSort::PlayCount) => "Most played",
            Some(SmartSort::Rating) => "Highest rated",
            Some(SmartSort::LikedAt) => "Recently liked",
        };
        let sort_items: Vec<MenuItem> = [
            (SmartSort::Random, "Random"),
            (SmartSort::Title, "Title"),
            (SmartSort::Artist, "Artist"),
            (SmartSort::AddedAt, "Recently added"),
            (SmartSort::LastPlayed, "Recently played"),
            (SmartSort::PlayCount, "Most played"),
            (SmartSort::Rating, "Highest rated"),
            (SmartSort::LikedAt, "Recently liked"),
        ]
        .into_iter()
        .map(|(s, label)| {
            let me = me.clone();
            MenuItem::new(label, move |_, cx| {
                me.update(cx, |v, cx| {
                    v.sort = Some(s);
                    cx.notify();
                })
            })
            .checked(self.sort == Some(s))
        })
        .collect();
        let limit_focused = text_input::is_focused(&self.limit, window, cx);
        let card = div()
            .rounded(px(t.r_md))
            .px(px(20.))
            .py(px(18.))
            .mb(px(14.))
            .bg(t.panel_2)
            .child(match_row)
            .child(rules)
            .child(
                div()
                    .mt(px(12.))
                    .child(button("sm-add", "Add rule").small().icon(Icon::Plus).on_click(cx.listener(|v, _, w, cx| v.add_rule(w, cx)))),
            )
            .child(
                div()
                    .mt(px(18.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child("Order by")
                    .child(div().w(px(180.)).child(select_button("sm-sort".into(), sort_label.into(), sort_items, &t)))
                    .child("Limit to")
                    .child(div().w(px(100.)).child(text_input::boxed(&self.limit, limit_focused, None, &t)))
                    .child(div().text_color(t.fg_2).child("songs")),
            );
        let actions = div()
            .flex()
            .gap(px(8.))
            .child(button("sm-save", "Save").primary().icon(Icon::Check).on_click(cx.listener(|v, _, _, cx| v.save(cx))))
            .child(button("sm-cancel", "Cancel").ghost().on_click(|_, _, cx| app_state(cx).update(cx, |s, cx| s.go_back(cx))));
        frame("smart", &self.scroll, vec![head.into_any_element(), card.into_any_element(), actions.into_any_element()], cx)
    }
}
