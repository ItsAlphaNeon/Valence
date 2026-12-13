//! The SiivaGunner section (port of `views/rips/RipsView.tsx` and `GameView`): Seasons / Albums /
//! Games / Songs chips over season albums (YouTube rips), rip albums (highquality.rip and SGFR), the
//! games that have rips, and every rip as one song list. Get Rips (downloads) is `sources::get_rips`.

use std::rc::Rc;

use gpui::{
    AnyElement, App, AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};
use valence_core::model::{AlbumRow, LibraryCollection, RipGameRow, TrackQuery};

use crate::ui::truncated;
use crate::{
    backend::{AlbumQuery, AlbumSort, QueueSource, SourceKind},
    format,
    state::{self, RipTab, Route, app_state, backend},
    theme::theme,
    ui::{Artwork, Icon, button, empty, ic, pill, play_button},
    views::{
        albums::{AlbumGrid, GridSource},
        common::{action_bar, is_source, loading, set_header, source_playing},
        frame,
        track_table::{Col, Source, TrackTable, opts, table},
    },
};

const ALBUM_KINDS: [&str; 2] = ["SiIvaGunner", "SGFR"];

pub fn game_src(game: &str) -> QueueSource {
    QueueSource::new(SourceKind::Other, Some(format!("game:{game}")), game.to_string())
}

/// "Season 4 Episode 2" → 4.2, "Season X" → 10; other titles sort after.
pub fn season_order(title: &str) -> f32 {
    let l = title.to_lowercase();
    let Some(i) = l.find("season ") else { return 1000. };
    let rest = &l[i + 7..];
    let word: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
    let n = if word == "x" { 10. } else { word.parse::<f32>().unwrap_or(1000.) };
    let ep = rest
        .find("episode ")
        .and_then(|j| rest[j + 8..].chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse::<f32>().ok())
        .unwrap_or(0.);
    n + ep / 10.
}

/// A game as a cover tile (search results).
pub fn game_tile(g: &RipGameRow, cx: &App) -> AnyElement {
    let t = theme(cx);
    let (n1, n2) = (g.name.clone(), g.name.clone());
    div()
        .id(SharedString::from(format!("game-{}", g.name)))
        .group("game-tile")
        .overflow_hidden()
        .rounded(px(t.r_md))
        .border_1()
        .border_color(t.border)
        .cursor_pointer()
        .hover(|s| s.bg(t.surface_2).border_color(t.fg_3))
        .child(div().relative().w_full().child(Artwork::new(g.art_hash.as_deref(), 300, g.name.clone()).full()).child(
            div().absolute().right(px(8.)).bottom(px(8.)).opacity(0.).group_hover("game-tile", |s| s.opacity(1.)).child(
                play_button(SharedString::from(format!("game-play-{}", g.name))).round(36.).title(format!("Play {}", g.name)).on_click(
                    move |_, _, cx| {
                        state::play_query(
                            cx,
                            TrackQuery { rip_game: Some(n1.clone()), ..Default::default() },
                            None,
                            Some(game_src(&n1)),
                            false,
                        )
                    },
                ),
            ),
        ))
        .child(
            div()
                .mt(px(8.))
                .mx(px(10.))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_size(t.fs(14.5))
                .font_weight(gpui::FontWeight::MEDIUM)
                .child(truncated(g.name.clone())),
        )
        .child(
            div()
                .mt(px(2.))
                .mx(px(10.))
                .mb(px(10.))
                .text_size(t.fs(13.))
                .text_color(t.fg_2)
                .child(format::plural(g.track_count as u64, "rip")),
        )
        .on_click(move |_, _, cx| state::navigate(cx, Route::Game { game: n2.clone() }))
        .into_any_element()
}

pub struct RipsView {
    tab: RipTab,
    scroll: ScrollHandle,
    sort: AlbumSort,
    albums: Option<Vec<AlbumRow>>,
    games: Option<Vec<RipGameRow>>,
    grid: Entity<AlbumGrid>,
    songs: Entity<TrackTable>,
}

