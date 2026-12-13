//! An album's page (port of `views/library/AlbumDetail.tsx`): hero with the album colour, the action
//! row, the tracks (disc headers on multi-disc sets), the release date and folder, and "More by".

use std::rc::Rc;

use gpui::{
    AnyElement, AppContext, Context, Entity, IntoElement, ParentElement, Render, ScrollHandle, SharedString, Styled, Window, div, px,
};
use valence_core::model::{AlbumRow, LibraryCollection, TrackRow};

use crate::{
    backend::{AlbumDetail, AlbumQuery, LikeTarget, QueueSource, SourceKind},
    format,
    state::{self, ArtView, MenuItem, Route, app_state, backend},
    theme::theme,
    ui::{Icon, IconButton, empty, heart, play_button},
    views::{
        albums::album_tile,
        common::{HeroOpts, action_bar, hero, loading, set_header, shelf, source_playing},
        frame,
        track_table::{Col, Source, TrackTable, table},
    },
};

pub fn kind_of(a: &AlbumRow) -> &'static str {
    if a.hq_rip == "YouTube" {
        return "High Quality Rips · Season";
    }
    if a.hq_rip == "SGFR" {
        return "High Quality Rips · SGFR";
    }
    if !a.hq_rip.is_empty() {
        return "High Quality Rips · Album";
    }
    if a.compilation {
        return "Compilation";
    }
    let n = a.track_count.max(a.track_total.unwrap_or(0));
    if n <= 3 && a.duration_ms < 30 * 60_000 {
        "Single"
    } else if n <= 6 && a.duration_ms < 30 * 60_000 {
        "EP"
    } else {
        "Album"
    }
}

pub struct AlbumDetailView {
    id: i64,
    scroll: ScrollHandle,
    data: Option<AlbumDetail>,
    loaded: bool,
    more: Vec<AlbumRow>,
    table: Entity<TrackTable>,
    version: u64,
}

impl AlbumDetailView {
    pub fn new(id: i64, scroll: ScrollHandle, cx: &mut Context<Self>) -> Self {
        let mut o = crate::views::track_table::opts(
            &[Col::Index, Col::Title, Col::Heart, Col::Time, Col::Rating, Col::Plays],
            QueueSource::new(SourceKind::Album, Some(id.to_string()), ""),
            3,
        );
        o.disc_headers = true;
        let table = table(&scroll, Source::Rows(Rc::new(vec![])), o, cx);
        let app = app_state(cx);
        cx.observe(&app, |this, app, cx| {
            let v = app.read(cx).version;
            if v != this.version {
                this.version = v;
                this.load(cx);
            }
        })
        .detach();
        let version = app.read(cx).version;
        let mut v = AlbumDetailView { id, scroll, data: None, loaded: false, more: vec![], table, version };
        v.load(cx);
        v
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let id = self.id;
        let lib = backend(cx).lib.clone();
        cx.spawn(async move |this, cx| {
            let (detail, more) = cx
                .background_spawn(async move {
                    let d = lib.album(id);
                    let more = d
                        .as_ref()
                        .map(|d| {
                            lib.albums(&AlbumQuery {
                                album_artist: Some(d.album.album_artist.clone()),
                                sort: Some(crate::backend::AlbumSort::Year),
                                collection: Some(if d.album.hq_rip.is_empty() { LibraryCollection::Main } else { LibraryCollection::Rips }),
                                ..Default::default()
                            })
                        })
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|a| a.id != id)
                        .collect::<Vec<_>>();
                    (d, more)
                })
                .await;
            let _ = this.update(cx, |v, cx| {
                v.loaded = true;
                if let Some(d) = &detail {
                    let various = d.tracks.iter().any(|t| t.artist != d.album.album_artist);
                    let cols = if various {
                        vec![Col::Index, Col::Title, Col::Artist, Col::Heart, Col::Time, Col::Rating, Col::Plays]
                    } else {
                        vec![Col::Index, Col::Title, Col::Heart, Col::Time, Col::Rating, Col::Plays]
                    };
                    let rows = d.tracks.clone();
                    let title = d.album.title.clone();
                    v.table.update(cx, |t, cx| {
                        t.set_columns(cols, cx);
                        t.set_rows(rows, cx);
                        t.set_source_title(title);
                    });
                    let ids: Vec<i64> = d.tracks.iter().map(|t| t.id).collect();
                    let src = QueueSource::new(SourceKind::Album, Some(id.to_string()), d.album.title.clone());
                    let play: state::Callback = Rc::new(move |_, cx| state::play_tracks(cx, ids.clone(), 0, Some(src.clone())));
                    set_header(d.album.art_hash.clone(), true, Some(d.album.title.clone()), Some(play), cx);
                }
                v.data = detail;
                v.more = more;
                cx.notify();
            });
        })
        .detach();
    }
}

