//! Album tiles: the virtualized grid (port of `components/AlbumGrid.tsx`; pages of 120 fetched as
//! they scroll into view, skeleton tiles until they arrive), the tile itself with its menu, and
//! the Albums / Recently added views (`views/library/Albums.tsx`).

use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};

use gpui::{
    AnyElement, App, AppContext, Context, Entity, InteractiveElement, IntoElement, MouseButton, ParentElement, Render, ScrollHandle,
    SharedString, StatefulInteractiveElement, Styled, Subscription, Window, div, prelude::FluentBuilder, px,
};
use valence_core::model::{AlbumRow, TrackQuery};

use crate::ui::truncated;
use crate::{
    backend::{AlbumQuery, AlbumSort, LikeTarget, PlayerCommand, QueueSource, SourceKind},
    format,
    state::{self, ArtView, MenuItem, Route, album_route, app_state, backend, cmd, playback},
    theme::{Theme, theme},
    ui::{Artwork, Icon, button, heart, ic, pill, scroll, view_head},
    views::{frame, songs::library_empty},
};

const GAP: f32 = 16.;
const PAGE: usize = 120;

pub fn tile_min(size: &str) -> f32 {
    match size {
        "small" => 140.,
        "large" => 220.,
        _ => 176.,
    }
}

fn album_src(a: &AlbumRow) -> QueueSource {
    QueueSource::new(SourceKind::Album, Some(a.id.to_string()), a.title.clone())
}

pub fn play_album(cx: &mut App, a: &AlbumRow, shuffle: bool) {
    state::play_query(cx, TrackQuery { album_id: Some(a.id), ..Default::default() }, None, Some(album_src(a)), shuffle)
}

/// Album ids → track ids, then `f`.
fn with_ids(cx: &mut App, album: i64, f: impl FnOnce(Vec<i64>, &mut App) + 'static) {
    state::lib_task(cx, move |l| l.track_ids(&TrackQuery { album_id: Some(album), ..Default::default() }), f)
}

pub fn album_menu(a: &AlbumRow) -> Vec<MenuItem> {
    let a = Rc::new(a.clone());
    let id = a.id;
    let mut v = vec![];
    {
        let a = a.clone();
        v.push(MenuItem::new("Play", move |_, cx| play_album(cx, &a, false)).icon(Icon::Play));
    }
    {
        let a = a.clone();
        v.push(MenuItem::new("Shuffle", move |_, cx| play_album(cx, &a, true)).icon(Icon::Shuffle));
    }
    v.push(MenuItem::new("Play next", move |_, cx| with_ids(cx, id, |ids, cx| state::play_next(cx, ids))).icon(Icon::Queue));
    v.push(MenuItem::new("Add to queue", move |_, cx| with_ids(cx, id, |ids, cx| state::add_to_queue(cx, ids))));
    v.push(MenuItem::separator());
    let liked = a.liked;
    v.push(
        MenuItem::new(if liked { "Remove from Favorites" } else { "Add to Favorites" }, move |_, cx| {
            state::set_liked(cx, LikeTarget::Albums(vec![id]), !liked)
        })
        .icon(Icon::Heart),
    );
    v.push(
        MenuItem::submenu(
            "Add to playlist",
            vec![
                MenuItem::new("Choose…", move |_, cx| {
                    with_ids(cx, id, |ids, cx| {
                        let item = state::playlist_submenu(cx, Rc::new(ids));
                        let pos = cx.active_window().and_then(|w| w.update(cx, |_, w, _| w.mouse_position()).ok()).unwrap_or_default();
                        state::show_menu(cx, pos, item.submenu)
                    })
                })
                .icon(Icon::Playlist),
            ],
        )
        .icon(Icon::Playlist),
    );
    v.push(MenuItem::separator());
    {
        let a = a.clone();
        v.push(
            MenuItem::new("View artwork", move |_, cx| {
                state::open_art(
                    cx,
                    ArtView { hash: a.art_hash.clone(), album_id: Some(a.id), title: a.title.clone(), sub: a.album_artist.clone() },
                )
            })
            .icon(Icon::ZoomIn),
        );
    }
    v.push(MenuItem::new("Get Info", move |_, cx| with_ids(cx, id, |ids, cx| state::open_get_info(cx, ids))).icon(Icon::Info));
    let artist = a.album_artist.clone();
    v.push(MenuItem::new("Go to artist", move |_, cx| state::navigate(cx, Route::Artist { artist: artist.clone() })).icon(Icon::Artists));
    v
}

