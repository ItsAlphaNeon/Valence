//! Search results (port of `SearchView` in `views/library/NowPlaying.tsx`): both halves of the
//! library are searched; the Everything | Music | SiivaGunner switch narrows what's shown. A top
//! result card with the first songs beside it, shelves of artists / albums / games, then the songs.

use std::rc::Rc;

use gpui::{
    AnyElement, AppContext, Context, Entity, InteractiveElement, IntoElement, MouseButton, ParentElement, Render, ScrollHandle,
    SharedString, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};
use valence_core::model::{LibraryCollection, TrackQuery, TrackRow};

use crate::ui::truncated;
use crate::{
    backend::{LikeTarget, QueueSource, SearchResult, SourceKind},
    format,
    state::{self, Route, album_route, app_state, backend},
    theme::theme,
    ui::{Artwork, Icon, button, empty, heart, play_button},
    views::{
        albums::{album_menu, album_tile},
        artists::{artist_menu, artist_tile, play_artist},
        common::{loading, set_header, shelf},
        frame,
        rips::{game_src, game_tile},
        track_table::{Col, Source, TrackTable, opts, table},
    },
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    All,
    Main,
    Rips,
}

fn count(r: &SearchResult) -> u32 {
    r.track_total + r.albums.len() as u32 + r.artists.len() as u32 + r.games.len() as u32
}

pub struct SearchView {
    q: String,
    scroll: ScrollHandle,
    scope: Scope,
    music: Option<SearchResult>,
    rips: Option<SearchResult>,
    songs: Entity<TrackTable>,
    rip_songs: Entity<TrackTable>,
}

impl SearchView {
    pub fn new(q: String, scroll: ScrollHandle, cx: &mut Context<Self>) -> Self {
        let scope = match app_state(cx).read(cx).search_scope.as_str() {
            "main" => Scope::Main,
            "rips" => Scope::Rips,
            _ => Scope::All,
        };
        let src = QueueSource::new(SourceKind::Search, Some(q.clone()), format!("“{q}”"));
        let mut o = opts(&[Col::Index, Col::Title, Col::Album, Col::Heart, Col::Time, Col::Rating], src.clone(), 0);
        o.show_art = true;
        let songs = table(&scroll, Source::Rows(Rc::new(vec![])), o, cx);
        let mut o2 = opts(&[Col::Index, Col::Title, Col::Game, Col::Album, Col::Heart, Col::Time], src, 0);
        o2.show_art = true;
        let rip_songs = table(&scroll, Source::Rows(Rc::new(vec![])), o2, cx);
        cx.observe(&app_state(cx), |this: &mut Self, _, cx| this.load(cx)).detach();
        set_header(None, false, Some(format!("“{q}”")), None, cx);
        let mut v = SearchView { q, scroll, scope, music: None, rips: None, songs, rip_songs };
        v.load(cx);
        v
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let lib = backend(cx).lib.clone();
        let q = self.q.clone();
        cx.spawn(async move |this, cx| {
            let (m, r) = cx
                .background_spawn(async move { (lib.search(&q, LibraryCollection::Main), lib.search(&q, LibraryCollection::Rips)) })
                .await;
            let _ = this.update(cx, |v, cx| {
                v.music = Some(m);
                v.rips = Some(r);
                v.apply(cx);
            });
        })
        .detach();
    }

    fn set_scope(&mut self, s: Scope, cx: &mut Context<Self>) {
        self.scope = s;
        let name = match s {
            Scope::All => "all",
            Scope::Main => "main",
            Scope::Rips => "rips",
        };
        app_state(cx).update(cx, |st, _| {
            st.search_scope = name.into();
            st.save_ui();
        });
        self.apply(cx);
    }

