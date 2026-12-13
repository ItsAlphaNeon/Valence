//! The virtualized track list (port of `components/TrackTable.tsx`). Either fixed `rows` (album,
//! playlist) or a paged query (Songs: 50k+ rows fetched 300 at a time as they scroll into view).
//! Sortable columns, multi-select (click / Ctrl / Shift, Ctrl+A, arrows), double-click or Enter to
//! play, context menus, drag to a playlist in the sidebar, disc headers on multi-disc albums, and
//! a header that sticks under the main panel's title bar.
//!
//! The table is rendered as one child of its view's scroll container; it reads the container's
//! [`ScrollHandle`] to render only the rows on screen.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    rc::Rc,
};

use gpui::{
    AnyElement, App, AppContext, ClickEvent, Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement, KeyBinding,
    MouseButton, ParentElement, Render, ScrollHandle, SharedString, StatefulInteractiveElement, Styled, Subscription, Window, actions, div,
    prelude::FluentBuilder, px,
};
use valence_core::model::{LyricsKind, SortDir, TrackQuery, TrackRow, TrackSort, TrackSortKey};

use crate::{
    backend::{LikeTarget, PlayerCommand, PlaylistKind, QueueSource},
    format,
    state::{self, ArtView, MenuItem, Route, album_route, app_state, backend, cmd, playback},
    theme::{Theme, theme},
    ui::{Artwork, Icon, IconButton, heart, ic, scroll, spinner, stars, truncated},
    views::DraggedTracks,
};

actions!(track_table, [SelectAll, PlaySelection, SelectUp, SelectDown, InfoSelection]);

pub fn bind_keys(cx: &mut App) {
    let ctx = Some("TrackTable");
    cx.bind_keys([
        KeyBinding::new("ctrl-a", SelectAll, ctx),
        KeyBinding::new("enter", PlaySelection, ctx),
        KeyBinding::new("up", SelectUp, ctx),
        KeyBinding::new("down", SelectDown, ctx),
        KeyBinding::new("ctrl-i", InfoSelection, ctx),
    ]);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)] // every column the web build had
pub enum Col {
    Index,
    Title,
    Artist,
    Album,
    AlbumArtist,
    Time,
    Genre,
    Year,
    Rating,
    Plays,
    Added,
    LastPlayed,
    Quality,
    Game,
    Composer,
    Heart,
    LikedAt,
}