/// One outlined tile (`.tile`): art with the hover play badge and heart, title, subtitle.
pub fn album_tile(id: impl Into<SharedString>, a: &AlbumRow, sub: Option<String>, width: Option<f32>, cx: &mut App) -> AnyElement {
    let t = theme(cx);
    let pb = playback(cx).read(cx);
    let is_cur = pb.state.current.as_ref().and_then(|c| c.album_key.clone()) == Some(format!("a{}", a.id));
    let playing = is_cur && pb.state.playing;
    let group: SharedString = "tile".into();
    let (a1, a2, a3) = (a.clone(), a.clone(), a.clone());
    let id: SharedString = id.into();
    div()
        .id(id.clone())
        .group(group.clone())
        .when_some(width, |d, w| d.w(px(w)).flex_none())
        .min_w_0()
        .overflow_hidden()
        .rounded(px(t.r_md))
        .border_1()
        .border_color(if is_cur { t.accent } else { t.border })
        .cursor_pointer()
        .hover(|s| s.bg(t.surface_2).border_color(if is_cur { t.accent } else { t.fg_3 }))
        .child(
            div()
                .relative()
                .w_full()
                .rounded_t(px(t.r_md - 1.))
                .overflow_hidden()
                .child(Artwork::new(a.art_hash.as_deref(), 300, a.title.clone()).full())
                .child(
                    div()
                        .absolute()
                        .top(px(6.))
                        .right(px(6.))
                        .when(!a.liked, |d| d.opacity(0.).group_hover(group.clone(), |s| s.opacity(1.)))
                        .child(
                            heart((id.clone(), 1usize), LikeTarget::Albums(vec![a.id]), a.liked, 15., cx)
                                .bg(gpui::hsla(0., 0., 0., 0.5))
                                .color(gpui::white())
                                .hover_bg(None),
                        ),
                )
                .child(
                    div()
                        .id((id.clone(), 2usize))
                        .absolute()
                        .right(px(8.))
                        .bottom(px(8.))
                        .size(px(36.))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(t.accent)
                        .hover(|s| s.bg(t.accent_hover))
                        .when(!is_cur, |d| d.opacity(0.).group_hover(group.clone(), |s| s.opacity(1.)))
                        .child(ic(if playing { Icon::Pause } else { Icon::Play }, 20., t.accent_fg))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            if is_cur { cmd(cx, PlayerCommand::Toggle) } else { play_album(cx, &a1, false) }
                        }),
                ),
        )
        .child(
            div()
                .mt(px(8.))
                .mx(px(10.))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_size(t.fs(14.5))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(if is_cur { t.accent } else { t.fg })
                .child(truncated(a.title.clone())),
        )
        .child(
            div()
                .mt(px(2.))
                .mx(px(10.))
                .mb(px(10.))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_size(t.fs(13.))
                .text_color(t.fg_2)
                .child(truncated(sub.unwrap_or_else(|| a.album_artist.clone()))),
        )
        .on_click(move |_, _, cx| state::navigate(cx, album_route(a2.id, &a2.hq_rip)))
        .on_mouse_down(MouseButton::Right, move |e, _, cx| {
            cx.stop_propagation();
            state::show_menu(cx, e.position, album_menu(&a3))
        })
        .into_any_element()
}

fn skeleton_tile(w: f32, t: &Theme) -> AnyElement {
    div()
        .w(px(w))
        .flex_none()
        .rounded(px(t.r_md))
        .border_1()
        .border_color(t.border)
        .overflow_hidden()
        .child(crate::ui::art::square(div().w_full().bg(t.surface_2)))
        .child(div().mt(px(12.)).mx(px(10.)).h(px(12.)).w(gpui::relative(0.7)).rounded(px(t.r_xs)).bg(t.surface_2))
        .child(div().mt(px(8.)).mx(px(10.)).mb(px(14.)).h(px(12.)).w(gpui::relative(0.45)).rounded(px(t.r_xs)).bg(t.surface_2))
        .into_any_element()
}