    /// One scope shows every match (paged query); Everything shows the first 50 of each half.
    fn apply(&mut self, cx: &mut Context<Self>) {
        let single = self.scope != Scope::All;
        let q = self.q.clone();
        let m = self.music.clone().unwrap_or_default();
        let r = self.rips.clone().unwrap_or_default();
        self.songs.update(cx, |t, cx| {
            if single {
                t.set_query(TrackQuery { search: Some(q.clone()), collection: Some(LibraryCollection::Main), ..Default::default() }, cx)
            } else {
                t.set_rows(m.tracks.clone(), cx)
            }
        });
        self.rip_songs.update(cx, |t, cx| {
            if single {
                t.set_query(TrackQuery { search: Some(q.clone()), collection: Some(LibraryCollection::Rips), ..Default::default() }, cx)
            } else {
                t.set_rows(r.tracks.clone(), cx)
            }
        });
        cx.notify();
    }
}

fn top_card(q: &str, m: &SearchResult, r: &SearchResult, cx: &mut Context<SearchView>) -> Option<AnyElement> {
    let t = theme(cx);
    let n = q.trim().to_lowercase();
    let is = |s: &str| s.to_lowercase() == n;
    #[allow(clippy::large_enum_variant)] // one value, built once per render
    enum Top {
        Artist(valence_core::model::ArtistRow),
        Album(valence_core::model::AlbumRow),
        Game(valence_core::model::RipGameRow),
        Track(TrackRow),
    }
    let top = m
        .artists
        .iter()
        .find(|a| is(&a.name))
        .map(|a| Top::Artist(a.clone()))
        .or_else(|| m.albums.iter().chain(r.albums.iter()).find(|a| is(&a.title)).map(|a| Top::Album(a.clone())))
        .or_else(|| r.games.iter().find(|g| is(&g.name)).map(|g| Top::Game(g.clone())))
        .or_else(|| m.tracks.iter().chain(r.tracks.iter()).find(|x| is(&x.title)).map(|x| Top::Track(x.clone())))
        .or_else(|| m.artists.first().filter(|a| a.name.to_lowercase().starts_with(&n)).map(|a| Top::Artist(a.clone())))
        .or_else(|| r.games.first().filter(|g| g.name.to_lowercase().starts_with(&n)).map(|g| Top::Game(g.clone())))
        .or_else(|| m.albums.first().map(|a| Top::Album(a.clone())))
        .or_else(|| m.artists.first().map(|a| Top::Artist(a.clone())))
        .or_else(|| m.tracks.first().map(|x| Top::Track(x.clone())))
        .or_else(|| r.games.first().map(|g| Top::Game(g.clone())))
        .or_else(|| r.albums.first().map(|a| Top::Album(a.clone())))
        .or_else(|| r.tracks.first().map(|x| Top::Track(x.clone())))?;
    let (art, title, chip, sub, round) = match &top {
        Top::Artist(a) => (a.art_hash.clone(), a.name.clone(), "Artist", String::new(), true),
        Top::Album(a) => (a.art_hash.clone(), a.title.clone(), "Album", a.album_artist.clone(), false),
        Top::Game(g) => (g.art_hash.clone(), g.name.clone(), "Game", format::plural(g.track_count as u64, "rip"), false),
        Top::Track(x) => (
            x.art_hash.clone(),
            x.title.clone(),
            if x.hq_rip.is_empty() { "Song" } else { "Rip" },
            if x.hq_rip.is_empty() { x.artist.clone() } else { x.rip_game.clone().unwrap_or(x.album.clone()) },
            false,
        ),
    };
    let q2 = q.to_string();
    let open: Rc<dyn Fn(&mut gpui::App)> = match &top {
        Top::Artist(a) => {
            let n = a.name.clone();
            Rc::new(move |cx| state::navigate(cx, Route::Artist { artist: n.clone() }))
        }
        Top::Album(a) => {
            let r = album_route(a.id, &a.hq_rip);
            Rc::new(move |cx| state::navigate(cx, r.clone()))
        }
        Top::Game(g) => {
            let n = g.name.clone();
            Rc::new(move |cx| state::navigate(cx, Route::Game { game: n.clone() }))
        }
        Top::Track(x) => {
            let r = x.album_id.map(|id| album_route(id, &x.hq_rip));
            Rc::new(move |cx| {
                if let Some(r) = r.clone() {
                    state::navigate(cx, r)
                }
            })
        }
    };
    let play: Rc<dyn Fn(&mut gpui::App)> = match &top {
        Top::Artist(a) => {
            let n = a.name.clone();
            Rc::new(move |cx| play_artist(cx, &n, false))
        }
        Top::Album(a) => {
            let a = a.clone();
            Rc::new(move |cx| crate::views::albums::play_album(cx, &a, false))
        }
        Top::Game(g) => {
            let n = g.name.clone();
            Rc::new(move |cx| {
                state::play_query(cx, TrackQuery { rip_game: Some(n.clone()), ..Default::default() }, None, Some(game_src(&n)), false)
            })
        }
        Top::Track(x) => {
            let id = x.id;
            Rc::new(move |cx| {
                state::play_tracks(cx, vec![id], 0, Some(QueueSource::new(SourceKind::Search, Some(q2.clone()), format!("“{q2}”"))))
            })
        }
    };
    let menu: Option<Rc<dyn Fn() -> Vec<state::MenuItem>>> = match &top {
        Top::Artist(a) => {
            let (n, l) = (a.name.clone(), a.liked);
            Some(Rc::new(move || artist_menu(&n, l)))
        }
        Top::Album(a) => {
            let a = a.clone();
            Some(Rc::new(move || album_menu(&a)))
        }
        _ => None,
    };
    Some(
        div()
            .id("top-result")
            .group("top-result")
            .relative()
            .flex()
            .flex_col()
            .gap(px(16.))
            .p(px(20.))
            .rounded(px(t.r_md))
            .bg(t.panel_2)
            .cursor_pointer()
            .hover(|s| s.bg(t.card_hover))
            .child(
                div()
                    .size(px(92.))
                    .rounded(px(if round { 46. } else { t.r_sm }))
                    .shadow(vec![gpui::BoxShadow {
                        color: gpui::hsla(0., 0., 0., 0.5),
                        offset: gpui::point(px(0.), px(8.)),
                        blur_radius: px(24.),
                        spread_radius: px(0.),
                    }])
                    .child(Artwork::new(art.as_deref(), 300, title.clone()).size(92.).radius(if round { 46. } else { t.r_sm })),
            )
            .child(
                div()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(30.))
                    .font_weight(gpui::FontWeight::BOLD)
                    .line_height(gpui::relative(1.15))
                    .child(truncated(title.clone())),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .min_w_0()
                    .text_color(t.fg_2)
                    .text_size(px(13.5))
                    .child(
                        div()
                            .h(px(22.))
                            .px(px(9.))
                            .flex()
                            .items_center()
                            .rounded_full()
                            .border_1()
                            .border_color(t.border)
                            .text_size(px(12.))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child(chip),
                    )
                    .child(div().overflow_hidden().whitespace_nowrap().child(truncated(sub))),
            )
            .child(
                div()
                    .absolute()
                    .right(px(20.))
                    .bottom(px(20.))
                    .opacity(0.)
                    .group_hover("top-result", |s| s.opacity(1.))
                    .child(play_button("top-play").title(format!("Play {title}")).on_click(move |_, _, cx| play(cx))),
            )
            .on_click(move |_, _, cx| open(cx))
            .when_some(menu, |d, m| {
                d.on_mouse_down(MouseButton::Right, move |e, _, cx| {
                    cx.stop_propagation();
                    state::show_menu(cx, e.position, m())
                })
            })
            .into_any_element(),
    )
}

