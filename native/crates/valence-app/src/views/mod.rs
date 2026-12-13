//! Route views. [`make`] builds the view for a route; each view renders its own scroll container
//! (whose handle the main panel reads for the sticky header).

pub mod album_detail;
pub mod albums;
pub mod artists;
pub mod common;
pub mod get_info;
pub mod import;
pub mod liked;
pub mod nowplaying;
pub mod playlists;
pub mod queue;
pub mod rips;
pub mod search;
pub mod settings;
pub mod songs;
pub mod sources;
pub mod stats;
pub mod track_table;

use gpui::{AnyView, App, AppContext, Context, IntoElement, ParentElement, Render, ScrollHandle, SharedString, Styled, Window, div, px};

use crate::{state::Route, theme::theme};

/// Payload while dragging songs (to a playlist in the sidebar).
#[derive(Clone)]
pub struct DraggedTracks {
    pub ids: Vec<i64>,
    pub label: SharedString,
}

impl Render for DraggedTracks {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        div()
            .px(px(12.))
            .py(px(6.))
            .rounded(px(t.r_sm))
            .bg(t.elev)
            .text_color(t.fg)
            .text_size(px(13.))
            .font_family("Roboto")
            .shadow(vec![gpui::BoxShadow {
                color: t.shadow_pop.3,
                offset: gpui::point(px(0.), px(4.)),
                blur_radius: px(12.),
                spread_radius: px(0.),
            }])
            .child(self.label.clone())
    }
}

pub fn make(route: &Route, scroll: ScrollHandle, window: &mut Window, cx: &mut App) -> AnyView {
    let s = scroll;
    match route.clone() {
        Route::Songs => cx.new(|cx| songs::SongsView::new(s, window, cx)).into(),
        Route::Albums => cx.new(|cx| albums::AlbumsView::new(s, albums::Kind::All, cx)).into(),
        Route::Recent => cx.new(|cx| albums::AlbumsView::new(s, albums::Kind::Recent, cx)).into(),
        Route::Album { id, .. } => cx.new(|cx| album_detail::AlbumDetailView::new(id, s, cx)).into(),
        Route::Artists => cx.new(|cx| artists::ArtistsView::new(s, window, cx)).into(),
        Route::Artist { artist } => cx.new(|cx| artists::ArtistDetailView::new(artist, s, cx)).into(),
        Route::Genres => cx.new(|cx| artists::GenresView::new(s, cx)).into(),
        Route::Genre { genre } => cx.new(|cx| artists::GenreDetailView::new(genre, s, cx)).into(),
        Route::Liked { tab } => cx.new(|cx| liked::LikedView::new(tab, s, cx)).into(),
        Route::Stats { range } => cx.new(|cx| stats::StatsView::new(range, s, cx)).into(),
        Route::Playlists => cx.new(|cx| playlists::PlaylistsView::new(s, cx)).into(),
        Route::Auto { list } => cx.new(|cx| playlists::AutoListView::new(list, s, cx)).into(),
        Route::Playlist { id } => cx.new(|cx| playlists::PlaylistView::new(id, s, cx)).into(),
        Route::Smart { id } => cx.new(|cx| playlists::SmartEditor::new(id, s, window, cx)).into(),
        Route::Nowplaying => cx.new(|cx| nowplaying::NowPlayingView::new(s, cx)).into(),
        Route::Queue => cx.new(|cx| queue::QueueView::new(s, cx)).into(),
        Route::Search { q } => cx.new(|cx| search::SearchView::new(q, s, cx)).into(),
        Route::Rips { tab } => cx.new(|cx| rips::RipsView::new(tab, s, cx)).into(),
        Route::Game { game } => cx.new(|cx| rips::GameView::new(game, s, cx)).into(),
        Route::Settings { section } => cx.new(|cx| settings::SettingsView::new(section, s, window, cx)).into(),
        Route::Hqrip { tab } => cx.new(|cx| sources::get_rips::GetRipsView::new(tab, s, window, cx)).into(),
        Route::Import { tab, report } => cx.new(|cx| import::ImportView::new(tab, report, s, window, cx)).into(),
        Route::Tidal { tab, id } => cx.new(|cx| sources::tidal::TidalView::new(tab, id, s, window, cx)).into(),
        Route::Bandcamp { id } => cx.new(|cx| sources::bandcamp::BandcampView::new(id, s, window, cx)).into(),
    }
}

/// The standard view frame: a scroll container (padding `sticky-top 24 40`) with the scrollbar.
/// `children` are the container's direct children from index 1 (child 0 is the spacer under the
/// sticky header; track tables need to know their index).
pub fn frame(id: &'static str, scroll: &ScrollHandle, children: Vec<gpui::AnyElement>, cx: &App) -> gpui::Stateful<gpui::Div> {
    use gpui::{InteractiveElement, StatefulInteractiveElement};
    let t = theme(cx);
    div()
        .id(id)
        .size_full()
        .relative()
        .child(
            div()
                .id((id, 1usize))
                .size_full()
                .overflow_y_scroll()
                .track_scroll(scroll)
                .px(px(24.))
                .pb(px(40.))
                .child(div().h(px(t.sticky_top)))
                .children(children),
        )
        .child(crate::ui::scroll::scrollbar((id, 2usize), scroll).inset_top(t.sticky_top))
}