type Subtitle = Rc<dyn Fn(&AlbumRow) -> String>;

pub enum GridSource {
    Rows(Vec<AlbumRow>),
    Query(AlbumQuery),
}

/// The virtualized album grid; one child of its view's scroll container.
pub struct AlbumGrid {
    scroll: ScrollHandle,
    child_index: usize,
    source: GridSource,
    subtitle: Option<Subtitle>,
    pages: HashMap<usize, Vec<AlbumRow>>,
    loading: HashSet<usize>,
    total: usize,
    ready: bool,
    generation: u64,
    version_seen: u64,
    width: f32,
    last_pb: (Option<i64>, bool),
    _subs: Vec<Subscription>,
}

impl AlbumGrid {
    pub fn new(scroll: ScrollHandle, child_index: usize, source: GridSource, cx: &mut Context<Self>) -> Self {
        let app = app_state(cx);
        let subs = vec![
            cx.observe(&app, |this, app, cx| {
                let v = app.read(cx).version;
                if v != this.version_seen {
                    this.version_seen = v;
                    this.reload(false, cx);
                }
                cx.notify();
            }),
            cx.observe(&playback(cx), |this, pb, cx| {
                // Redraw for a new current track or play/pause, not for position-only updates.
                let p = pb.read(cx);
                let k = (p.current_track_id(), p.state.playing);
                if k != this.last_pb {
                    this.last_pb = k;
                    cx.notify();
                }
            }),
        ];
        let version_seen = app.read(cx).version;
        let ready = matches!(source, GridSource::Rows(_));
        let mut g = AlbumGrid {
            scroll,
            child_index,
            source,
            subtitle: None,
            pages: HashMap::new(),
            loading: HashSet::new(),
            total: 0,
            ready,
            generation: 0,
            version_seen,
            width: 800.,
            last_pb: (None, false),
            _subs: subs,
        };
        g.reload(true, cx);
        g
    }

    pub fn set_subtitle(&mut self, f: impl Fn(&AlbumRow) -> String + 'static) {
        self.subtitle = Some(Rc::new(f));
    }

    pub fn set_query(&mut self, q: AlbumQuery, cx: &mut Context<Self>) {
        self.source = GridSource::Query(q);
        self.reload(true, cx);
    }

    pub fn set_rows(&mut self, rows: Vec<AlbumRow>, cx: &mut Context<Self>) {
        self.source = GridSource::Rows(rows);
        self.ready = true;
        cx.notify();
    }

    fn reload(&mut self, fresh: bool, cx: &mut Context<Self>) {
        let GridSource::Query(_) = &self.source else { return };
        self.generation += 1;
        self.loading.clear();
        let want: Vec<usize> = if fresh || self.pages.is_empty() { vec![0] } else { self.pages.keys().copied().collect() };
        if fresh {
            self.pages.clear();
            self.ready = false;
        }
        for p in want {
            self.fetch(p, cx);
        }
    }

    fn fetch(&mut self, page: usize, cx: &mut Context<Self>) {
        let GridSource::Query(q) = &self.source else { return };
        let mut q = q.clone();
        q.offset = Some((page * PAGE) as u32);
        q.limit = Some(PAGE as u32);
        self.loading.insert(page);
        let generation = self.generation;
        let lib = backend(cx).lib.clone();
        cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move { lib.albums_page(&q) }).await;
            let _ = this.update(cx, |g, cx| {
                if g.generation != generation {
                    return;
                }
                g.loading.remove(&page);
                g.pages.insert(page, r.rows);
                g.total = r.total as usize;
                g.ready = true;
                cx.notify();
            });
        })
        .detach();
    }

    fn count(&self) -> usize {
        match &self.source {
            GridSource::Rows(r) => r.len(),
            GridSource::Query(_) => self.total,
        }
    }

    fn at(&self, i: usize) -> Option<&AlbumRow> {
        match &self.source {
            GridSource::Rows(r) => r.get(i),
            GridSource::Query(_) => self.pages.get(&(i / PAGE)).and_then(|p| p.get(i % PAGE)),
        }
    }
}