#[derive(Clone, Copy)]
enum W {
    Px(f32),
    Fr(f32, f32),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Align {
    Left,
    Right,
    Center,
}

fn spec(c: Col) -> (&'static str, W, Align, Option<TrackSortKey>) {
    use Col::*;
    match c {
        Index => ("#", W::Px(40.), Align::Right, Some(TrackSortKey::TrackNo)),
        Heart => ("", W::Px(40.), Align::Center, Some(TrackSortKey::LikedAt)),
        Title => ("Title", W::Fr(180., 3.), Align::Left, Some(TrackSortKey::Title)),
        Artist => ("Artist", W::Fr(120., 2.), Align::Left, Some(TrackSortKey::Artist)),
        Album => ("Album", W::Fr(120., 2.), Align::Left, Some(TrackSortKey::Album)),
        AlbumArtist => ("Album Artist", W::Fr(120., 1.5), Align::Left, Some(TrackSortKey::AlbumArtist)),
        Time => ("Time", W::Px(64.), Align::Right, Some(TrackSortKey::DurationMs)),
        Genre => ("Genre", W::Fr(90., 1.), Align::Left, Some(TrackSortKey::Genre)),
        Game => ("Game", W::Fr(120., 2.), Align::Left, None),
        Composer => ("Composer", W::Fr(110., 1.5), Align::Left, Some(TrackSortKey::Composer)),
        Year => ("Year", W::Px(56.), Align::Right, Some(TrackSortKey::Year)),
        Rating => ("Rating", W::Px(86.), Align::Left, Some(TrackSortKey::Rating)),
        Plays => ("Plays", W::Px(56.), Align::Right, Some(TrackSortKey::PlayCount)),
        Added => ("Added", W::Px(96.), Align::Left, Some(TrackSortKey::AddedAt)),
        LikedAt => ("Added to Favorites", W::Px(136.), Align::Left, Some(TrackSortKey::LikedAt)),
        LastPlayed => ("Last Played", W::Px(104.), Align::Left, Some(TrackSortKey::LastPlayed)),
        Quality => ("Format", W::Px(104.), Align::Left, Some(TrackSortKey::Bitrate)),
    }
}

const PAGE: usize = 300;
const GAP: f32 = 16.;
const PAD: f32 = 16.;
/// Header row (36) + its bottom margin (8).
const HEAD_H: f32 = 44.;
const DISC_H: f32 = 40.;

type SortHandler = Rc<dyn Fn(Option<TrackSort>, &mut App)>;

pub enum Source {
    Rows(Rc<Vec<TrackRow>>),
    Query(TrackQuery),
}

#[derive(Clone, Copy)]
enum Entry {
    Disc(u32),
    Row(usize),
}

pub struct TrackTable {
    scroll: ScrollHandle,
    /// Index of this table among its scroll container's children.
    child_index: usize,
    source: Source,
    columns: Vec<Col>,
    queue_source: QueueSource,
    pub sort: Option<TrackSort>,
    on_sort: Option<SortHandler>,
    playlist_id: Option<String>,
    disc_headers: bool,
    show_art: bool,
    empty_text: SharedString,
    pages: HashMap<usize, Vec<TrackRow>>,
    loading: HashSet<usize>,
    total: usize,
    loaded_once: bool,
    generation: u64,
    version_seen: u64,
    sel: BTreeSet<usize>,
    anchor: Option<usize>,
    focus: FocusHandle,
    width: f32,
    display: Option<Vec<Entry>>,
    last_pb: (Option<i64>, bool),
    hover: Option<usize>,
    _subs: Vec<Subscription>,
}

pub struct TableOpts {
    pub columns: Vec<Col>,
    pub source: QueueSource,
    pub show_art: bool,
    pub disc_headers: bool,
    pub playlist_id: Option<String>,
    pub empty_text: &'static str,
    pub child_index: usize,
}

impl TrackTable {
    pub fn new(scroll: ScrollHandle, src: Source, o: TableOpts, cx: &mut Context<Self>) -> Self {
        let app = app_state(cx);
        let version = app.read(cx).version;
        let subs = vec![
            cx.observe(&app, |this, app, cx| {
                let v = app.read(cx).version;
                if v != this.version_seen {
                    this.version_seen = v;
                    if matches!(this.source, Source::Query(_)) {
                        this.reload(false, cx);
                    }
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
        let mut t = TrackTable {
            scroll,
            child_index: o.child_index,
            source: src,
            columns: o.columns,
            queue_source: o.source,
            sort: None,
            on_sort: None,
            playlist_id: o.playlist_id,
            disc_headers: o.disc_headers,
            show_art: o.show_art,
            empty_text: o.empty_text.into(),
            pages: HashMap::new(),
            loading: HashSet::new(),
            total: 0,
            loaded_once: false,
            generation: 0,
            version_seen: version,
            sel: BTreeSet::new(),
            anchor: None,
            focus: cx.focus_handle(),
            width: 900.,
            display: None,
            last_pb: (None, false),
            hover: None,
            _subs: subs,
        };
        t.rebuild_display();
        if matches!(t.source, Source::Query(_)) {
            t.reload(true, cx);
        } else {
            t.loaded_once = true;
        }
        t
    }

    pub fn set_on_sort(&mut self, f: impl Fn(Option<TrackSort>, &mut App) + 'static) {
        self.on_sort = Some(Rc::new(f));
    }

    pub fn set_rows(&mut self, rows: Vec<TrackRow>, cx: &mut Context<Self>) {
        let same_set =
            matches!(&self.source, Source::Rows(r) if r.len() == rows.len() && r.first().map(|x| x.id) == rows.first().map(|x| x.id));
        if !same_set {
            self.sel.clear();
            self.anchor = None;
        }
        self.source = Source::Rows(Rc::new(rows));
        self.loaded_once = true;
        self.rebuild_display();
        cx.notify();
    }

    pub fn set_query(&mut self, q: TrackQuery, cx: &mut Context<Self>) {
        if matches!(&self.source, Source::Query(old) if *old == q) {
            return;
        }
        self.source = Source::Query(q);
        self.sel.clear();
        self.anchor = None;
        self.reload(true, cx);
    }

    pub fn set_sort(&mut self, sort: Option<TrackSort>, cx: &mut Context<Self>) {
        self.sort = sort;
        if let Source::Query(q) = &self.source {
            let mut q = q.clone();
            q.sort = sort;
            self.set_query(q, cx);
        }
        cx.notify();
    }

    pub fn set_child_index(&mut self, i: usize) {
        self.child_index = i;
    }

    pub fn set_source_title(&mut self, title: String) {
        self.queue_source.title = Some(title);
    }

    pub fn set_columns(&mut self, cols: Vec<Col>, cx: &mut Context<Self>) {
        self.columns = cols;
        cx.notify();
    }

    pub fn total(&self) -> usize {
        match &self.source {
            Source::Rows(r) => r.len(),
            Source::Query(_) => self.total,
        }
    }

    fn rebuild_display(&mut self) {
        self.display = None;
        let Source::Rows(rows) = &self.source else { return };
        if !self.disc_headers {
            return;
        }
        let discs: HashSet<u32> = rows.iter().map(|r| r.disc_no.unwrap_or(1)).collect();
        if discs.len() < 2 {
            return;
        }
        let mut out = vec![];
        let mut last = None;
        for (i, r) in rows.iter().enumerate() {
            let d = r.disc_no.unwrap_or(1);
            if Some(d) != last {
                out.push(Entry::Disc(d));
            }
            last = Some(d);
            out.push(Entry::Row(i));
        }
        self.display = Some(out);
    }

    /// Fresh query: drop pages. Library change: refresh the loaded pages in place (no flash).
    fn reload(&mut self, fresh: bool, cx: &mut Context<Self>) {
        let Source::Query(q) = &self.source else { return };
        let q = q.clone();
        self.generation += 1;
        let generation = self.generation;
        self.loading.clear();
        let want: Vec<usize> = if fresh || self.pages.is_empty() { vec![0] } else { self.pages.keys().copied().collect() };
        if fresh {
            self.pages.clear();
            self.loaded_once = false;
        }
        for p in want {
            self.fetch(q.clone(), p, generation, cx);
        }
    }

    fn fetch(&mut self, q: TrackQuery, page: usize, generation: u64, cx: &mut Context<Self>) {
        self.loading.insert(page);
        let lib = backend(cx).lib.clone();
        cx.spawn(async move |this, cx| {
            let mut q = q;
            q.limit = Some(PAGE as u32);
            q.offset = Some((page * PAGE) as u32);
            let r = cx.background_spawn(async move { lib.tracks(&q) }).await;
            let _ = this.update(cx, |t, cx| {
                if t.generation != generation {
                    return;
                }
                t.loading.remove(&page);
                t.pages.insert(page, r.rows);
                t.total = r.total as usize;
                t.loaded_once = true;
                cx.notify();
            });
        })
        .detach();
    }

    fn ensure(&mut self, start: usize, end: usize, cx: &mut Context<Self>) {
        let Source::Query(q) = &self.source else { return };
        let q = q.clone();
        for p in start / PAGE..=(end / PAGE) {
            if p * PAGE >= self.total.max(1) || self.pages.contains_key(&p) || self.loading.contains(&p) {
                continue;
            }
            self.fetch(q.clone(), p, self.generation, cx);
        }
    }

    pub fn row(&self, i: usize) -> Option<&TrackRow> {
        match &self.source {
            Source::Rows(r) => r.get(i),
            Source::Query(_) => self.pages.get(&(i / PAGE)).and_then(|p| p.get(i % PAGE)),
        }
    }

    fn row_h(&self, cx: &App) -> f32 {
        let compact = theme(cx).compact;
        if self.show_art {
            if compact { 48. } else { 56. }
        } else if compact {
            34.
        } else {
            42.
        }
    }

    /// Track ids for indices (fetching the full id list in query mode when rows aren't loaded).
    fn ids_for(&self, indices: Vec<usize>, cx: &mut Context<Self>, done: impl FnOnce(Vec<i64>, &mut App) + 'static) {
        match &self.source {
            Source::Rows(r) => {
                let ids = indices.iter().filter_map(|i| r.get(*i).map(|t| t.id)).collect();
                done(ids, cx)
            }
            Source::Query(q) => {
                if indices.iter().all(|i| self.row(*i).is_some()) {
                    let ids = indices.iter().filter_map(|i| self.row(*i).map(|t| t.id)).collect();
                    return done(ids, cx);
                }
                let q = q.clone();
                state::lib_task(
                    cx,
                    move |l| l.track_ids(&q),
                    move |all, cx| done(indices.iter().filter_map(|i| all.get(*i).copied()).collect(), cx),
                );
            }
        }
    }

    fn play(&mut self, i: usize, cx: &mut Context<Self>) {
        let src = Some(self.queue_source.clone());
        match &self.source {
            Source::Rows(r) => {
                let ids = r.iter().map(|t| t.id).collect();
                state::play_tracks(cx, ids, i, src)
            }
            Source::Query(q) => {
                let Some(id) = self.row(i).map(|r| r.id) else { return };
                state::play_query(cx, q.clone(), Some(id), src, false)
            }
        }
    }

    fn click_row(&mut self, i: usize, e: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus);
        let m = e.modifiers();
        if e.click_count() >= 2 {
            self.play(i, cx);
            return;
        }
        if m.shift
            && let Some(a) = self.anchor
        {
            let (lo, hi) = (a.min(i), a.max(i));
            if !m.control {
                self.sel.clear();
            }
            self.sel.extend(lo..=hi);
        } else if m.control {
            if !self.sel.remove(&i) {
                self.sel.insert(i);
            }
            self.anchor = Some(i);
        } else {
            self.sel = BTreeSet::from([i]);
            self.anchor = Some(i);
        }
        cx.notify();
    }

    fn open_menu(&mut self, i: usize, pos: gpui::Point<gpui::Pixels>, cx: &mut Context<Self>) {
        if !self.sel.contains(&i) {
            self.sel = BTreeSet::from([i]);
            self.anchor = Some(i);
        }
        let indices: Vec<usize> = self.sel.iter().copied().collect();
        let row = self.row(i).cloned();
        let src = self.queue_source.clone();
        let playlist = self.playlist_id.clone();
        let rows_mode = match &self.source {
            Source::Rows(r) => Some(r.clone()),
            Source::Query(_) => None,
        };
        let me = cx.entity();
        self.ids_for(indices.clone(), cx, move |chosen, cx| {
            let n = chosen.len();
            let ids = Rc::new(chosen);
            let mut items = vec![];
            {
                let (ids, src, me) = (ids.clone(), src.clone(), me.clone());
                items.push(
                    MenuItem::new("Play", move |_, cx| {
                        if n == 1 {
                            me.update(cx, |t, cx| t.play(i, cx));
                        } else {
                            state::play_tracks(cx, (*ids).clone(), 0, Some(src.clone()))
                        }
                    })
                    .icon(Icon::Play),
                );
            }
            {
                let ids = ids.clone();
                items.push(MenuItem::new("Play next", move |_, cx| state::play_next(cx, (*ids).clone())).icon(Icon::Queue));
            }
            {
                let ids = ids.clone();
                items.push(MenuItem::new("Add to queue", move |_, cx| state::add_to_queue(cx, (*ids).clone())));
            }
            items.push(MenuItem::separator());
            let liked = n == 1 && row.as_ref().is_some_and(|r| r.liked);
            {
                let ids = ids.clone();
                items.push(if liked {
                    MenuItem::new("Remove from Favorites", move |_, cx| state::set_liked(cx, LikeTarget::Tracks((*ids).clone()), false))
                        .icon(Icon::Heart)
                } else {
                    MenuItem::new(if n > 1 { format!("Add {n} to Favorites") } else { "Add to Favorites".into() }, move |_, cx| {
                        state::set_liked(cx, LikeTarget::Tracks((*ids).clone()), true)
                    })
                    .icon(Icon::Heart)
                });
            }
            items.push(state::playlist_submenu(cx, ids.clone()));
            let cur_stars = row.as_ref().map(|r| format::stars(r.rating));
            items.push(
                MenuItem::submenu(
                    "Rating",
                    (0..=5u8)
                        .map(|s| {
                            let ids = ids.clone();
                            MenuItem::new(if s == 0 { "None".to_string() } else { "★".repeat(s as usize) }, move |_, cx| {
                                state::set_rating(cx, (*ids).clone(), s)
                            })
                            .checked(n == 1 && cur_stars == Some(s))
                        })
                        .collect(),
                )
                .icon(Icon::Star),
            );
            {
                let ids = ids.clone();
                items.push(
                    MenuItem::new(if n > 1 { format!("Get Info ({n})") } else { "Get Info".into() }, move |_, cx| {
                        state::open_get_info(cx, (*ids).clone())
                    })
                    .icon(Icon::Info),
                );
            }
            items.push(MenuItem::separator());
            if let (Some(r), 1) = (row.clone(), n) {
                if let Some(aid) = r.album_id {
                    let hq = r.hq_rip.clone();
                    items.push(MenuItem::new("Go to album", move |_, cx| state::navigate(cx, album_route(aid, &hq))).icon(Icon::Albums));
                }
                let artist = if r.album_artist.is_empty() { r.artist.clone() } else { r.album_artist.clone() };
                items.push(
                    MenuItem::new("Go to artist", move |_, cx| state::navigate(cx, Route::Artist { artist: artist.clone() }))
                        .icon(Icon::Artists),
                );
                let av = ArtView {
                    hash: r.art_hash.clone(),
                    album_id: r.album_id,
                    title: if r.album.is_empty() { r.title.clone() } else { r.album.clone() },
                    sub: r.album_artist.clone(),
                };
                items.push(MenuItem::new("View artwork", move |_, cx| state::open_art(cx, av.clone())).icon(Icon::ZoomIn));
                let id = r.id;
                items.push(
                    MenuItem::new("Show in File Explorer", move |_, cx| state::lib_task(cx, move |l| l.reveal(id), |_, _| {}))
                        .icon(Icon::Folder),
                );
            }
            let shown = playlist.and_then(|pid| {
                app_state(cx).read(cx).playlists.iter().find(|p| p.id == pid && p.kind != PlaylistKind::Smart).map(|p| p.id.clone())
            });
            if let (Some(pid), Some(rows)) = (shown, rows_mode) {
                items.push(MenuItem::separator());
                let drop: HashSet<usize> = indices.iter().copied().collect();
                items.push(
                    MenuItem::new(
                        if n > 1 { format!("Remove {n} from this playlist") } else { "Remove from this playlist".into() },
                        move |_, cx| {
                            let keep: Vec<i64> = rows.iter().enumerate().filter(|(k, _)| !drop.contains(k)).map(|(_, r)| r.id).collect();
                            let pid = pid.clone();
                            state::lib_task(cx, move |l| l.set_playlist_items(&pid, &keep), |_, _| {});
                        },
                    )
                    .icon(Icon::Trash)
                    .danger(),
                );
            }
            state::show_menu(cx, pos, items);
        });
        cx.notify();
    }

    fn widths(&self) -> Vec<f32> {
        let mut cols: Vec<W> = self.columns.iter().map(|c| spec(*c).1).collect();
        cols.push(W::Px(40.));
        let avail = self.width - 2. * PAD - GAP * (cols.len() as f32 - 1.);
        let fixed: f32 = cols.iter().map(|w| if let W::Px(p) = w { *p } else { 0. }).sum();
        let frs: f32 = cols.iter().map(|w| if let W::Fr(_, f) = w { *f } else { 0. }).sum();
        let mut rest = (avail - fixed).max(0.);
        // Columns whose share is below their minimum take the minimum; the others share the rest.
        let mut out: Vec<Option<f32>> = cols.iter().map(|w| if let W::Px(p) = w { Some(*p) } else { None }).collect();
        let mut frs_left = frs;
        loop {
            let mut changed = false;
            for (i, w) in cols.iter().enumerate() {
                if let (W::Fr(min, f), None) = (w, out[i])
                    && rest * f / frs_left.max(0.001) < *min
                {
                    out[i] = Some(*min);
                    rest -= min;
                    frs_left -= f;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        cols.iter()
            .enumerate()
            .map(|(i, w)| out[i].unwrap_or_else(|| if let W::Fr(_, f) = w { rest.max(0.) * f / frs_left.max(0.001) } else { 0. }))
            .collect()
    }

    fn render_head(&self, widths: &[f32], stuck: bool, t: &Theme) -> gpui::Div {
        let sort = self.sort;
        let sortable = self.on_sort.is_some();
        div()
            .flex()
            .items_center()
            .gap(px(GAP))
            .px(px(PAD))
            .h(px(36.))
            .border_b_1()
            .border_color(t.sep)
            .when(stuck, |d| d.bg(t.panel_2))
            .children(self.columns.iter().enumerate().map(|(i, c)| {
                let (label, _, align, key) = spec(*c);
                let active = key.is_some() && sort.map(|s| Some(s.key)) == Some(key);
                let can = sortable && key.is_some();
                let f = self.on_sort.clone();
                div()
                    .id(("tt-h", i))
                    .w(px(widths[i]))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .when(align == Align::Right, |d| d.justify_end())
                    .when(align == Align::Center, |d| d.justify_center())
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(13.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(if active { t.fg } else { t.fg_2 })
                    .when(can, |d| d.cursor_pointer().hover(|s| s.text_color(t.fg)))
                    .child(label)
                    .when(active, |d| {
                        let asc = sort.is_some_and(|s| s.dir == SortDir::Asc);
                        d.child(ic(Icon::ChevronDown, 14., t.fg).with_transformation(gpui::Transformation::rotate(gpui::Radians(if asc {
                            std::f32::consts::PI
                        } else {
                            0.
                        }))))
                    })
                    .when_some(f.filter(|_| can), |d, f| {
                        d.on_click(move |_, _, cx| {
                            let key = key.unwrap_or(TrackSortKey::Title);
                            let next = if active && sort.is_some_and(|s| s.dir == SortDir::Asc) {
                                TrackSort { key, dir: SortDir::Desc }
                            } else {
                                TrackSort { key, dir: SortDir::Asc }
                            };
                            f(Some(next), cx)
                        })
                    })
            }))
            .child(div().w(px(40.)).flex_none())
    }

    #[allow(clippy::too_many_arguments)]
    fn render_row(
        &self,
        i: usize,
        r: &TrackRow,
        top: f32,
        row_h: f32,
        widths: &[f32],
        cur: Option<i64>,
        playing: bool,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = theme(cx);
        let is_cur = Some(r.id) == cur;
        let sel = self.sel.contains(&i);
        let hovered = self.hover == Some(i);
        let group: SharedString = "tt-row".into();
        let base_fg = if is_cur { t.accent } else { t.fg_2 };
        let title_fg = if is_cur { t.accent } else { t.fg };
        let num = if self.disc_headers { r.track_no.map(|n| n as usize).unwrap_or(i + 1) } else { i + 1 };
        let sub_artist = self.show_art && !self.columns.contains(&Col::Artist);
        let me = cx.entity();
        let cells = self.columns.iter().enumerate().map(|(ci, c)| {
            let (_, _, align, _) = spec(*c);
            let cell = div()
                .w(px(widths[ci]))
                .flex_none()
                .flex()
                .items_center()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .when(align == Align::Right, |d| d.justify_end())
                .when(align == Align::Center, |d| d.justify_center());
            let text = |s: String| truncated(s);
            match c {
                // Rows render their hover-only controls (play, empty heart and stars) only while
                // hovered: far fewer elements per frame on long lists.
                Col::Index if hovered => {
                    let me = me.clone();
                    cell.child(
                        div()
                            .id("tt-play")
                            .size(px(20.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .child(ic(if is_cur && playing { Icon::Pause } else { Icon::Play }, 14., t.fg))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                if is_cur { cmd(cx, PlayerCommand::Toggle) } else { me.update(cx, |tt, cx| tt.play(i, cx)) }
                            }),
                    )
                    .into_any_element()
                }
                Col::Index => cell
                    .text_size(px(15.))
                    .text_color(base_fg)
                    .child(if is_cur && playing {
                        ic(Icon::Volume, 16., t.accent).into_any_element()
                    } else {
                        div().child(num.to_string()).into_any_element()
                    })
                    .into_any_element(),
                Col::Heart if r.liked || hovered => cell
                    .child(heart(("tt-heart", i), LikeTarget::Tracks(vec![r.id]), r.liked, 16., cx).box_size(28.).hover_bg(None))
                    .into_any_element(),
                Col::Heart => cell.into_any_element(),
                Col::Title => {
                    let artist = if r.album_artist.is_empty() { r.artist.clone() } else { r.album_artist.clone() };
                    cell.when(self.show_art, |d| {
                        d.child(
                            div()
                                .mr(px(12.))
                                .flex_none()
                                .child(Artwork::new(r.art_hash.as_deref(), 96, r.album.clone()).size(40.).radius(2.)),
                        )
                    })
                    .child(
                        // flex_1: the column takes its width from the cell rather than from its
                        // content. GPUI 0.2 measures a text once per frame and keeps that size, so
                        // the title only gets its "…" when its first measurement already knows
                        // the width it has.
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .justify_center()
                            .min_w_0()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .min_w_0()
                                    .text_size(t.fs(15.))
                                    .text_color(title_fg)
                                    .child(text(r.title.clone()))
                                    .when(r.lyrics_kind == LyricsKind::Synced, |d| {
                                        d.child(
                                            div()
                                                .flex_none()
                                                .text_size(px(9.))
                                                .font_weight(gpui::FontWeight::BOLD)
                                                .px(px(4.))
                                                .rounded(px(3.))
                                                .border_1()
                                                .border_color(t.fg_3)
                                                .text_color(t.fg_3)
                                                .child("LRC"),
                                        )
                                    }),
                            )
                            .when(sub_artist, |d| {
                                d.child(
                                    crate::ui::link(
                                        ("tt-sub", i),
                                        r.artist.clone(),
                                        if is_cur { t.accent } else { t.fg_2 },
                                        t.fg,
                                        move |_, cx| state::navigate(cx, Route::Artist { artist: artist.clone() }),
                                    )
                                    .text_size(t.fs(13.)),
                                )
                            }),
                    )
                    .into_any_element()
                }
                Col::Artist => {
                    let artist = if r.album_artist.is_empty() { r.artist.clone() } else { r.album_artist.clone() };
                    cell.child(crate::ui::link(("tt-artist", i), r.artist.clone(), base_fg, t.fg, move |_, cx| {
                        state::navigate(cx, Route::Artist { artist: artist.clone() })
                    }))
                    .into_any_element()
                }
                Col::Album => {
                    let (aid, hq) = (r.album_id, r.hq_rip.clone());
                    cell.child(crate::ui::link(("tt-album", i), r.album.clone(), base_fg, t.fg, move |_, cx| {
                        if let Some(id) = aid {
                            state::navigate(cx, album_route(id, &hq))
                        }
                    }))
                    .into_any_element()
                }
                Col::AlbumArtist => cell.child(text(r.album_artist.clone())).into_any_element(),
                Col::Time => cell.child(format::duration(r.duration_ms)).into_any_element(),
                Col::Genre => cell.child(text(r.genre.clone().unwrap_or_default())).into_any_element(),
                Col::Game => cell.child(text(r.rip_game.clone().unwrap_or_default())).into_any_element(),
                Col::Composer => cell.child(text(r.composer.clone().unwrap_or_default())).into_any_element(),
                Col::Year => cell.child(r.year.map(|y| y.to_string()).unwrap_or_default()).into_any_element(),
                Col::Rating if r.rating > 0 || hovered || sel => {
                    let id = r.id;
                    cell.child(stars(
                        ("tt-stars", i),
                        r.rating,
                        12.,
                        hovered || sel,
                        Some(Rc::new(move |s, _, cx| state::set_rating(cx, vec![id], s))),
                        &t,
                    ))
                    .into_any_element()
                }
                Col::Rating => cell.into_any_element(),
                Col::Plays => cell.child(if r.play_count > 0 { r.play_count.to_string() } else { String::new() }).into_any_element(),
                Col::Added => cell.child(text(format::relative_time(Some(r.added_at)))).into_any_element(),
                Col::LikedAt => cell.child(text(format::relative_time(r.liked_at))).into_any_element(),
                Col::LastPlayed => cell.child(text(format::relative_time(r.last_played))).into_any_element(),
                Col::Quality => cell.text_color(t.fg_2).child(text(format::quality(r))).into_any_element(),
            }
        });
        let bg = if sel { Some(if focused { t.surface_active } else { t.surface_hover }) } else { None };
        let (me1, me2, me3) = (me.clone(), me.clone(), me.clone());
        let drag_ids: Vec<i64> = if sel { self.sel.iter().filter_map(|k| self.row(*k).map(|r| r.id)).collect() } else { vec![r.id] };
        let drag_label: SharedString = if drag_ids.len() > 1 { format!("{} songs", drag_ids.len()).into() } else { r.title.clone().into() };
        div()
            .id(("tt-row", i))
            .group(group.clone())
            .absolute()
            .top(px(top))
            .left_0()
            .right_0()
            .h(px(row_h))
            .flex()
            .items_center()
            .gap(px(GAP))
            .px(px(PAD))
            .rounded(px(t.r_md))
            .text_size(t.fs(14.))
            .text_color(base_fg)
            .when_some(bg, |d, bg| d.bg(bg))
            .when(!sel, |d| d.hover(|s| s.bg(t.surface_2)))
            .when(is_cur, |d| d.child(div().absolute().top_0().left_0().size_full().rounded(px(t.r_md)).border_1().border_color(t.accent)))
            .children(cells)
            .child(
                div().w(px(40.)).flex_none().flex().justify_center().child(
                    IconButton::new(("tt-more", i), Icon::More)
                        .size(20.)
                        .color(if is_cur { t.accent } else { t.fg })
                        .title("Options")
                        .on_click(move |e, _, cx| me3.update(cx, |tt, cx| tt.open_menu(i, e.position(), cx))),
                ),
            )
            .on_hover(cx.listener(move |tt, h: &bool, _, cx| {
                let next = if *h {
                    Some(i)
                } else if tt.hover == Some(i) {
                    None
                } else {
                    tt.hover
                };
                if next != tt.hover {
                    tt.hover = next;
                    cx.notify();
                }
            }))
            .on_click(move |e, w, cx| me1.update(cx, |tt, cx| tt.click_row(i, e, w, cx)))
            .on_mouse_down(MouseButton::Right, move |e, _, cx| {
                cx.stop_propagation();
                me2.update(cx, |tt, cx| tt.open_menu(i, e.position, cx))
            })
            .on_drag(DraggedTracks { ids: drag_ids, label: drag_label }, |d, _, _, cx| cx.new(|_| d.clone()))
            .into_any_element()
    }
}

impl Focusable for TrackTable {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for TrackTable {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let count = self.total();
        let row_h = self.row_h(cx);
        let widths = self.widths();
        let pb = playback(cx).read(cx);
        let cur = pb.current_track_id();
        let playing = pb.state.playing;
        let focused = self.focus.contains_focused(window, cx);
        let me = cx.entity();
        let width_probe = gpui::canvas(
            move |b, _, cx| {
                let w = f32::from(b.size.width);
                me.update(cx, |tt, cx| {
                    if (tt.width - w).abs() > 0.5 {
                        tt.width = w;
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

        let table_top = scroll::top_of_child(&self.scroll, self.child_index);
        let y = scroll::scroll_y(&self.scroll);
        let stuck = y + t.sticky_top > table_top + 1.;
        let mut root = div()
            .id("tt")
            .key_context("TrackTable")
            .track_focus(&self.focus)
            .relative()
            .mx(px(-8.))
            .child(width_probe)
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| {
                this.sel = (0..this.total()).collect();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &PlaySelection, _, cx| {
                let idx: Vec<usize> = this.sel.iter().copied().collect();
                if idx.len() == 1 {
                    this.play(idx[0], cx)
                } else if !idx.is_empty() {
                    let src = this.queue_source.clone();
                    this.ids_for(idx, cx, move |ids, cx| state::play_tracks(cx, ids, 0, Some(src)))
                }
            }))
            .on_action(cx.listener(|this, _: &InfoSelection, _, cx| {
                let idx: Vec<usize> = this.sel.iter().copied().collect();
                if !idx.is_empty() {
                    this.ids_for(idx, cx, |ids, cx| state::open_get_info(cx, ids))
                }
            }))
            .on_action(cx.listener(|this, _: &SelectUp, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &SelectDown, _, cx| this.step(1, cx)));

        root = root.child(self.render_head(&widths, false, &t).mb(px(8.)));
        if count == 0 {
            if !self.loaded_once {
                return root.child(div().flex().justify_center().py(px(40.)).child(spinner(18., &t)));
            }
            return root.child(div().py(px(40.)).text_center().text_color(t.fg_3).child(self.empty_text.clone()));
        }
        // Visible window.
        let n = self.display.as_ref().map(|d| d.len()).unwrap_or(count);
        let body_top = table_top + HEAD_H;
        let vh = scroll::viewport_h(&self.scroll).max(900.);
        let (start, end) = if self.display.is_some() {
            (0, n)
        } else {
            let s = ((y - body_top).max(0.) / row_h).floor() as usize;
            let e = ((y + vh - body_top).max(0.) / row_h).ceil() as usize + 4;
            (s.saturating_sub(4).min(n), e.min(n))
        };
        self.ensure(start, end, cx);
        let mut body = div().relative().w_full();
        let total_h;
        if let Some(display) = self.display.clone() {
            let mut top = 0.;
            for e in display {
                match e {
                    Entry::Disc(d) => {
                        body = body.child(
                            div()
                                .absolute()
                                .top(px(top))
                                .left_0()
                                .right_0()
                                .h(px(DISC_H))
                                .flex()
                                .items_end()
                                .gap(px(8.))
                                .px(px(16.))
                                .pb(px(8.))
                                .text_size(px(13.))
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(t.accent)
                                .child(ic(Icon::Disc, 14., t.accent))
                                .child(format!("DISC {d}")),
                        );
                        top += DISC_H;
                    }
                    Entry::Row(i) => {
                        if let Some(r) = self.row(i).cloned() {
                            body = body.child(self.render_row(i, &r, top, row_h, &widths, cur, playing, focused, cx));
                        }
                        top += row_h;
                    }
                }
            }
            total_h = top;
        } else {
            for i in start..end {
                let top = i as f32 * row_h;
                match self.row(i).cloned() {
                    Some(r) => body = body.child(self.render_row(i, &r, top, row_h, &widths, cur, playing, focused, cx)),
                    None => {
                        body = body.child(
                            div()
                                .absolute()
                                .top(px(top))
                                .left_0()
                                .right_0()
                                .h(px(row_h))
                                .flex()
                                .items_center()
                                .pl(px(PAD + 40. + GAP))
                                .child(div().h(px(12.)).w(gpui::relative(0.4)).rounded(px(t.r_xs)).bg(t.surface_2)),
                        )
                    }
                }
            }
            total_h = count as f32 * row_h;
        }
        root = root.child(body.h(px(total_h)));
        if stuck {
            let at = y + t.sticky_top - table_top;
            root = root.child(div().absolute().left_0().right_0().top(px(at)).child(self.render_head(&widths, true, &t)));
        }
        root
    }
}

impl TrackTable {
    fn step(&mut self, dir: i32, cx: &mut Context<Self>) {
        let n = self.total();
        if n == 0 {
            return;
        }
        let cur = self.anchor.map(|a| a as i32).unwrap_or(-1);
        let next = (cur + dir).clamp(0, n as i32 - 1) as usize;
        self.sel = BTreeSet::from([next]);
        self.anchor = Some(next);
        let row_h = self.row_h(cx);
        let top = scroll::top_of_child(&self.scroll, self.child_index) + HEAD_H + next as f32 * row_h;
        let y = scroll::scroll_y(&self.scroll);
        let vh = scroll::viewport_h(&self.scroll);
        let sticky = theme(cx).sticky_top + 36.;
        if top - sticky < y {
            scroll::set_scroll_y(&self.scroll, top - sticky);
        } else if top + row_h > y + vh {
            scroll::set_scroll_y(&self.scroll, top + row_h - vh);
        }
        cx.notify();
    }
}

/// Builds a table entity for a view.
pub fn table(scroll: &ScrollHandle, src: Source, o: TableOpts, cx: &mut App) -> Entity<TrackTable> {
    let s = scroll.clone();
    cx.new(|cx| TrackTable::new(s, src, o, cx))
}

pub fn opts(columns: &[Col], source: QueueSource, child_index: usize) -> TableOpts {
    TableOpts {
        columns: columns.to_vec(),
        source,
        show_art: false,
        disc_headers: false,
        playlist_id: None,
        empty_text: "No songs",
        child_index,
    }
}
