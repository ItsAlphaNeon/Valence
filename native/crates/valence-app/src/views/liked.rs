//! Favorites (port of `views/library/Liked.tsx`): the songs, albums and artists you've hearted, with
//! the Music | SiivaGunner switch beside the title and Songs / Albums / Artists chips.

use std::rc::Rc;

use gpui::{
    AnyElement, AppContext, Context, Entity, IntoElement, ParentElement, Render, ScrollHandle, SharedString, StatefulInteractiveElement,
    Styled, Window, div, prelude::FluentBuilder, px,
};
use valence_core::model::{ArtistRow, FavoriteCounts, LibraryCollection, TrackQuery};

use crate::{
    backend::{AlbumQuery, QueueSource, SourceKind},
    format,
    state::{self, LikedTab, Route, app_state, backend},
    theme::theme,
    ui::{Icon, button, empty, pill},
    views::{
        albums::{AlbumGrid, GridSource},
        artists::artist_tile,
        common::set_header,
        frame,
        track_table::{Col, Source, TrackTable, opts, table},
    },
};

fn src(rips: bool) -> QueueSource {
    QueueSource::new(SourceKind::Other, Some("liked".into()), if rips { "SiivaGunner favorites" } else { "Favorites" })
}

fn coll(rips: bool) -> LibraryCollection {
    if rips { LibraryCollection::Rips } else { LibraryCollection::Main }
}

pub struct LikedView {
    tab: LikedTab,
    rips: bool,
    scroll: ScrollHandle,
    counts: [FavoriteCounts; 2],
    artists: Vec<ArtistRow>,
    songs: Entity<TrackTable>,
    grid: Entity<AlbumGrid>,
}

impl LikedView {
    pub fn new(tab: Option<LikedTab>, scroll: ScrollHandle, cx: &mut Context<Self>) -> Self {
        let rips = app_state(cx).read(cx).setting_str("ui.favSide", "main") == "rips";
        let q = TrackQuery { liked: Some(true), collection: Some(coll(rips)), ..Default::default() };
        let mut o = opts(&[Col::Index, Col::Title, Col::Album, Col::LikedAt, Col::Heart, Col::Time], src(rips), 3);
        o.show_art = true;
        o.empty_text = "No favorites yet";
        let songs = table(&scroll, Source::Query(q), o, cx);
        let weak = songs.downgrade();
        songs.update(cx, |t, _| {
            t.set_on_sort(move |s, cx| {
                let _ = weak.update(cx, |t, cx| t.set_sort(s, cx));
            })
        });
        let s2 = scroll.clone();
        let grid = cx.new(|cx| {
            let mut g = AlbumGrid::new(
                s2,
                3,
                GridSource::Query(AlbumQuery { liked: Some(true), collection: Some(coll(rips)), ..Default::default() }),
                cx,
            );
            g.set_subtitle(|a| a.album_artist.clone());
            g
        });
        cx.observe(&app_state(cx), |this: &mut Self, _, cx| this.load(cx)).detach();
        let mut v = LikedView {
            tab: tab.unwrap_or(LikedTab::Songs),
            rips,
            scroll,
            counts: [FavoriteCounts::default(); 2],
            artists: vec![],
            songs,
            grid,
        };
        v.load(cx);
        let rips2 = rips;
        let play: state::Callback = Rc::new(move |_, cx| {
            state::play_query(
                cx,
                TrackQuery { liked: Some(true), collection: Some(coll(rips2)), ..Default::default() },
                None,
                Some(src(rips2)),
                false,
            )
        });
        set_header(None, false, Some("Favorites".into()), (v.tab == LikedTab::Songs).then_some(play), cx);
        v
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let lib = backend(cx).lib.clone();
        let rips = self.rips;
        cx.spawn(async move |this, cx| {
            let (main, r, artists) = cx
                .background_spawn(async move {
                    (
                        lib.favorite_counts_in(LibraryCollection::Main),
                        lib.favorite_counts_in(LibraryCollection::Rips),
                        lib.liked_artists(coll(rips)),
                    )
                })
                .await;
            let _ = this.update(cx, |v, cx| {
                v.counts = [main, r];
                v.artists = artists;
                cx.notify();
            });
        })
        .detach();
    }

    fn set_side(&mut self, rips: bool, cx: &mut Context<Self>) {
        self.rips = rips;
        app_state(cx).update(cx, |s, cx| s.set_setting("ui.favSide", (if rips { "rips" } else { "main" }).into(), cx));
        let q = TrackQuery { liked: Some(true), collection: Some(coll(rips)), ..Default::default() };
        self.songs.update(cx, |t, cx| t.set_query(q, cx));
        self.grid.update(cx, |g, cx| g.set_query(AlbumQuery { liked: Some(true), collection: Some(coll(rips)), ..Default::default() }, cx));
        self.load(cx);
    }
}