impl Render for AlbumGrid {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let size = app_state(cx).read(cx).setting_str("ui.tileSize", "medium");
        let min = tile_min(&size);
        let w = self.width;
        let cols = (((w + GAP) / (min + GAP)).floor() as usize).max(2);
        let tile = (w - GAP * (cols as f32 - 1.)) / cols as f32;
        let row_h = (tile + 64. + GAP).round();
        let me = cx.entity();
        let probe = gpui::canvas(
            move |b, _, cx| {
                let nw = f32::from(b.size.width);
                me.update(cx, |g, cx| {
                    if (g.width - nw).abs() > 0.5 {
                        g.width = nw;
                        cx.notify();
                    }
                })
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        let mut root = div().relative().w_full().child(probe);
        if !self.ready {
            return root.child(div().flex().gap(px(GAP)).children((0..cols).map(|_| skeleton_tile(tile, &t))));
        }
        let count = self.count();
        let rows = count.div_ceil(cols);
        let range = scroll::visible_rows(&self.scroll, self.child_index, rows, row_h, 3);
        if let GridSource::Query(_) = self.source {
            let (from, to) = (range.start * cols, (range.end + 4) * cols);
            for p in from / PAGE..=(to / PAGE) {
                if p * PAGE < count && !self.pages.contains_key(&p) && !self.loading.contains(&p) {
                    self.fetch(p, cx);
                }
            }
        }
        let mut body = div().relative().w_full().h(px(rows as f32 * row_h));
        for r in range {
            let mut row = div().absolute().top(px(r as f32 * row_h)).left_0().right_0().flex().gap(px(GAP));
            for k in 0..cols.min(count - r * cols) {
                let i = r * cols + k;
                row = row.child(match self.at(i).cloned() {
                    Some(a) => {
                        let sub = self.subtitle.as_ref().map(|f| f(&a));
                        album_tile(SharedString::from(format!("tile-{}", a.id)), &a, sub, Some(tile), cx)
                    }
                    None => skeleton_tile(tile, &t),
                });
            }
            body = body.child(row);
        }
        root = root.child(body);
        root
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    All,
    Recent,
}

pub struct AlbumsView {
    kind: Kind,
    scroll: ScrollHandle,
    grid: Entity<AlbumGrid>,
    liked: bool,
}

pub fn album_sort(s: &str) -> AlbumSort {
    match s {
        "title" => AlbumSort::Title,
        "year" => AlbumSort::Year,
        "added" => AlbumSort::Added,
        "likedAt" => AlbumSort::LikedAt,
        _ => AlbumSort::Artist,
    }
}

fn query_for(kind: Kind, sort: &str, liked: bool) -> AlbumQuery {
    match kind {
        Kind::Recent => AlbumQuery { sort: Some(AlbumSort::Added), ..Default::default() },
        Kind::All => AlbumQuery { sort: Some(album_sort(sort)), liked: liked.then_some(true), ..Default::default() },
    }
}

fn subtitle_for(sort: &str) -> impl Fn(&AlbumRow) -> String + 'static {
    let by_year = sort == "year";
    move |a: &AlbumRow| {
        if by_year {
            [a.year.map(|y| y.to_string()), Some(a.album_artist.clone())]
                .into_iter()
                .flatten()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" · ")
        } else {
            a.album_artist.clone()
        }
    }
}

impl AlbumsView {
    pub fn new(scroll: ScrollHandle, kind: Kind, cx: &mut Context<Self>) -> Self {
        let app = app_state(cx);
        let sort = app.read(cx).albums_sort.clone();
        let q = query_for(kind, &sort, false);
        let s2 = scroll.clone();
        let grid = cx.new(|cx| {
            let mut g = AlbumGrid::new(s2, 2, GridSource::Query(q), cx);
            g.set_subtitle(subtitle_for(&sort));
            g
        });
        cx.observe(&app, |_, _, cx| cx.notify()).detach();
        AlbumsView { kind, scroll, grid, liked: false }
    }

