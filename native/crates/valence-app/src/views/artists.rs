//! Artists, an artist's page, Genres and a genre's page (port of `views/library/Artists.tsx`).

use std::rc::Rc;

use gpui::{
    AnyElement, App, AppContext, Context, Entity, InteractiveElement, IntoElement, MouseButton, ParentElement, Render, ScrollHandle,
    SharedString, StatefulInteractiveElement, Styled, Subscription, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::input::{InputEvent, InputState};
use valence_core::model::{AlbumRow, ArtistRow, GenreRow, LibraryCollection, SortDir, TrackQuery, TrackRow, TrackSort, TrackSortKey};

use crate::ui::truncated;
use crate::{
    backend::{AlbumQuery, LikeTarget, QueueSource, SourceKind},
    format,
    state::{self, MenuItem, Route, app_state, backend},
    theme::{Theme, theme},
    ui::{Artwork, Icon, IconButton, empty, heart, ic, pill, play_button, scroll, text_input, view_head},
    views::{
        albums::{AlbumGrid, GridSource, album_tile},
        common::{HeroOpts, action_bar, hero, is_source, loading, set_header, shelf, source_playing},
        frame,
        track_table::{Col, Source, TrackTable, opts, table},
    },
};

fn artist_src(name: &str) -> QueueSource {
    QueueSource::new(SourceKind::Artist, Some(name.to_string()), name.to_string())
}

pub fn play_artist(cx: &mut App, name: &str, shuffle: bool) {
    let q = if shuffle {
        TrackQuery { artist: Some(name.into()), ..Default::default() }
    } else {
        TrackQuery { album_artist: Some(name.into()), ..Default::default() }
    };
    state::play_query(cx, q, None, Some(artist_src(name)), shuffle)
}

pub fn artist_menu(name: &str, liked: bool) -> Vec<MenuItem> {
    let (n1, n2, n3) = (name.to_string(), name.to_string(), name.to_string());
    vec![
        MenuItem::new("Play", move |_, cx| play_artist(cx, &n1, false)).icon(Icon::Play),
        MenuItem::new("Shuffle", move |_, cx| play_artist(cx, &n2, true)).icon(Icon::Shuffle),
        MenuItem::separator(),
        MenuItem::new(if liked { "Remove from Favorites" } else { "Add to Favorites" }, move |_, cx| {
            state::set_liked(cx, LikeTarget::Artists(vec![n3.clone()]), !liked)
        })
        .icon(Icon::Heart),
    ]
}

/// `.artist-tile`: an outlined card with a round picture and the small play button.
pub fn artist_tile(a: &ArtistRow, sub: String, width: Option<f32>, cx: &App) -> AnyElement {
    let t = theme(cx);
    let (cur, playing) = source_playing(cx, is_source(SourceKind::Artist, &a.name));
    let group: SharedString = "artist-tile".into();
    let (n1, n2, n3, liked) = (a.name.clone(), a.name.clone(), a.name.clone(), a.liked);
    let inner = width.map(|w| w - 24.);
    div()
        .id(SharedString::from(format!("artist-{}", a.name)))
        .group(group.clone())
        .when_some(width, |d, w| d.w(px(w)).flex_none())
        .min_w_0()
        .pt(px(12.))
        .px(px(12.))
        .pb(px(10.))
        .rounded(px(t.r_md))
        .border_1()
        .border_color(t.border)
        .cursor_pointer()
        .hover(|s| s.bg(t.surface_2).border_color(t.fg_3))
        .child(
            div()
                .relative()
                .w_full()
                .child(match inner {
                    Some(s) => Artwork::new(a.art_hash.as_deref(), 300, a.name.clone()).size(s).radius(s / 2.),
                    None => Artwork::new(a.art_hash.as_deref(), 300, a.name.clone()).full().radius(84.),
                })
                .child(
                    div()
                        .absolute()
                        .right(px(4.))
                        .bottom(px(4.))
                        .when(!cur, |d| d.opacity(0.).group_hover(group.clone(), |s| s.opacity(1.)))
                        .child(
                            play_button(SharedString::from(format!("artist-play-{}", a.name)))
                                .round(40.)
                                .state(cur, playing)
                                .title(format!("Play {}", a.name))
                                .on_click(move |_, _, cx| play_artist(cx, &n1, false)),
                        ),
                ),
        )
        .child(
            div()
                .mt(px(8.))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_size(t.fs(14.5))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(t.fg)
                .child(truncated(a.name.clone())),
        )
        .child(div().mt(px(2.)).overflow_hidden().whitespace_nowrap().text_size(t.fs(13.)).text_color(t.fg_2).child(truncated(sub)))
        .on_click(move |_, _, cx| state::navigate(cx, Route::Artist { artist: n2.clone() }))
        .on_mouse_down(MouseButton::Right, move |e, _, cx| {
            cx.stop_propagation();
            state::show_menu(cx, e.position, artist_menu(&n3, liked))
        })
        .into_any_element()
}

// ---- Artists ----

pub struct ArtistsView {
    scroll: ScrollHandle,
    data: Option<Vec<ArtistRow>>,
    filter: Entity<InputState>,
    only_liked: bool,
    width: f32,
    _subs: Vec<Subscription>,
}

impl ArtistsView {
    pub fn new(scroll: ScrollHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = text_input::new_state(window, cx, "Filter artists", "");
        let app = app_state(cx);
        let subs = vec![
            cx.subscribe_in(&filter, window, |_, _, _: &InputEvent, _, cx| cx.notify()),
            cx.observe(&app, |this: &mut Self, _, cx| this.load(cx)),
        ];
        let mut v = ArtistsView { scroll, data: None, filter, only_liked: false, width: 800., _subs: subs };
        v.load(cx);
        v
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let lib = backend(cx).lib.clone();
        cx.spawn(async move |this, cx| {
            let d = cx.background_spawn(async move { lib.artists(LibraryCollection::Main) }).await;
            let _ = this.update(cx, |v, cx| {
                if v.data.as_ref() != Some(&d) {
                    v.data = Some(d);
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

impl Render for ArtistsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let f = text_input::value(&self.filter, cx).trim().to_lowercase();
        let focused = text_input::is_focused(&self.filter, window, cx);
        let only = self.only_liked;
        let shown: Vec<ArtistRow> = self
            .data
            .iter()
            .flatten()
            .filter(|a| !only || a.liked)
            .filter(|a| f.is_empty() || a.name.to_lowercase().contains(&f))
            .cloned()
            .collect();
        let head = view_head(
            "Artists",
            self.data.as_ref().map(|d| format::plural(d.len() as u64, "artist").into()),
            vec![
                pill(
                    "ar-fav",
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(ic(if only { Icon::Heart } else { Icon::HeartOutline }, 13., if only { t.accent } else { t.fg_2 }))
                        .child("Favorites"),
                    only,
                    &t,
                )
                .on_click(cx.listener(|v, _, _, cx| {
                    v.only_liked = !v.only_liked;
                    cx.notify();
                }))
                .into_any_element(),
                div().w(px(220.)).child(text_input::filter_box(&self.filter, focused, &t)).into_any_element(),
            ],
            &t,
        );
        let body: AnyElement = if self.data.is_none() {
            loading(&t)
        } else if shown.is_empty() {
            empty(
                Some(Icon::Artists),
                if !f.is_empty() {
                    "No artists match"
                } else if only {
                    "No favorite artists yet"
                } else {
                    "No artists yet"
                },
                None,
                &t,
            )
            .into_any_element()
        } else {
            // Virtualized grid of cards (VirtualGrid: min 176, +51 for the text).
            let w = self.width;
            let cols = (((w + 16.) / (176. + 16.)).floor() as usize).max(2);
            let tile = (w - 16. * (cols as f32 - 1.)) / cols as f32;
            let row_h = (tile - 24. + 12. + 10. + 51. + 16.).round();
            let rows = shown.len().div_ceil(cols);
            let range = scroll::visible_rows(&self.scroll, 2, rows, row_h, 3);
            let me = cx.entity();
            let mut body = div().relative().w_full().h(px(rows as f32 * row_h)).child(
                gpui::canvas(
                    move |b, _, cx| {
                        let nw = f32::from(b.size.width);
                        me.update(cx, |v, cx| {
                            if (v.width - nw).abs() > 0.5 {
                                v.width = nw;
                                cx.notify();
                            }
                        })
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            );
            for r in range {
                body = body.child(
                    div().absolute().top(px(r as f32 * row_h)).left_0().right_0().flex().gap(px(16.)).children(
                        shown[r * cols..((r + 1) * cols).min(shown.len())]
                            .iter()
                            .map(|a| artist_tile(a, format::plural(a.album_count as u64, "album"), Some(tile), cx)),
                    ),
                );
            }
            body.into_any_element()
        };
        frame("artists", &self.scroll, vec![head.into_any_element(), body], cx)
    }
}

// ---- Artist page ----

fn album_kind(a: &AlbumRow) -> &'static str {
    if a.compilation {
        return "compilations";
    }
    let n = a.track_count.max(a.track_total.unwrap_or(0));
    if n <= 6 && a.duration_ms < 30 * 60_000 { "singles" } else { "albums" }
}

pub struct ArtistDetailView {
    artist: String,
    scroll: ScrollHandle,
    albums: Option<Vec<AlbumRow>>,
    tracks: Option<Vec<TrackRow>>,
    me: Option<ArtistRow>,
    kind: &'static str,
    show_all: bool,
    top: Entity<TrackTable>,
    grid: Entity<AlbumGrid>,
}

impl ArtistDetailView {
    pub fn new(artist: String, scroll: ScrollHandle, cx: &mut Context<Self>) -> Self {
        let mut o = opts(&[Col::Index, Col::Title, Col::Heart, Col::Plays, Col::Time], artist_src(&artist), 4);
        o.show_art = true;
        let top = table(&scroll, Source::Rows(Rc::new(vec![])), o, cx);
        let s2 = scroll.clone();
        let grid = cx.new(|cx| {
            let mut g = AlbumGrid::new(s2, 5, GridSource::Rows(vec![]), cx);
            g.set_subtitle(|a| {
                let k = match album_kind(a) {
                    "singles" => {
                        if a.track_count <= 3 {
                            "Single"
                        } else {
                            "EP"
                        }
                    }
                    "compilations" => "Compilation",
                    _ => "Album",
                };
                [a.year.map(|y| y.to_string()), Some(k.to_string())].into_iter().flatten().collect::<Vec<_>>().join(" · ")
            });
            g
        });
        cx.observe(&app_state(cx), |this: &mut Self, _, cx| this.load(cx)).detach();
        let mut v = ArtistDetailView { artist, scroll, albums: None, tracks: None, me: None, kind: "all", show_all: false, top, grid };
        v.load(cx);
        v
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let lib = backend(cx).lib.clone();
        let artist = self.artist.clone();
        cx.spawn(async move |this, cx| {
            let a2 = artist.clone();
            let (albums, tracks, me) = cx
                .background_spawn(async move {
                    let albums = lib.albums(&AlbumQuery {
                        album_artist: Some(a2.clone()),
                        sort: Some(crate::backend::AlbumSort::Year),
                        collection: Some(LibraryCollection::All),
                        ..Default::default()
                    });
                    let tracks = lib
                        .tracks(&TrackQuery {
                            artist: Some(a2.clone()),
                            sort: Some(TrackSort { key: TrackSortKey::PlayCount, dir: SortDir::Desc }),
                            collection: Some(LibraryCollection::All),
                            ..Default::default()
                        })
                        .rows;
                    let me = lib.artists(LibraryCollection::All).into_iter().find(|a| a.name.eq_ignore_ascii_case(&a2));
                    (albums, tracks, me)
                })
                .await;
            let _ = this.update(cx, |v, cx| {
                let art = me
                    .as_ref()
                    .and_then(|m| m.art_hash.clone())
                    .or_else(|| albums.iter().find_map(|a| a.art_hash.clone()))
                    .or_else(|| tracks.iter().find_map(|t| t.art_hash.clone()));
                let name = artist.clone();
                set_header(art, true, Some(artist.clone()), Some(Rc::new(move |_, cx| play_artist(cx, &name, false))), cx);
                v.albums = Some(albums);
                v.tracks = Some(tracks);
                v.me = me;
                v.apply(cx);
            });
        })
        .detach();
    }

    fn apply(&mut self, cx: &mut Context<Self>) {
        let n = if self.show_all { 10 } else { 5 };
        let top: Vec<TrackRow> = self.tracks.iter().flatten().take(n).cloned().collect();
        self.top.update(cx, |t, cx| t.set_rows(top, cx));
        let kind = self.kind;
        let mut shown: Vec<AlbumRow> = self.albums.iter().flatten().filter(|a| kind == "all" || album_kind(a) == kind).cloned().collect();
        shown.reverse();
        self.grid.update(cx, |g, cx| g.set_rows(shown, cx));
        cx.notify();
    }
}

impl Render for ArtistDetailView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let (Some(albums), Some(tracks)) = (self.albums.clone(), self.tracks.clone()) else {
            return frame("artist", &self.scroll, vec![loading(&t)], cx);
        };
        if albums.is_empty() && tracks.is_empty() {
            return frame(
                "artist",
                &self.scroll,
                vec![empty(Some(Icon::Artists), format!("No music by {}", self.artist), None, &t).into_any_element()],
                cx,
            );
        }
        let artist = self.artist.clone();
        let art = self.me.as_ref().and_then(|m| m.art_hash.clone()).or_else(|| albums.iter().find_map(|a| a.art_hash.clone()));
        let plays: u32 = tracks.iter().map(|t| t.play_count).sum();
        let info = [
            Some(format::plural(albums.len() as u64, "album")),
            Some(format::plural(tracks.len() as u64, "song")),
            (plays > 0).then(|| format::plural(plays as u64, "play")),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
        let head = hero(
            HeroOpts {
                art: Some((art, None)),
                tile: None,
                round: true,
                kicker: Some("Artist".into()),
                title: artist.clone(),
                sub: None,
                info: Some(info),
                art_sub: String::new(),
            },
            window,
            cx,
        );
        let (cur, playing) = source_playing(cx, is_source(SourceKind::Artist, &artist));
        let liked = self.me.as_ref().is_some_and(|m| m.liked);
        let (a1, a2, a3) = (artist.clone(), artist.clone(), artist.clone());
        let bar = action_bar(vec![
            div()
                .mr(px(8.))
                .child(
                    play_button("ar-play")
                        .state(cur, playing)
                        .title(format!("Play {artist}"))
                        .on_click(move |_, _, cx| play_artist(cx, &a1, false)),
                )
                .into_any_element(),
            IconButton::new("ar-shuffle", Icon::Shuffle)
                .size(26.)
                .box_size(40.)
                .color(t.fg)
                .title("Shuffle")
                .on_click(move |_, _, cx| play_artist(cx, &a2, true))
                .into_any_element(),
            heart("ar-heart", LikeTarget::Artists(vec![artist.clone()]), liked, 28., cx).box_size(40.).color(t.fg).into_any_element(),
            IconButton::new("ar-more", Icon::More)
                .size(26.)
                .box_size(40.)
                .color(t.fg)
                .title(format!("More options for {artist}"))
                .on_click(move |e, _, cx| state::show_menu(cx, e.position(), artist_menu(&a3, liked)))
                .into_any_element(),
        ]);
        let popular = tracks.iter().any(|t| t.play_count > 0);
        let songs_title = div().mt(px(28.)).mb(px(12.)).text_size(px(18.)).font_weight(gpui::FontWeight::BOLD).child(if popular {
            "Popular in your library"
        } else {
            "Songs"
        });
        // A row, so "See more" is only as wide as its text (a plain div would stretch it).
        let see_more = div()
            .flex()
            .children((tracks.len() > 5).then(|| {
                div()
                    .id("ar-see-more")
                    .mt(px(8.))
                    .text_size(px(13.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(t.fg_2)
                    .cursor_pointer()
                    .hover(|s| s.text_color(t.fg))
                    .child(if self.show_all { "Show less" } else { "See more" })
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.show_all = !v.show_all;
                        v.apply(cx);
                    }))
            }))
            .child(div().mt(px(28.)).mb(px(12.)).text_size(px(18.)).font_weight(gpui::FontWeight::BOLD).child("Discography"))
            .child({
                let kinds: Vec<&str> =
                    ["albums", "singles", "compilations"].into_iter().filter(|k| albums.iter().any(|a| album_kind(a) == *k)).collect();
                div().when(kinds.len() > 1, |d| {
                    d.flex().flex_wrap().gap(px(8.)).mb(px(18.)).children(
                        ["all", "albums", "singles", "compilations"].into_iter().filter(|k| *k == "all" || kinds.contains(k)).map(|k| {
                            let label = match k {
                                "all" => "All",
                                "albums" => "Albums",
                                "singles" => "Singles and EPs",
                                _ => "Compilations",
                            };
                            pill(SharedString::from(format!("ar-kind-{k}")), label, self.kind == k, &t).on_click(cx.listener(
                                move |v, _, _, cx| {
                                    v.kind = k;
                                    v.apply(cx);
                                },
                            ))
                        }),
                    )
                })
            });
        let mut seen = std::collections::HashSet::new();
        let appears: Vec<AlbumRow> = tracks
            .iter()
            .filter(|tr| tr.album_id.is_some() && !tr.album_artist.eq_ignore_ascii_case(&artist))
            .filter(|tr| seen.insert(tr.album_id))
            .map(|tr| AlbumRow {
                id: tr.album_id.unwrap_or_default(),
                title: tr.album.clone(),
                album_artist: tr.album_artist.clone(),
                year: tr.year,
                art_hash: tr.art_hash.clone(),
                genre: tr.genre.clone(),
                added_at: tr.added_at,
                compilation: tr.compilation,
                hq_rip: tr.hq_rip.clone(),
                ..Default::default()
            })
            .collect();
        let mut children = vec![
            head,
            bar,
            songs_title.into_any_element(),
            self.top.clone().into_any_element(),
            see_more.into_any_element(),
            self.grid.clone().into_any_element(),
        ];
        if !appears.is_empty() {
            let cards = appears.iter().map(|a| album_tile(SharedString::from(format!("app-{}", a.id)), a, None, None, cx)).collect();
            children.push(shelf("ar-appears", "Appears on", None, None, cards, &t));
        }
        frame("artist", &self.scroll, children, cx)
    }
}

// ---- Genres ----

pub fn genre_color(name: &str) -> crate::theme::Rgb {
    let h = format::title_hue(name) as f32 / 360.;
    let (r, g, b) = crate::theme::css::hsl_to_rgb(h, 0.55, 0.42);
    crate::theme::Rgb { r: r * 255., g: g * 255., b: b * 255. }
}

pub struct GenresView {
    scroll: ScrollHandle,
    data: Option<Vec<GenreRow>>,
}

impl GenresView {
    pub fn new(scroll: ScrollHandle, cx: &mut Context<Self>) -> Self {
        cx.observe(&app_state(cx), |this: &mut Self, _, cx| this.load(cx)).detach();
        let mut v = GenresView { scroll, data: None };
        v.load(cx);
        v
    }
    fn load(&mut self, cx: &mut Context<Self>) {
        let lib = backend(cx).lib.clone();
        cx.spawn(async move |this, cx| {
            let d = cx.background_spawn(async move { lib.genres() }).await;
            let _ = this.update(cx, |v, cx| {
                v.data = Some(d);
                cx.notify();
            });
        })
        .detach();
    }
}

fn genre_tile(g: &GenreRow, t: &Theme) -> AnyElement {
    let name = g.name.clone();
    div()
        .id(SharedString::from(format!("genre-{}", g.name)))
        .min_h(px(72.))
        .rounded(px(t.r_md))
        .px(px(16.))
        .py(px(14.))
        .border_1()
        .border_color(t.border)
        .cursor_pointer()
        .hover(|s| s.bg(t.surface_2).border_color(t.fg_3))
        .flex()
        .flex_col()
        .child(
            div()
                .text_size(px(17.))
                .font_weight(gpui::FontWeight::MEDIUM)
                .line_height(gpui::relative(1.2))
                .text_color(t.fg)
                .child(g.name.clone()),
        )
        .child(div().mt(px(4.)).text_size(px(13.)).text_color(t.fg_2).child(format!(
            "{} · {}",
            format::plural(g.album_count as u64, "album"),
            format::plural(g.track_count as u64, "song")
        )))
        .on_click(move |_, _, cx| state::navigate(cx, Route::Genre { genre: name.clone() }))
        .into_any_element()
}

impl Render for GenresView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let head = view_head("Genres", self.data.as_ref().map(|d| format::plural(d.len() as u64, "genre").into()), vec![], &t);
        let body = match &self.data {
            None => loading(&t),
            Some(d) if d.is_empty() => empty(
                Some(Icon::Genres),
                "No genres yet",
                Some(div().child("Genres come from MusicBrainz, Bandcamp tags or existing file tags on import.").into_any_element()),
                &t,
            )
            .into_any_element(),
            Some(d) => {
                let w = f32::from(window.viewport_size().width) - 600.;
                let cols = (((w + 16.) / 216.).floor() as usize).max(2);
                let mut grid = div().flex().flex_col().gap(px(16.));
                for chunk in d.chunks(cols) {
                    grid = grid.child(
                        div()
                            .flex()
                            .gap(px(16.))
                            .children(chunk.iter().map(|g| div().flex_1().min_w_0().child(genre_tile(g, &t))))
                            .children((chunk.len()..cols).map(|_| div().flex_1())),
                    );
                }
                grid.into_any_element()
            }
        };
        frame("genres", &self.scroll, vec![head.into_any_element(), body], cx)
    }
}

// ---- Genre page ----

pub struct GenreDetailView {
    genre: String,
    scroll: ScrollHandle,
    albums: Option<Vec<AlbumRow>>,
    grid: Entity<AlbumGrid>,
    songs: Entity<TrackTable>,
}

fn genre_src(g: &str) -> QueueSource {
    QueueSource::new(SourceKind::Other, Some(format!("genre:{g}")), g.to_string())
}

impl GenreDetailView {
    pub fn new(genre: String, scroll: ScrollHandle, cx: &mut Context<Self>) -> Self {
        let s2 = scroll.clone();
        let grid = cx.new(|cx| AlbumGrid::new(s2, 4, GridSource::Rows(vec![]), cx));
        let mut o = opts(&[Col::Index, Col::Title, Col::Artist, Col::Album, Col::Heart, Col::Time, Col::Year], genre_src(&genre), 6);
        o.show_art = true;
        let songs = table(&scroll, Source::Query(TrackQuery { genre: Some(genre.clone()), ..Default::default() }), o, cx);
        let g = genre.clone();
        let color = genre_color(&genre);
        let key = app_state(cx).read(cx).route.key();
        app_state(cx).update(cx, |s, cx| {
            s.set_header(
                state::ViewHeader {
                    key,
                    color: Some(color),
                    strong: true,
                    title: Some(g.clone()),
                    play: Some(Rc::new(move |_, cx| {
                        state::play_query(cx, TrackQuery { genre: Some(g.clone()), ..Default::default() }, None, Some(genre_src(&g)), false)
                    })),
                },
                cx,
            )
        });
        let mut v = GenreDetailView { genre, scroll, albums: None, grid, songs };
        v.load(cx);
        v
    }
    fn load(&mut self, cx: &mut Context<Self>) {
        let lib = backend(cx).lib.clone();
        let g = self.genre.clone();
        cx.spawn(async move |this, cx| {
            let d = cx.background_spawn(async move { lib.albums(&AlbumQuery { genre: Some(g), ..Default::default() }) }).await;
            let _ = this.update(cx, |v, cx| {
                v.grid.update(cx, |gr, cx| gr.set_rows(d.clone(), cx));
                v.albums = Some(d);
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for GenreDetailView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let genre = self.genre.clone();
        let id = format!("genre:{genre}");
        let (cur, playing) = source_playing(cx, is_source(SourceKind::Other, &id));
        let hero = div()
            .pt(px(16.))
            .pb(px(18.))
            .mb(px(4.))
            .border_b_1()
            .border_color(t.sep)
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(div().text_size(px(11.5)).font_weight(gpui::FontWeight::BOLD).text_color(t.accent).child("GENRE"))
            .child(div().text_size(px(34.)).font_weight(gpui::FontWeight::BOLD).line_height(gpui::relative(1.15)).child(genre.clone()))
            .when_some(self.albums.as_ref(), |d, a| {
                d.child(div().text_size(px(13.5)).text_color(t.fg_2).child(format::plural(a.len() as u64, "album")))
            });
        let (g1, g2) = (genre.clone(), genre.clone());
        let bar = action_bar(vec![
            div()
                .mr(px(8.))
                .child(play_button("ge-play").state(cur, playing).title(format!("Play {genre}")).on_click(move |_, _, cx| {
                    state::play_query(cx, TrackQuery { genre: Some(g1.clone()), ..Default::default() }, None, Some(genre_src(&g1)), false)
                }))
                .into_any_element(),
            IconButton::new("ge-shuffle", Icon::Shuffle)
                .size(26.)
                .box_size(40.)
                .color(t.fg)
                .title("Shuffle")
                .on_click(move |_, _, cx| {
                    state::play_query(cx, TrackQuery { genre: Some(g2.clone()), ..Default::default() }, None, Some(genre_src(&g2)), true)
                })
                .into_any_element(),
        ]);
        let has_albums = self.albums.as_ref().is_some_and(|a| !a.is_empty());
        let title = |s: &'static str| {
            div().mt(px(28.)).mb(px(12.)).text_size(px(18.)).font_weight(gpui::FontWeight::BOLD).child(s).into_any_element()
        };
        frame(
            "genre",
            &self.scroll,
            vec![
                hero.into_any_element(),
                bar,
                if has_albums { title("Albums") } else { div().into_any_element() },
                self.grid.clone().into_any_element(),
                title("Songs"),
                self.songs.clone().into_any_element(),
            ],
            cx,
        )
    }
}