fn long_date(date: &str) -> Option<String> {
    let parts: Vec<&str> = date.split('-').collect();
    if parts.len() < 3 {
        return None;
    }
    let months = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    let m: usize = parts[1].parse().ok()?;
    let d: u32 = parts[2].get(..2).unwrap_or(parts[2]).parse().ok()?;
    Some(format!("{} {d}, {}", months.get(m.wrapping_sub(1))?, parts[0]))
}

impl Render for AlbumDetailView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let Some(d) = self.data.clone() else {
            let body = if self.loaded { empty(Some(Icon::Albums), "Album not found", None, &t).into_any_element() } else { loading(&t) };
            return frame("album", &self.scroll, vec![body], cx);
        };
        let a = d.album.clone();
        let tracks: Vec<TrackRow> = d.tracks.clone();
        let ids: Vec<i64> = tracks.iter().map(|t| t.id).collect();
        let src = QueueSource::new(SourceKind::Album, Some(a.id.to_string()), a.title.clone());
        let id_str = a.id.to_string();
        let (current, playing) = source_playing(cx, crate::views::common::is_source(SourceKind::Album, &id_str));
        let mut qualities: Vec<String> = vec![];
        for tr in &tracks {
            let q = format::quality(tr);
            if !qualities.contains(&q) {
                qualities.push(q);
            }
        }
        let partial = match a.track_total {
            Some(total) if total as usize > tracks.len() => format!("{} of {} songs", tracks.len(), total),
            _ => format::plural(tracks.len() as u64, "song"),
        };
        let artist = a.album_artist.clone();
        let sub = div()
            .flex()
            .flex_wrap()
            .items_center()
            .child(crate::ui::link("hero-artist", artist.clone(), t.fg, t.fg, {
                let artist = artist.clone();
                move |_, cx| state::navigate(cx, Route::Artist { artist: artist.clone() })
            }))
            .children([a.year.map(|y| y.to_string()), Some(partial), Some(format::long_duration(a.duration_ms))].into_iter().flatten().map(
                |x| {
                    div()
                        .flex()
                        .text_color(t.fg_2)
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .child(div().mx(px(6.)).text_color(t.fg_3).child("•"))
                        .child(x)
                },
            ))
            .into_any_element();
        let info = [
            a.genre.clone().filter(|g| !g.is_empty()),
            Some(qualities.iter().take(2).cloned().collect::<Vec<_>>().join(", ")).filter(|s| !s.is_empty()),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
        let head = hero(
            HeroOpts {
                art: Some((a.art_hash.clone(), Some(a.id))),
                tile: None,
                round: false,
                kicker: Some(kind_of(&a).into()),
                title: a.title.clone(),
                sub: Some(sub),
                info: Some(info),
                art_sub: a.album_artist.clone(),
            },
            window,
            cx,
        );
        let ids_rc = Rc::new(ids.clone());
        let more_menu = {
            let ids = ids_rc.clone();
            let a = a.clone();
            move |pos: gpui::Point<gpui::Pixels>, cx: &mut gpui::App| {
                let mut items = vec![];
                {
                    let ids = ids.clone();
                    items.push(MenuItem::new("Play next", move |_, cx| state::play_next(cx, (*ids).clone())).icon(Icon::Queue));
                }
                {
                    let ids = ids.clone();
                    items.push(MenuItem::new("Add to queue", move |_, cx| state::add_to_queue(cx, (*ids).clone())));
                }
                items.push(state::playlist_submenu(cx, ids.clone()));
                items.push(MenuItem::separator());
                let av = ArtView { hash: a.art_hash.clone(), album_id: Some(a.id), title: a.title.clone(), sub: a.album_artist.clone() };
                items.push(MenuItem::new("View artwork", move |_, cx| state::open_art(cx, av.clone())).icon(Icon::ZoomIn));
                {
                    let ids = ids.clone();
                    items.push(MenuItem::new("Get Info", move |_, cx| state::open_get_info(cx, (*ids).clone())).icon(Icon::Info));
                }
                let artist = a.album_artist.clone();
                items.push(
                    MenuItem::new("Go to artist", move |_, cx| state::navigate(cx, Route::Artist { artist: artist.clone() }))
                        .icon(Icon::Artists),
                );
                if let Some(first) = ids.first().copied() {
                    items.push(
                        MenuItem::new("Show in File Explorer", move |_, cx| state::lib_task(cx, move |l| l.reveal(first), |_, _| {}))
                            .icon(Icon::Folder),
                    );
                }
                state::show_menu(cx, pos, items);
            }
        };
        let (ids2, src2, ids3, src3) = (ids.clone(), src.clone(), ids.clone(), src.clone());
        let bar = action_bar(vec![
            div()
                .mr(px(8.))
                .child(
                    play_button("al-play")
                        .state(current, playing)
                        .title(format!("Play {}", a.title))
                        .on_click(move |_, _, cx| state::play_tracks(cx, ids2.clone(), 0, Some(src2.clone()))),
                )
                .into_any_element(),
            IconButton::new("al-shuffle", Icon::Shuffle)
                .size(26.)
                .box_size(40.)
                .color(t.fg)
                .title("Shuffle")
                .on_click(move |_, _, cx| state::play_shuffled(cx, ids3.clone(), Some(src3.clone())))
                .into_any_element(),
            heart("al-heart", LikeTarget::Albums(vec![a.id]), a.liked, 28., cx).box_size(40.).color(t.fg).into_any_element(),
            IconButton::new("al-more", Icon::More)
                .size(26.)
                .box_size(40.)
                .color(t.fg)
                .title(format!("More options for {}", a.title))
                .on_click(move |e, _, cx| more_menu(e.position(), cx))
                .into_any_element(),
        ]);
        let date = tracks
            .first()
            .and_then(|t| t.date.clone())
            .filter(|d| d.len() > 4)
            .and_then(|d| long_date(&d))
            .or(a.year.map(|y| y.to_string()));
        let foot = div()
            .mt(px(28.))
            .mb(px(8.))
            .flex()
            .flex_col()
            .gap(px(4.))
            .text_size(px(13.))
            .text_color(t.fg_2)
            .children(date)
            .child(div().text_color(t.fg_3).font_family("Cascadia Mono").text_size(px(12.)).child(a.rel_dir.clone()));
        let mut children: Vec<AnyElement> = vec![head, bar, self.table.clone().into_any_element(), foot.into_any_element()];
        if !self.more.is_empty() {
            let more: Vec<AnyElement> = self
                .more
                .iter()
                .take(12)
                .map(|m| {
                    album_tile(
                        SharedString::from(format!("more-{}", m.id)),
                        m,
                        Some(m.year.map(|y| y.to_string()).unwrap_or_else(|| kind_of(m).to_string())),
                        None,
                        cx,
                    )
                })
                .collect();
            let artist2 = artist.clone();
            children.push(shelf(
                "al-more-by",
                format!("More by {artist}"),
                None,
                Some(Rc::new(move |_, cx| state::navigate(cx, Route::Artist { artist: artist2.clone() }))),
                more,
                &t,
            ));
        }
        frame("album", &self.scroll, children, cx)
    }
}