    fn set(&mut self, sort: Option<String>, liked: Option<bool>, cx: &mut Context<Self>) {
        let app = app_state(cx);
        let sort = sort.unwrap_or_else(|| app.read(cx).albums_sort.clone());
        if let Some(l) = liked {
            self.liked = l;
        }
        app.update(cx, |s, _| {
            s.albums_sort = sort.clone();
            s.save_ui();
        });
        let q = query_for(self.kind, &sort, self.liked);
        self.grid.update(cx, |g, cx| {
            g.set_subtitle(subtitle_for(&sort));
            g.set_query(q, cx)
        });
        cx.notify();
    }
}

impl Render for AlbumsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let app = app_state(cx).read(cx);
        if app.stats.as_ref().is_some_and(|s| s.tracks == 0) {
            return frame("albums", &self.scroll, vec![library_empty(cx)], cx);
        }
        if self.kind == Kind::Recent {
            let head = view_head(
                "Recently added",
                Some("Newest imports first".into()),
                vec![
                    button("recent-play", "Play")
                        .primary()
                        .icon(Icon::Play)
                        .on_click(|_, _, cx| {
                            state::play_query(
                                cx,
                                TrackQuery { recently_added: Some(true), ..Default::default() },
                                None,
                                Some(QueueSource::new(SourceKind::Library, None, "Recently added")),
                                false,
                            )
                        })
                        .into_any_element(),
                ],
                &t,
            );
            return frame("recent", &self.scroll, vec![head.into_any_element(), self.grid.clone().into_any_element()], cx);
        }
        let sort = app.albums_sort.clone();
        let size = app.setting_str("ui.tileSize", "medium");
        let sub = app.stats.as_ref().map(|s| format::plural(s.albums as u64, "album").into());
        let liked = self.liked;
        let head = div()
            .child(view_head(
                "Albums",
                sub,
                vec![
                    button("albums-shuffle", "Shuffle all")
                        .icon(Icon::Shuffle)
                        .on_click(|_, _, cx| {
                            state::play_query(
                                cx,
                                TrackQuery::default(),
                                None,
                                Some(QueueSource::new(SourceKind::Library, None, "Library")),
                                true,
                            )
                        })
                        .into_any_element(),
                ],
                &t,
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap(px(8.))
                    .mt(px(-6.))
                    .mb(px(22.))
                    .child(
                        pill(
                            "al-fav",
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(ic(if liked { Icon::Heart } else { Icon::HeartOutline }, 13., if liked { t.accent } else { t.fg_2 }))
                                .child("Favorites"),
                            liked,
                            &t,
                        )
                        .on_click(cx.listener(move |v, _, _, cx| v.set(None, Some(!liked), cx))),
                    )
                    .child(div().w(px(1.)).h(px(20.)).mx(px(4.)).bg(t.sep))
                    .children([("artist", "Artist"), ("title", "Title"), ("year", "Year"), ("added", "Recently added")].into_iter().map(
                        |(v, label)| {
                            pill(SharedString::from(format!("al-sort-{v}")), label, sort == v, &t)
                                .on_click(cx.listener(move |view, _, _, cx| view.set(Some(v.to_string()), None, cx)))
                        },
                    ))
                    .child(div().flex_1())
                    .child(div().flex().gap(px(8.)).children([("small", 12.), ("medium", 15.), ("large", 18.)].into_iter().map(
                        |(v, s)| {
                            let on = size == v;
                            pill(SharedString::from(format!("al-size-{v}")), ic(Icon::Grid, s, if on { t.accent } else { t.fg_2 }), on, &t)
                                .w(px(s + 28.))
                                .justify_center()
                                .on_click(move |_, _, cx| app_state(cx).update(cx, |st, cx| st.set_setting("ui.tileSize", v.into(), cx)))
                        },
                    ))),
            );
        frame("albums", &self.scroll, vec![head.into_any_element(), self.grid.clone().into_any_element()], cx)
    }
}
