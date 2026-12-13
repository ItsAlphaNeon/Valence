//! Songs: every track in the main library, paged (port of `views/library/Songs.tsx`).

use gpui::{App, Context, Entity, IntoElement, ParentElement, Render, ScrollHandle, Styled, Window, div, px};
use valence_core::model::TrackQuery;

use crate::{
    backend::{QueueSource, SourceKind},
    format,
    state::{self, Route, app_state},
    theme::theme,
    ui::{Icon, button, empty, view_head},
    views::{
        frame,
        track_table::{Col, Source, TrackTable, opts, table},
    },
};

pub struct SongsView {
    scroll: ScrollHandle,
    table: Entity<TrackTable>,
}

fn src() -> QueueSource {
    QueueSource::new(SourceKind::Library, None, "Songs")
}

impl SongsView {
    pub fn new(scroll: ScrollHandle, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let app = app_state(cx);
        let (sort, art) = {
            let s = app.read(cx);
            (s.songs_sort, s.setting_bool("ui.songs.art", true))
        };
        let q = TrackQuery { sort, ..Default::default() };
        let mut o = opts(
            &[
                Col::Index,
                Col::Title,
                Col::Artist,
                Col::Album,
                Col::Heart,
                Col::Time,
                Col::Genre,
                Col::Year,
                Col::Rating,
                Col::Plays,
                Col::Added,
            ],
            src(),
            2,
        );
        o.show_art = art;
        let t = table(&scroll, Source::Query(q), o, cx);
        let weak = t.downgrade();
        t.update(cx, move |tt, _| {
            tt.sort = sort;
            tt.set_on_sort(move |s, cx| {
                app_state(cx).update(cx, |st, _| {
                    st.songs_sort = s;
                    st.save_ui();
                });
                let _ = weak.update(cx, |tt, cx| tt.set_sort(s, cx));
            });
        });
        cx.observe(&app, |_, _, cx| cx.notify()).detach();
        SongsView { scroll, table: t }
    }
}

pub fn library_empty(cx: &App) -> gpui::AnyElement {
    let t = theme(cx);
    empty(
        Some(Icon::Songs),
        "Your library is empty",
        Some(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(14.))
                .child("Drop music files, folders or zips anywhere on this window, put them in your Valence Inbox, or download from TIDAL and Bandcamp.")
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(button("le-import", "Import").primary().icon(Icon::Inbox).on_click(|_, _, cx| state::navigate(cx, Route::import())))
                        .child(button("le-tidal", "TIDAL").icon(Icon::Wave).on_click(|_, _, cx| state::navigate(cx, Route::tidal())))
                        .child(button("le-bc", "Bandcamp").icon(Icon::Disc).on_click(|_, _, cx| state::navigate(cx, Route::bandcamp()))),
                )
                .into_any_element(),
        ),
        &t,
    )
    .into_any_element()
}

impl Render for SongsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let app = app_state(cx).read(cx);
        if app.stats.as_ref().is_some_and(|s| s.tracks == 0) {
            return frame("songs", &self.scroll, vec![library_empty(cx)], cx);
        }
        let sub = app
            .stats
            .as_ref()
            .map(|s| format!("{} · {}", format::plural(s.tracks as u64, "song"), format::long_duration(s.duration_ms)).into());
        let sort = self.table.read(cx).sort;
        let head = view_head(
            "Songs",
            sub,
            vec![
                button("songs-play", "Play")
                    .primary()
                    .icon(Icon::Play)
                    .on_click(move |_, _, cx| state::play_query(cx, TrackQuery { sort, ..Default::default() }, None, Some(src()), false))
                    .into_any_element(),
                button("songs-shuffle", "Shuffle")
                    .icon(Icon::Shuffle)
                    .on_click(move |_, _, cx| state::play_query(cx, TrackQuery { sort, ..Default::default() }, None, Some(src()), true))
                    .into_any_element(),
            ],
            &t,
        );
        frame("songs", &self.scroll, vec![head.into_any_element(), self.table.clone().into_any_element()], cx)
    }
}