impl RipsView {
    pub fn new(tab: Option<RipTab>, scroll: ScrollHandle, cx: &mut Context<Self>) -> Self {
        let tab = tab.unwrap_or(RipTab::Seasons);
        let s2 = scroll.clone();
        let seasons = tab == RipTab::Seasons;
        let grid = cx.new(|cx| {
            let mut g = AlbumGrid::new(s2, 3, GridSource::Rows(vec![]), cx);
            g.set_subtitle(move |a| {
                if seasons {
                    format::plural(a.track_count as u64, "rip")
                } else {
                    [Some(a.album_artist.clone()), a.year.map(|y| y.to_string())].into_iter().flatten().collect::<Vec<_>>().join(" · ")
                }
            });
            g
        });
        let mut o = opts(
            &[Col::Title, Col::Game, Col::Album, Col::Composer, Col::Heart, Col::Time, Col::Plays, Col::Added],
            QueueSource::new(SourceKind::Library, None, "Rip Songs"),
            3,
        );
        o.show_art = true;
        let songs = table(&scroll, Source::Query(TrackQuery { collection: Some(LibraryCollection::Rips), ..Default::default() }), o, cx);
        let weak = songs.downgrade();
        songs.update(cx, |t, _| {
            t.set_on_sort(move |s, cx| {
                let _ = weak.update(cx, |t, cx| t.set_sort(s, cx));
            })
        });
        cx.observe(&app_state(cx), |this: &mut Self, _, cx| this.load(cx)).detach();
        set_header(None, false, Some("SiivaGunner".into()), None, cx);
        let mut v = RipsView { tab, scroll, sort: AlbumSort::Title, albums: None, games: None, grid, songs };
        v.load(cx);
        v
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let lib = backend(cx).lib.clone();
        let (tab, sort) = (self.tab, self.sort);
        cx.spawn(async move |this, cx| {
            let (albums, games) = cx
                .background_spawn(async move {
                    match tab {
                        RipTab::Games => (None, Some(lib.rip_games())),
                        RipTab::Songs => (None, None),
                        _ => {
                            let seasons = tab == RipTab::Seasons;
                            let kinds: Vec<String> =
                                if seasons { vec!["YouTube".into()] } else { ALBUM_KINDS.iter().map(|s| s.to_string()).collect() };
                            let mut a = lib.albums(&AlbumQuery {
                                collection: Some(LibraryCollection::Rips),
                                rip_kinds: Some(kinds),
                                sort: Some(if seasons { AlbumSort::Title } else { sort }),
                                ..Default::default()
                            });
                            if seasons {
                                a.sort_by(|x, y| season_order(&x.title).total_cmp(&season_order(&y.title)));
                            }
                            (Some(a), None)
                        }
                    }
                })
                .await;
            let _ = this.update(cx, |v, cx| {
                if let Some(a) = &albums {
                    v.grid.update(cx, |g, cx| g.set_rows(a.clone(), cx));
                }
                v.albums = albums;
                v.games = games;
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for RipsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let stats = app_state(cx).read(cx).stats.clone();
        if stats.as_ref().is_some_and(|s| s.rip_tracks == 0) {
            let body = div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(14.))
                .child("Download rip albums and SGFR releases from Get Rips, or set your SiIvaGunner playlist in Settings to fill the season albums. Songs you already have can be moved here from Get Info → High Quality Rip.")
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(button("rips-get", "Get Rips").primary().icon(Icon::Download).on_click(|_, _, cx| state::navigate(cx, Route::Hqrip { tab: None })))
                        .child(button("rips-settings", "SiIvaGunner Settings").icon(Icon::Settings).on_click(|_, _, cx| state::navigate(cx, Route::Settings { section: Some("siivagunner".into()) }))),
                );
            return frame(
                "rips",
                &self.scroll,
                vec![empty(Some(Icon::Disc), "No High Quality Rips yet", Some(body.into_any_element()), &t).into_any_element()],
                cx,
            );
        }
        let tab = self.tab;
        let sub = match tab {
            RipTab::Seasons => {
                self.albums.as_ref().map(|a| format!("{} from your YouTube playlist", format::plural(a.len() as u64, "season")))
            }
            RipTab::Albums => {
                self.albums.as_ref().map(|a| format!("{} from highquality.rip and SGFR", format::plural(a.len() as u64, "album")))
            }
            RipTab::Games => self.games.as_ref().map(|g| format::plural(g.len() as u64, "game")),
            RipTab::Songs => stats.map(|s| format::plural(s.rip_tracks as u64, "rip")),
        };
        let kinds: Vec<String> =
            if tab == RipTab::Seasons { vec!["YouTube".into()] } else { ALBUM_KINDS.iter().map(|s| s.to_string()).collect() };
        let q = TrackQuery {
            collection: Some(LibraryCollection::Rips),
            rip_kinds: (tab != RipTab::Songs).then_some(kinds),
            ..Default::default()
        };
        let src = QueueSource::new(
            SourceKind::Library,
            None,
            match tab {
                RipTab::Seasons => "Seasons",
                RipTab::Albums => "Rip Albums",
                _ => "Rip Songs",
            },
        );
        let mut actions: Vec<AnyElement> = vec![];
        if tab == RipTab::Albums {
            actions.push(
                div()
                    .flex()
                    .gap(px(8.))
                    .children([(AlbumSort::Title, "Title"), (AlbumSort::Year, "Year"), (AlbumSort::Added, "Recent")].into_iter().map(
                        |(s, label)| {
                            pill(SharedString::from(format!("rs-{label}")), label, self.sort == s, &t).on_click(cx.listener(
                                move |v, _, _, cx| {
                                    v.sort = s;
                                    v.load(cx);
                                },
                            ))
                        },
                    ))
                    .into_any_element(),
            );
        }
        if tab == RipTab::Songs {
            let (q1, s1) = (q.clone(), src.clone());
            actions.push(
                button("rips-play", "Play")
                    .primary()
                    .icon(Icon::Play)
                    .on_click(move |_, _, cx| state::play_query(cx, q1.clone(), None, Some(s1.clone()), false))
                    .into_any_element(),
            );
        }
        if tab != RipTab::Games {
            let (q2, s2) = (q.clone(), src.clone());
            actions.push(
                button("rips-shuffle", if tab == RipTab::Songs { "Shuffle" } else { "Shuffle all" })
                    .icon(Icon::Shuffle)
                    .on_click(move |_, _, cx| state::play_query(cx, q2.clone(), None, Some(s2.clone()), true))
                    .into_any_element(),
            );
        }
        let head = crate::ui::view_head("SiivaGunner", Some(sub.unwrap_or_else(|| " ".into()).into()), actions, &t);
        let chips = div().flex().flex_wrap().gap(px(8.)).mb(px(18.)).children(
            [(RipTab::Seasons, "Seasons"), (RipTab::Albums, "Albums"), (RipTab::Games, "Games"), (RipTab::Songs, "Songs")].into_iter().map(
                |(rt, label)| {
                    pill(SharedString::from(format!("rt-{label}")), label, tab == rt, &t)
                        .on_click(move |_, _, cx| app_state(cx).update(cx, |s, cx| s.go(Route::Rips { tab: Some(rt) }, true, cx)))
                },
            ),
        );
        let body: AnyElement = match tab {
            RipTab::Songs => self.songs.clone().into_any_element(),
            RipTab::Games => match &self.games {
                None => loading(&t),
                Some(g) if g.is_empty() => div()
                    .py(px(80.))
                    .text_center()
                    .text_color(t.fg_3)
                    .child("Rips with a game in their tags are grouped here.")
                    .into_any_element(),
                Some(g) => div()
                    .flex()
                    .flex_col()
                    .max_w(px(760.))
                    .children(g.iter().map(|g| {
                        let name = g.name.clone();
                        div()
                            .id(SharedString::from(format!("rg-{}", g.name)))
                            .flex()
                            .items_center()
                            .gap(px(20.))
                            .h(px(60.))
                            .px(px(12.))
                            .rounded(px(t.r_md))
                            .text_size(px(16.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.surface_2))
                            .child(Artwork::new(g.art_hash.as_deref(), 96, g.name.clone()).size(44.).radius(2.))
                            .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().child(truncated(g.name.clone())))
                            .child(div().text_size(px(13.)).text_color(t.fg_3).child(format::plural(g.track_count as u64, "rip")))
                            .on_click(move |_, _, cx| state::navigate(cx, Route::Game { game: name.clone() }))
                    }))
                    .into_any_element(),
            },
            _ => match &self.albums {
                None => loading(&t),
                Some(a) if a.is_empty() => div()
                    .py(px(80.))
                    .text_center()
                    .text_color(t.fg_3)
                    .child(if tab == RipTab::Seasons {
                        "No season rips yet: set your SiIvaGunner playlist in Settings → SiIvaGunner."
                    } else {
                        "No rip albums yet: download some from Get Rips."
                    })
                    .into_any_element(),
                Some(_) => self.grid.clone().into_any_element(),
            },
        };
        frame("rips", &self.scroll, vec![head.into_any_element(), chips.into_any_element(), body], cx)
    }
}

// ---- a game's rips ----

pub struct GameView {
    game: String,
    scroll: ScrollHandle,
    songs: Entity<TrackTable>,
}

impl GameView {
    pub fn new(game: String, scroll: ScrollHandle, cx: &mut Context<Self>) -> Self {
        let mut o = opts(&[Col::Index, Col::Title, Col::Album, Col::Composer, Col::Heart, Col::Time, Col::Plays], game_src(&game), 3);
        o.show_art = true;
        let songs = table(
            &scroll,
            Source::Query(TrackQuery { rip_game: Some(game.clone()), collection: Some(LibraryCollection::Rips), ..Default::default() }),
            o,
            cx,
        );
        let g = game.clone();
        let play: state::Callback = Rc::new(move |_, cx| {
            state::play_query(cx, TrackQuery { rip_game: Some(g.clone()), ..Default::default() }, None, Some(game_src(&g)), false)
        });
        set_header(None, false, Some(game.clone()), Some(play), cx);
        cx.observe(&app_state(cx), |_, _, cx| cx.notify()).detach();
        GameView { game, scroll, songs }
    }
}

impl Render for GameView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let game = self.game.clone();
        let n = self.songs.read(cx).total();
        let id = format!("game:{game}");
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
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_size(px(11.5))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(t.accent)
                    .child(ic(Icon::Rips, 14., t.accent))
                    .child("GAME"),
            )
            .child(div().text_size(px(34.)).font_weight(gpui::FontWeight::BOLD).line_height(gpui::relative(1.15)).child(game.clone()))
            .child(div().text_size(px(13.5)).text_color(t.fg_2).child(format::plural(n as u64, "rip")));
        let (g1, g2) = (game.clone(), game.clone());
        let bar = action_bar(vec![
            div()
                .mr(px(8.))
                .child(play_button("game-play").state(cur, playing).title(format!("Play {game}")).on_click(move |_, _, cx| {
                    state::play_query(cx, TrackQuery { rip_game: Some(g1.clone()), ..Default::default() }, None, Some(game_src(&g1)), false)
                }))
                .into_any_element(),
            crate::ui::IconButton::new("game-shuffle", Icon::Shuffle)
                .size(26.)
                .box_size(40.)
                .color(t.fg)
                .title("Shuffle")
                .on_click(move |_, _, cx| {
                    state::play_query(cx, TrackQuery { rip_game: Some(g2.clone()), ..Default::default() }, None, Some(game_src(&g2)), true)
                })
                .into_any_element(),
        ]);
        frame("game", &self.scroll, vec![hero.into_any_element(), bar, self.songs.clone().into_any_element()], cx)
    }
}