impl Render for SearchView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let q = self.q.clone();
        let loaded = self.music.is_some() && self.rips.is_some();
        let none_r = SearchResult::default();
        let (mus, rip) = (self.music.clone().unwrap_or_default(), self.rips.clone().unwrap_or_default());
        let m = if self.scope != Scope::Rips { mus.clone() } else { none_r.clone() };
        let r = if self.scope != Scope::Main { rip.clone() } else { none_r };
        let counts = |s: Scope| match s {
            Scope::All => count(&mus) + count(&rip),
            Scope::Main => count(&mus),
            Scope::Rips => count(&rip),
        };
        let sub = [
            (!m.artists.is_empty()).then(|| format::plural(m.artists.len() as u64, "artist")),
            (m.albums.len() + r.albums.len() > 0).then(|| format::plural((m.albums.len() + r.albums.len()) as u64, "album")),
            (m.track_total > 0).then(|| format::plural(m.track_total as u64, "song")),
            (!r.games.is_empty()).then(|| format::plural(r.games.len() as u64, "game")),
            (r.track_total > 0).then(|| format::plural(r.track_total as u64, "rip")),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
        let none = loaded && counts(self.scope) == 0;
        let me = cx.entity();
        let switch = crate::ui::scope_switch(
            "scope",
            self.scope,
            [(Scope::All, Icon::Library, "Everything"), (Scope::Main, Icon::Songs, "Music"), (Scope::Rips, Icon::Rips, "SiivaGunner")]
                .into_iter()
                .map(|(s, i, l)| (s, i, l, loaded.then(|| format::num(counts(s) as u64))))
                .collect(),
            &t,
            move |s, _, cx| me.update(cx, |v, cx| v.set_scope(s, cx)),
        );
        let head = div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap(px(16.))
            .mt(px(4.))
            .mb(px(16.))
            .child(
                div()
                    .child(
                        div()
                            .text_size(px(28.))
                            .font_weight(gpui::FontWeight::BOLD)
                            .line_height(gpui::relative(1.15))
                            .child(format!("Results for “{q}”")),
                    )
                    .child(div().mt(px(4.)).text_size(t.fs(13.5)).text_color(t.fg_2).child(if loaded && !none { sub } else { " ".into() })),
            )
            .child(switch)
            .child(div().ml_auto().child(button("search-tidal", "Search TIDAL").icon(Icon::Wave).on_click({
                let q = q.clone();
                move |_, _, cx| state::navigate(cx, Route::tidal_page("search", q.clone()))
            })));
        let mut children: Vec<AnyElement> = vec![head.into_any_element()];
        if !loaded {
            children.push(loading(&t));
            return frame("search", &self.scroll, children, cx);
        }
        if none {
            let what = match self.scope {
                Scope::Rips => format!("No SiivaGunner rips match “{q}”"),
                Scope::Main => format!("No music matches “{q}”"),
                Scope::All => format!("No matches for “{q}” in your library"),
            };
            children.push(
                empty(
                    Some(Icon::Search),
                    what,
                    Some(div().child("Check the spelling, try fewer words, or search TIDAL.").into_any_element()),
                    &t,
                )
                .into_any_element(),
            );
            return frame("search", &self.scroll, children, cx);
        }
        let mini_rips = m.tracks.is_empty();
        let mini: Vec<TrackRow> = if mini_rips { r.tracks.clone() } else { m.tracks.clone() };
        if let Some(card) = top_card(&q, &m, &r, cx) {
            let src = QueueSource::new(SourceKind::Search, Some(q.clone()), format!("“{q}”"));
            let ids: Vec<i64> = mini.iter().map(|x| x.id).collect();
            let minis = div().flex().flex_col().children(mini.iter().take(4).enumerate().map(|(i, x)| {
                let (ids, src) = (ids.clone(), src.clone());
                div()
                    .id(("mini-track", i))
                    .group("mini-track")
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .h(px(56.))
                    .px(px(8.))
                    .rounded(px(t.r_md))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.surface_2))
                    .child(Artwork::new(x.art_hash.as_deref(), 96, x.album.clone()).size(40.).radius(4.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().overflow_hidden().whitespace_nowrap().text_size(px(15.)).child(truncated(x.title.clone())))
                            .child(div().overflow_hidden().whitespace_nowrap().text_size(px(13.)).text_color(t.fg_3).child(truncated(
                                if x.hq_rip.is_empty() { x.artist.clone() } else { x.rip_game.clone().unwrap_or(x.album.clone()) },
                            ))),
                    )
                    .child(
                        div()
                            .when(!x.liked, |d| d.opacity(0.).group_hover("mini-track", |s| s.opacity(1.)))
                            .child(heart(("mt-heart", i), LikeTarget::Tracks(vec![x.id]), x.liked, 16., cx).box_size(28.)),
                    )
                    .child(div().text_color(t.fg_3).child(format::duration(x.duration_ms)))
                    .on_click(move |_, _, cx| state::play_tracks(cx, ids.clone(), i, Some(src.clone())))
            }));
            let title = |s: &str| div().mb(px(12.)).text_size(px(18.)).font_weight(gpui::FontWeight::BOLD).child(s.to_string());
            children.push(
                div()
                    .flex()
                    .gap(px(24.))
                    .mb(px(28.))
                    .child(div().flex_1().min_w(px(260.)).child(title("Top result")).child(card))
                    .when(!mini.is_empty(), |d| {
                        d.child(div().flex_1().min_w_0().child(title(if mini_rips { "Rips" } else { "Songs" })).child(minis))
                    })
                    .into_any_element(),
            );
        }
        if !m.artists.is_empty() {
            let cards = m.artists.iter().map(|a| artist_tile(a, "Artist".into(), Some(168.), cx)).collect();
            children.push(shelf("s-artists", "Artists", None, None, cards, &t));
        }
        if !m.albums.is_empty() {
            let cards = m
                .albums
                .iter()
                .map(|a| {
                    album_tile(
                        SharedString::from(format!("s-al-{}", a.id)),
                        a,
                        Some(
                            [a.year.map(|y| y.to_string()), Some(a.album_artist.clone())]
                                .into_iter()
                                .flatten()
                                .collect::<Vec<_>>()
                                .join(" · "),
                        ),
                        None,
                        cx,
                    )
                })
                .collect();
            children.push(shelf("s-albums", "Albums", None, None, cards, &t));
        }
        if !r.games.is_empty() {
            let cards = r.games.iter().map(|g| game_tile(g, cx)).collect();
            children.push(shelf("s-games", "Games", Some("SiivaGunner rips by game".into()), None, cards, &t));
        }
        if !r.albums.is_empty() {
            let cards = r
                .albums
                .iter()
                .map(|a| {
                    album_tile(
                        SharedString::from(format!("s-ral-{}", a.id)),
                        a,
                        Some(format::plural(a.track_count as u64, "rip")),
                        None,
                        cx,
                    )
                })
                .collect();
            children.push(shelf("s-rip-albums", "SiivaGunner albums", None, None, cards, &t));
        }
        let section = |title: &str, sub: String| {
            div()
                .mt(px(28.))
                .mb(px(14.))
                .child(div().text_size(px(18.)).font_weight(gpui::FontWeight::BOLD).child(title.to_string()))
                .child(div().mt(px(4.)).text_size(px(13.)).text_color(t.fg_2).child(sub))
                .into_any_element()
        };
        if m.track_total > 4 {
            children.push(section("All songs", format::plural(m.track_total as u64, "song")));
            let idx = children.len() + 1;
            self.songs.update(cx, |tt, _| tt.set_child_index(idx));
            children.push(self.songs.clone().into_any_element());
        }
        if r.track_total > if mini_rips { 4 } else { 0 } {
            children.push(section("SiivaGunner rips", format::plural(r.track_total as u64, "rip")));
            let idx = children.len() + 1;
            self.rip_songs.update(cx, |tt, _| tt.set_child_index(idx));
            children.push(self.rip_songs.clone().into_any_element());
        }
        frame("search", &self.scroll, children, cx)
    }
}