impl Render for LikedView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let rips = self.rips;
        let c = self.counts[rips as usize];
        let side_name = if rips { "SiivaGunner" } else { "Music" };
        let info = match self.tab {
            LikedTab::Songs => format::plural(c.tracks as u64, if rips { "rip" } else { "song" }),
            LikedTab::Albums => format::plural(c.albums as u64, "album"),
            LikedTab::Artists => format::plural(c.artists as u64, "artist"),
        };
        // The Music | SiivaGunner switch: a filled track with the accent thumb.
        let me = cx.entity();
        let counts = self.counts;
        let switch = crate::ui::scope_switch(
            "fav-side",
            rips,
            vec![
                (false, Icon::Songs, "Music", Some(format::num(counts[0].tracks as u64))),
                (true, Icon::Rips, "SiivaGunner", Some(format::num(counts[1].tracks as u64))),
            ],
            &t,
            move |r, _, cx| me.update(cx, |v, cx| v.set_side(r, cx)),
        );
        let actions: Vec<AnyElement> = if self.tab == LikedTab::Songs && c.tracks > 0 {
            vec![
                button("fav-play", "Play")
                    .primary()
                    .icon(Icon::Play)
                    .on_click(move |_, _, cx| {
                        state::play_query(
                            cx,
                            TrackQuery { liked: Some(true), collection: Some(coll(rips)), ..Default::default() },
                            None,
                            Some(src(rips)),
                            false,
                        )
                    })
                    .into_any_element(),
                button("fav-shuffle", "Shuffle")
                    .icon(Icon::Shuffle)
                    .on_click(move |_, _, cx| {
                        state::play_query(
                            cx,
                            TrackQuery { liked: Some(true), collection: Some(coll(rips)), ..Default::default() },
                            None,
                            Some(src(rips)),
                            true,
                        )
                    })
                    .into_any_element(),
            ]
        } else {
            vec![]
        };
        let head = div()
            .flex()
            .items_center()
            .gap(px(16.))
            .mt(px(4.))
            .mb(px(16.))
            .child(
                div()
                    .child(
                        div().text_size(px(28.)).font_weight(gpui::FontWeight::BOLD).line_height(gpui::relative(1.15)).child("Favorites"),
                    )
                    .child(div().mt(px(4.)).text_size(t.fs(13.5)).text_color(t.fg_2).child(format!("{side_name} · {info}"))),
            )
            .child(switch)
            .child(div().ml_auto().flex().gap(px(8.)).children(actions));
        let tabs = div().flex().flex_wrap().gap(px(8.)).mb(px(18.)).children(
            [
                (LikedTab::Songs, if rips { "Rips" } else { "Songs" }, c.tracks),
                (LikedTab::Albums, "Albums", c.albums),
                (LikedTab::Artists, "Artists", c.artists),
            ]
            .into_iter()
            .map(|(tab, label, n)| {
                pill(
                    SharedString::from(format!("fav-tab-{label}")),
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(label)
                        .child(div().text_size(px(12.)).opacity(0.7).child(format::num(n as u64))),
                    self.tab == tab,
                    &t,
                )
                .on_click(move |_, _, cx| app_state(cx).update(cx, |s, cx| s.go(Route::Liked { tab: Some(tab) }, true, cx)))
            }),
        );
        let other = !rips;
        let other_total = {
            let o = self.counts[other as usize];
            o.tracks + o.albums + o.artists
        };
        let hint = move |what: &'static str| -> AnyElement {
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(14.))
                .child(what)
                .when(other_total > 0, |d| {
                    d.child(
                        button("fav-other", format!("Show {} favorites", if other { "SiivaGunner" } else { "Music" }))
                            .icon(if other { Icon::Rips } else { Icon::Songs })
                            .on_click(move |_, _, cx| {
                                app_state(cx)
                                    .update(cx, |s, cx| s.set_setting("ui.favSide", (if other { "rips" } else { "main" }).into(), cx));
                            }),
                    )
                })
                .into_any_element()
        };
        let body: AnyElement = match self.tab {
            LikedTab::Songs if c.tracks == 0 => empty(
                Some(if rips { Icon::Rips } else { Icon::Heart }),
                if rips { "No favorite rips yet" } else { "No favorites yet" },
                Some(hint(if rips {
                    "Click the heart on any rip in SiivaGunner, or press Alt+Shift+B while it plays. Favorites sync with your phone and other computers."
                } else {
                    "Click the heart on any song, or press Alt+Shift+B while it plays. Favorites sync with your phone and other computers."
                })),
                &t,
            )
            .into_any_element(),
            LikedTab::Songs => self.songs.clone().into_any_element(),
            LikedTab::Albums if c.albums == 0 => empty(Some(Icon::Albums), if rips { "No favorite rip albums yet" } else { "No favorite albums yet" }, Some(hint("Click the heart on an album page, or right-click an album.")), &t).into_any_element(),
            LikedTab::Albums => self.grid.clone().into_any_element(),
            LikedTab::Artists if c.artists == 0 || self.artists.is_empty() => {
                empty(Some(Icon::Artists), if rips { "No favorite rip artists yet" } else { "No favorite artists yet" }, Some(hint("Click the heart on an artist page.")), &t).into_any_element()
            }
            LikedTab::Artists => div()
                .flex()
                .flex_wrap()
                .gap(px(16.))
                .children(self.artists.iter().map(|a| artist_tile(a, format::plural(a.album_count as u64, "album"), Some(176.), cx)))
                .into_any_element(),
        };
        frame("liked", &self.scroll, vec![head.into_any_element(), tabs.into_any_element(), body], cx)
    }
}
