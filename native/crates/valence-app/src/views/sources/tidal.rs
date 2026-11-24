//! The TIDAL browser (port of `views/tidal/`): favorites (albums, tracks, playlists, artists; paged),
//! catalog search, album / artist / playlist pages, the "paste a link" field and the account menu.
//!
//! Route `Tidal { tab, id }`: tab `albums` (default) | `tracks` | `playlists` | `artists`, or
//! `search` (id = query), `album` / `artist` (id = TIDAL id), `playlist` (id = uuid). Track links
//! have no page: they open a "Download this track?" confirm.

use std::rc::Rc;

use gpui::{
    AnyElement, App, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::input::{InputEvent, InputState};
use valence_core::model::InLibraryStatus;
use valence_import::source::SourceError;
use valence_sources::tidal::{
    TidalAlbumDetail, TidalAlbumSummary, TidalArtistDetail, TidalArtistRefSummary, TidalArtistSummary, TidalFavoriteKind, TidalFavorites,
    TidalLinkKind, TidalPlaylistDetail, TidalPlaylistSummary, TidalSearchResult, TidalSearchType, TidalTrackSummary,
};

use super::{
    MenuFn, Remote, Row, SrcHero, Tile, big_download, center_spin, count_aside, download_control, error_state, fetch, grid, job_progress,
    join_dot, lib_badge, link_items, link_text, list_head, load_more, missing_badge, more_button, near_end, no_service, note,
    observe_sources, on_library_change, pause_banner, release_type, section_title, src_chip, src_hero, tile, track_badge, track_row,
    width_probe,
};
use crate::{
    format,
    sources::{self, Src},
    state::{self, Callback, Confirm, MenuItem, Route, ToastKind},
    theme::{Theme, theme},
    ui::{Artwork, Icon, IconButton, button, empty, ic, pill, spinner, text_input, truncated, view_head},
    views::{common, frame, import::ChipKind},
};

const PAGE: u32 = 50;
/// The service clamps `limit` to 100.
const REFRESH_PAGE: u32 = 100;
const TRACKS_COLLAPSED: usize = 10;
const LOSSLESS_NOTE: &str = "Downloads are LOSSLESS 16-bit/44.1 kHz FLAC, transcoded to your library format with the FLAC master archived.";

#[derive(Clone, PartialEq)]
enum Page {
    Fav(TidalFavoriteKind),
    Search(String),
    Album(String),
    Artist(String),
    Playlist(String),
}

fn parse(tab: Option<String>, id: Option<String>) -> Page {
    let t = tab.unwrap_or_default().to_lowercase();
    let id = id.unwrap_or_default();
    match t.as_str() {
        "tracks" => Page::Fav(TidalFavoriteKind::Tracks),
        "playlists" => Page::Fav(TidalFavoriteKind::Playlists),
        "artists" => Page::Fav(TidalFavoriteKind::Artists),
        "search" => Page::Search(id.trim().to_string()),
        "album" if !id.is_empty() => Page::Album(id),
        "artist" if !id.is_empty() => Page::Artist(id),
        "playlist" if !id.is_empty() => Page::Playlist(id),
        _ => Page::Fav(TidalFavoriteKind::Albums),
    }
}

fn kind_key(k: TidalFavoriteKind) -> &'static str {
    match k {
        TidalFavoriteKind::Albums => "albums",
        TidalFavoriteKind::Tracks => "tracks",
        TidalFavoriteKind::Playlists => "playlists",
        TidalFavoriteKind::Artists => "artists",
    }
}

pub fn open_album(cx: &mut App, id: &str) {
    state::navigate(cx, Route::tidal_page("album", id))
}
pub fn open_artist(cx: &mut App, id: &str) {
    state::navigate(cx, Route::tidal_page("artist", id))
}
pub fn open_playlist(cx: &mut App, uuid: &str) {
    state::navigate(cx, Route::tidal_page("playlist", uuid))
}

fn login_cb() -> Callback {
    Rc::new(|_, cx: &mut App| sources::tidal_login(cx))
}

// ---- favorites pager ----

#[derive(Default)]
struct Fav {
    albums: Vec<TidalAlbumSummary>,
    tracks: Vec<TidalTrackSummary>,
    artists: Vec<TidalArtistSummary>,
    playlists: Vec<TidalPlaylistSummary>,
    total: Option<u32>,
    /// Raw TIDAL offset of the next page (entries without an item are dropped, so it can run
    /// ahead of the item count).
    next: u32,
    done: bool,
    loading: bool,
    error: Option<SourceError>,
    seq: u64,
}

impl Fav {
    fn len(&self, k: TidalFavoriteKind) -> usize {
        match k {
            TidalFavoriteKind::Albums => self.albums.len(),
            TidalFavoriteKind::Tracks => self.tracks.len(),
            TidalFavoriteKind::Artists => self.artists.len(),
            TidalFavoriteKind::Playlists => self.playlists.len(),
        }
    }
    fn clear(&mut self) {
        self.albums.clear();
        self.tracks.clear();
        self.artists.clear();
        self.playlists.clear();
    }
    fn append(&mut self, r: TidalFavorites) -> (u32, usize) {
        fn add<T>(v: &mut Vec<T>, items: Vec<T>, id: impl Fn(&T) -> &str) -> usize {
            let n = items.len();
            for x in items {
                if !v.iter().any(|y| id(y) == id(&x)) {
                    v.push(x);
                }
            }
            n
        }
        match r {
            TidalFavorites::Albums(p) => (p.total, add(&mut self.albums, p.items, |a| &a.id)),
            TidalFavorites::Tracks(p) => (p.total, add(&mut self.tracks, p.items, |a| &a.id)),
            TidalFavorites::Artists(p) => (p.total, add(&mut self.artists, p.items, |a| &a.id)),
            TidalFavorites::Playlists(p) => (p.total, add(&mut self.playlists, p.items, |a| &a.uuid)),
        }
    }
}

pub struct TidalView {
    scroll: ScrollHandle,
    page: Page,
    width: f32,
    search: Entity<InputState>,
    link: Entity<InputState>,
    link_busy: bool,
    /// Session epoch the page was loaded for (a fresh login reloads it).
    epoch: Option<u64>,
    fav: Fav,
    found: Remote<TidalSearchResult>,
    all_tracks: bool,
    album: Remote<TidalAlbumDetail>,
    artist: Remote<TidalArtistDetail>,
    playlist: Remote<TidalPlaylistDetail>,
    _subs: Vec<Subscription>,
}

impl TidalView {
    pub fn new(tab: Option<String>, id: Option<String>, scroll: ScrollHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let page = parse(tab, id);
        let initial = if let Page::Search(q) = &page { q.clone() } else { String::new() };
        let search = text_input::new_state(window, cx, "Search TIDAL", &initial);
        let link = text_input::new_state(window, cx, "Paste a TIDAL link", "");
        let subs = vec![
            cx.subscribe_in(&search, window, |this, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::PressEnter { .. } => this.submit_search(window, cx),
                _ => cx.notify(),
            }),
            cx.subscribe_in(&link, window, |this, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::PressEnter { .. } => this.submit_link(window, cx),
                _ => cx.notify(),
            }),
        ];
        observe_sources(cx);
        cx.observe(&sources::model(cx), |this: &mut Self, _, cx| this.sync_session(cx)).detach();
        on_library_change(cx, 1500, |this, cx| this.refresh(true, cx));
        common::set_header(None, false, Some("TIDAL".into()), None, cx);
        let mut v = TidalView {
            scroll,
            page,
            width: 800.,
            search,
            link,
            link_busy: false,
            epoch: None,
            fav: Fav::default(),
            found: Remote::default(),
            all_tracks: false,
            album: Remote::default(),
            artist: Remote::default(),
            playlist: Remote::default(),
            _subs: subs,
        };
        v.sync_session(cx);
        v
    }

    /// Loads the page once logged in, and again after a fresh login.
    fn sync_session(&mut self, cx: &mut Context<Self>) {
        let m = sources::model(cx).read(cx);
        let Some(st) = &m.tidal.status else { return };
        if !st.logged_in {
            return;
        }
        let e = m.tidal.epoch;
        if self.epoch != Some(e) {
            self.epoch = Some(e);
            self.refresh(false, cx);
        }
    }

    fn logged_in(&self) -> bool {
        self.epoch.is_some()
    }

    fn refresh(&mut self, quiet: bool, cx: &mut Context<Self>) {
        if !self.logged_in() {
            return;
        }
        match self.page.clone() {
            Page::Fav(_) if quiet => self.refresh_favorites(cx),
            Page::Fav(_) => self.load_fav(0, cx),
            Page::Search(q) if !q.is_empty() => {
                fetch(self, cx, |v| &mut v.found, quiet, move |s| s.tidal.search(&q, &TidalSearchType::ALL));
            }
            Page::Search(_) => {}
            Page::Album(id) => fetch(self, cx, |v| &mut v.album, quiet, move |s| s.tidal.album(&id)),
            Page::Artist(id) => fetch(self, cx, |v| &mut v.artist, quiet, move |s| s.tidal.artist(&id)),
            Page::Playlist(id) => fetch(self, cx, |v| &mut v.playlist, quiet, move |s| s.tidal.playlist(&id)),
        }
    }

    fn load_fav(&mut self, offset: u32, cx: &mut Context<Self>) {
        let Page::Fav(kind) = self.page else { return };
        self.fav.seq += 1;
        let n = self.fav.seq;
        if offset == 0 {
            self.fav.clear();
            self.fav.total = None;
            self.fav.done = false;
        }
        self.fav.loading = true;
        self.fav.error = None;
        cx.notify();
        let Some(s) = sources::service(cx) else { return };
        let rx = sources::blocking(move || s.tidal.favorites(kind, offset, PAGE));
        cx.spawn(async move |this, cx| {
            let Ok(r) = rx.await else { return };
            let _ = this.update(cx, |v, cx| {
                if v.fav.seq != n {
                    return;
                }
                v.fav.loading = false;
                match r {
                    Ok(r) => {
                        let (total, got) = v.fav.append(r);
                        v.fav.total = Some(total);
                        v.fav.next = offset + PAGE;
                        v.fav.done = got == 0 || v.fav.next >= total;
                    }
                    Err(e) => v.fav.error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Imports finishing change badges: re-read what is loaded (the service caches these pages).
    fn refresh_favorites(&mut self, cx: &mut Context<Self>) {
        let Page::Fav(kind) = self.page else { return };
        if self.fav.len(kind) == 0 || self.fav.loading {
            return;
        }
        self.fav.seq += 1;
        let n = self.fav.seq;
        let next = self.fav.next;
        let Some(s) = sources::service(cx) else { return };
        let rx = sources::blocking(move || {
            let mut out = Fav::default();
            let mut total = 0;
            let mut off = 0;
            while off < next {
                let r = s.tidal.favorites(kind, off, REFRESH_PAGE.min(next - off))?;
                let (t, got) = out.append(r);
                total = t;
                off += REFRESH_PAGE;
                if got == 0 {
                    break;
                }
            }
            out.total = Some(total);
            out.next = off.min(next);
            out.done = out.next >= total;
            Ok::<_, SourceError>(out)
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(mut out)) = rx.await else { return };
            let _ = this.update(cx, |v, cx| {
                if v.fav.seq != n {
                    return;
                }
                out.seq = n;
                v.fav = out;
                cx.notify();
            });
        })
        .detach();
    }

    fn submit_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let q = text_input::value(&self.search, cx).trim().to_string();
        if q.is_empty() {
            return;
        }
        if looks_like_link(&q) {
            text_input::set_value(&self.search, "", window, cx);
            self.resolve(q, cx);
        } else {
            state::navigate(cx, Route::tidal_page("search", q));
        }
    }

    fn submit_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let v = text_input::value(&self.link, cx).trim().to_string();
        if v.is_empty() || self.link_busy {
            return;
        }
        text_input::set_value(&self.link, "", window, cx);
        self.resolve(v, cx);
    }

    /// Resolves a link and opens it; a track link asks whether to download it.
    fn resolve(&mut self, url: String, cx: &mut Context<Self>) {
        let Some(s) = sources::service(cx) else { return };
        self.link_busy = true;
        cx.notify();
        let rx = sources::blocking(move || s.tidal.resolve_link(&url));
        cx.spawn(async move |this, cx| {
            let link = rx.await.ok().flatten();
            let _ = this.update(cx, |v, cx| {
                v.link_busy = false;
                cx.notify();
                let Some(link) = link else {
                    state::toast(cx, "That doesn’t look like a TIDAL album, track, playlist or artist link", ToastKind::Error);
                    return;
                };
                match link.kind {
                    TidalLinkKind::Album => open_album(cx, &link.id),
                    TidalLinkKind::Artist => open_artist(cx, &link.id),
                    TidalLinkKind::Playlist => open_playlist(cx, &link.id),
                    TidalLinkKind::Track => track_link(cx, link.id),
                    TidalLinkKind::Mix | TidalLinkKind::Video => state::toast(
                        cx,
                        format!(
                            "TIDAL {} can’t be downloaded — open an album, track or playlist instead",
                            if link.kind == TidalLinkKind::Mix { "mixes" } else { "videos" }
                        ),
                        ToastKind::Info,
                    ),
                }
            });
        })
        .detach();
    }
}

pub fn looks_like_link(s: &str) -> bool {
    let l = s.trim().to_ascii_lowercase();
    l.starts_with("tidal://") || l.contains("tidal.com/")
}

/// "Download this track?" for a pasted track link (the details are looked up first).
fn track_link(cx: &mut App, id: String) {
    let id2 = id.clone();
    sources::call(
        cx,
        move |s| s.tidal.track(&id2),
        move |r, cx| {
            let (body, again) = match &r {
                Ok(t) if !t.streamable => {
                    state::toast(
                        cx,
                        "TIDAL doesn’t offer this track for streaming in your country, so it can’t be downloaded.",
                        ToastKind::Error,
                    );
                    return;
                }
                Ok(t) => {
                    let line = join_dot([
                        Some(t.artist.clone()),
                        t.album.as_ref().map(|a| a.title.clone()),
                        (t.duration_sec > 0.).then(|| format::duration((t.duration_sec * 1000.) as u64)),
                    ]);
                    let mut b = vec![SharedString::from(t.title.clone()), line.into()];
                    if t.in_library {
                        b.push("It’s already in your library; the copy there is kept unless this one is better.".into());
                    }
                    (b, t.in_library)
                }
                Err(_) => (vec![format!("Track id {id}; its details couldn’t be loaded.").into()], false),
            };
            let mut body = body;
            body.push(
                "Valence queues it as a LOSSLESS 16-bit/44.1 kHz FLAC download, transcoded to your library format with the master archived."
                    .into(),
            );
            let title = r.ok().map(|t| t.title);
            state::confirm(
                cx,
                Confirm {
                    title: "Download this track?".into(),
                    body,
                    ok: if again { "Download Again".into() } else { "Download Track".into() },
                    ok_icon: Some(Icon::Download),
                    on_ok: Rc::new(move |_, cx: &mut App| sources::tidal_download_track(cx, id.clone(), title.clone(), None)),
                },
            );
        },
    );
}

// ---- pieces ----

/// Artist credit with each artist linking to its TIDAL page.
fn artist_links(prefix: &str, artists: &[TidalArtistRefSummary], fallback: &str, t: &Theme) -> AnyElement {
    if artists.is_empty() {
        return div().child(fallback.to_string()).into_any_element();
    }
    let mut row = div().flex().flex_wrap().min_w_0().overflow_hidden();
    for (i, a) in artists.iter().enumerate() {
        if i > 0 {
            row = row.child(div().flex_none().mr(px(4.)).child(","));
        }
        let id = a.id.clone();
        row = row.child(link_text(format!("{prefix}-ar-{i}-{}", a.id), a.name.clone(), t, move |cx| open_artist(cx, &id)));
    }
    row.into_any_element()
}

fn download_album(cx: &mut App, a: &TidalAlbumSummary, only_missing: bool) {
    sources::tidal_download_album(cx, a.id.clone(), a.upc.clone(), a.title.clone(), only_missing)
}

fn album_menu(a: &TidalAlbumSummary) -> Vec<MenuItem> {
    let a = Rc::new(a.clone());
    let mut v = vec![];
    {
        let id = a.id.clone();
        v.push(MenuItem::new("Open Album", move |_, cx| open_album(cx, &id)).icon(Icon::Albums));
    }
    {
        let a2 = a.clone();
        let label = if a.badge.status == InLibraryStatus::InLibrary { "Download Again" } else { "Download Album" };
        v.push(MenuItem::new(label, move |_, cx| download_album(cx, &a2, false)).icon(Icon::Download));
    }
    if a.badge.status == InLibraryStatus::Partial {
        let a2 = a.clone();
        let n = a.badge.total.saturating_sub(a.badge.have);
        v.push(MenuItem::new(format!("Download {n} Missing Tracks"), move |_, cx| download_album(cx, &a2, true)));
    }
    v.push(MenuItem::separator());
    if let Some(ar) = a.artists.first() {
        let id = ar.id.clone();
        v.push(MenuItem::new("Go to Artist", move |_, cx| open_artist(cx, &id)).icon(Icon::Artists));
    }
    v.extend(link_items(Some(a.url.clone()), "TIDAL"));
    v
}

fn album_tile(prefix: &str, a: &TidalAlbumSummary, cx: &App) -> AnyElement {
    let t = theme(cx);
    let keys = sources::tidal_album_keys(&a.id, a.upc.as_deref());
    let queue = sources::queue_state(&keys, a.queue, cx);
    let ty = release_type(&a.kind, a.number_of_tracks);
    let a2 = a.clone();
    let footer = download_control(
        format!("{prefix}-dl-{}", a.id),
        Some(&a.badge),
        queue,
        false,
        "Download Album",
        Icon::Download,
        move |cx| download_album(cx, &a2, false),
        &t,
    );
    let id = a.id.clone();
    let a3 = a.clone();
    tile(
        Tile {
            explicit: a.explicit,
            sub: Some(join_dot([Some(a.artist.clone()), (ty != "Album").then(|| ty.to_string()), a.year.map(|y| y.to_string())])),
            footer: Some(footer),
            on_open: Some(Rc::new(move |_, cx: &mut App| open_album(cx, &id))),
            menu: Some(Rc::new(move || album_menu(&a3))),
            ..Tile::new(format!("{prefix}-al-{}", a.id), a.cover.clone(), a.title.clone())
        },
        &t,
    )
}

fn playlist_tile(prefix: &str, p: &TidalPlaylistSummary, cx: &App) -> AnyElement {
    let t = theme(cx);
    let queue = sources::queue_state(&[sources::tidal_playlist_key(&p.uuid)], p.queue, cx);
    let (u1, u2, u3, title) = (p.uuid.clone(), p.uuid.clone(), p.uuid.clone(), p.title.clone());
    let (t1, t2) = (title.clone(), title.clone());
    let url = p.url.clone();
    let footer = download_control(
        format!("{prefix}-dl-{}", p.uuid),
        p.badge.as_ref(),
        queue,
        false,
        "Download Playlist",
        Icon::Download,
        move |cx| sources::tidal_download_playlist(cx, u1.clone(), t1.clone(), None),
        &t,
    );
    tile(
        Tile {
            sub: Some(join_dot([p.creator.clone(), Some(format::plural(p.number_of_tracks as u64, "track"))])),
            footer: Some(footer),
            on_open: Some(Rc::new(move |_, cx: &mut App| open_playlist(cx, &u2))),
            menu: Some(Rc::new(move || {
                let (u3, u4, t2) = (u3.clone(), u3.clone(), t2.clone());
                let mut v = vec![
                    MenuItem::new("Open Playlist", move |_, cx| open_playlist(cx, &u3)).icon(Icon::Playlist),
                    MenuItem::new("Download Playlist", move |_, cx| sources::tidal_download_playlist(cx, u4.clone(), t2.clone(), None))
                        .icon(Icon::Download),
                    MenuItem::separator(),
                ];
                v.extend(link_items(Some(url.clone()), "TIDAL"));
                v
            })),
            ..Tile::new(format!("{prefix}-pl-{}", p.uuid), p.image.clone(), title)
        },
        &t,
    )
}

fn artist_tile(prefix: &str, a: &TidalArtistSummary, t: &Theme) -> AnyElement {
    let (id, id2) = (a.id.clone(), a.id.clone());
    let url = a.url.clone();
    tile(
        Tile {
            round: true,
            sub: a.library_tracks.filter(|n| *n > 0).map(|n| format!("✓ {} in library", format::plural(n as u64, "song"))),
            on_open: Some(Rc::new(move |_, cx: &mut App| open_artist(cx, &id))),
            menu: Some(Rc::new(move || {
                let id = id2.clone();
                let mut v = vec![MenuItem::new("Open Artist", move |_, cx| open_artist(cx, &id)).icon(Icon::Artists)];
                v.extend(link_items(Some(url.clone()), "TIDAL"));
                v
            })),
            ..Tile::new(format!("{prefix}-ar-{}", a.id), a.picture.clone(), a.name.clone())
        },
        t,
    )
}

fn download_track(cx: &mut App, tr: &TidalTrackSummary) {
    sources::tidal_download_track(cx, tr.id.clone(), Some(tr.title.clone()), None)
}

/// The whole album a track is on (tracks carry no UPC, so the album id is the only key).
fn download_track_album(cx: &mut App, tr: &TidalTrackSummary) {
    if let Some(a) = &tr.album {
        sources::tidal_download_album(cx, a.id.clone(), None, a.title.clone(), false)
    }
}

fn track_menu(tr: &TidalTrackSummary) -> Vec<MenuItem> {
    let tr = Rc::new(tr.clone());
    let mut v = vec![];
    {
        let t2 = tr.clone();
        v.push(
            MenuItem::new(if tr.in_library { "Download Again" } else { "Download Track" }, move |_, cx| download_track(cx, &t2))
                .icon(Icon::Download)
                .disabled(!tr.streamable),
        );
    }
    if let Some(a) = &tr.album {
        let (t2, id) = (tr.clone(), a.id.clone());
        v.push(MenuItem::new("Download Album", move |_, cx| download_track_album(cx, &t2)).icon(Icon::Download));
        v.push(MenuItem::new("Go to Album", move |_, cx| open_album(cx, &id)).icon(Icon::Albums));
    }
    if let Some(ar) = tr.artists.first() {
        let id = ar.id.clone();
        v.push(MenuItem::new("Go to Artist", move |_, cx| open_artist(cx, &id)).icon(Icon::Artists));
    }
    v.push(MenuItem::separator());
    v.extend(link_items(Some(tr.url.clone()), "TIDAL"));
    v
}

#[derive(Clone, Copy)]
enum ListMode<'a> {
    /// Numbered by track number with disc headers; the artist shows when it differs from the album's.
    Album(&'a str),
    /// Artwork, artist and album columns.
    List,
}

fn track_list(prefix: &str, tracks: &[TidalTrackSummary], mode: ListMode, cx: &App) -> AnyElement {
    let t = theme(cx);
    let list = matches!(mode, ListMode::List);
    let mut out: Vec<AnyElement> = vec![list_head(list, if list { "" } else { "#" }, &t)];
    let (multi, various) = match mode {
        ListMode::Album(artist) => {
            let first = tracks.first().map(|x| x.volume_number.max(1)).unwrap_or(1);
            (tracks.iter().any(|x| x.volume_number.max(1) != first), tracks.iter().any(|x| x.artist != artist))
        }
        ListMode::List => (false, true),
    };
    let mut disc = 0;
    for (i, tr) in tracks.iter().enumerate() {
        let v = tr.volume_number.max(1);
        if multi && v != disc {
            disc = v;
            out.push(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(12.))
                    .pt(px(if i == 0 { 4. } else { 16. }))
                    .pb(px(6.))
                    .text_size(px(12.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(t.fg_2)
                    .child(ic(Icon::Disc, 14., t.fg_3))
                    .child(format!("Disc {v}"))
                    .into_any_element(),
            );
        }
        let rid = format!("{prefix}-tr-{i}-{}", tr.id);
        let keys = sources::tidal_track_keys(&tr.id, tr.album.as_ref().map(|a| a.id.as_str()));
        let queue = sources::queue_state(&keys, tr.queue, cx);
        let right: AnyElement = if tr.streamable {
            let t2 = tr.clone();
            let mut r = div().flex().items_center().gap(px(2.)).child(download_control(
                format!("{rid}-dl"),
                Some(&track_badge(tr.in_library)),
                queue,
                true,
                "Download Track",
                Icon::Download,
                move |cx| download_track(cx, &t2),
                &t,
            ));
            if list && let Some(a) = &tr.album {
                let album_queued = sources::queue_state(&sources::tidal_album_keys(&a.id, None), None, cx).is_some();
                if !album_queued {
                    let t3 = tr.clone();
                    r = r.child(download_control(
                        format!("{rid}-dla"),
                        None,
                        None,
                        true,
                        &format!("Download Album “{}”", a.title),
                        Icon::Albums,
                        move |cx| download_track_album(cx, &t3),
                        &t,
                    ));
                }
            }
            r.into_any_element()
        } else {
            src_chip("Unavailable", ChipKind::Plain, &t)
        };
        let album = if list {
            tr.album.as_ref().map(|a| {
                let id = a.id.clone();
                link_text(format!("{rid}-al"), a.title.clone(), &t, move |cx| open_album(cx, &id))
            })
        } else {
            None
        };
        let t4 = tr.clone();
        out.push(track_row(
            Row {
                id: rid.clone().into(),
                lead: if list { (i + 1).to_string() } else { tr.track_number.to_string() },
                art: list.then(|| tr.album.as_ref().and_then(|a| a.cover.clone())),
                title: tr.title.clone(),
                explicit: tr.explicit,
                sub: various.then(|| artist_links(&rid, &tr.artists, &tr.artist, &t)),
                album: if list { Some(album.unwrap_or_else(|| div().into_any_element())) } else { None },
                duration_sec: tr.duration_sec,
                right: Some(right),
                dim: (!tr.streamable).then_some("Not available on TIDAL in your region"),
                menu: Some(Rc::new(move || track_menu(&t4)) as MenuFn),
            },
            i % 2 == 1,
            list,
            &t,
        ));
    }
    div().mx(px(-12.)).children(out).into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn top_card(
    id: &str,
    art: Option<String>,
    round: bool,
    kicker: &str,
    title: String,
    explicit_: bool,
    lines: Vec<AnyElement>,
    on_open: Callback,
    t: &Theme,
) -> AnyElement {
    div()
        .id(SharedString::from(id.to_string()))
        .flex()
        .items_center()
        .gap(px(18.))
        .max_w(px(560.))
        .p(px(16.))
        .rounded(px(t.r_md))
        .border_1()
        .border_color(t.border)
        .cursor_pointer()
        .hover(|s| s.bg(t.surface_hover))
        .child(Artwork::new(None, 300, title.clone()).url(art.as_deref()).size(112.).radius(if round { 56. } else { 8. }))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .min_w_0()
                .child(div().text_size(px(11.5)).font_weight(gpui::FontWeight::BOLD).text_color(t.accent).child(kicker.to_uppercase()))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .min_w_0()
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_size(px(20.))
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(t.fg)
                                .child(truncated(title)),
                        )
                        .when(explicit_, |d| d.child(super::explicit(false, t))),
                )
                .children(lines),
        )
        .on_click(move |_, w, cx| on_open(w, cx))
        .into_any_element()
}

impl TidalView {
    fn head(&self, sub: Option<String>, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx);
        let logged = sources::model(cx).read(cx).tidal.status.clone();
        let mut actions: Vec<AnyElement> = vec![];
        if logged.as_ref().is_some_and(|s| s.logged_in) {
            actions.extend(self.fields(window, cx));
        }
        view_head("TIDAL", sub.map(SharedString::from), actions, &t).into_any_element()
    }

    /// Search box, link field, account button.
    fn fields(&self, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = theme(cx);
        let sf = text_input::is_focused(&self.search, window, cx);
        let lf = text_input::is_focused(&self.link, window, cx);
        let has_link = !text_input::value(&self.link, cx).trim().is_empty();
        let country = sources::model(cx).read(cx).tidal.status.as_ref().and_then(|s| s.country_code.clone());
        let link_box = div()
            .h(px(34.))
            .w(px(220.))
            .flex()
            .items_center()
            .gap(px(8.))
            .pl(px(12.))
            .pr(px(6.))
            .rounded_full()
            .border_1()
            .border_color(if lf { t.accent } else { t.border })
            .child(ic(Icon::Link, 15., if lf { t.accent } else { t.fg_2 }))
            .child(div().flex_1().min_w_0().text_color(t.fg).child(text_input::bare(&self.link, 13.5)))
            .when(self.link_busy, |d| d.child(spinner(12., &t)))
            .when(!self.link_busy && has_link, |d| {
                d.child(
                    IconButton::new("tidal-link-go", Icon::ChevronRight)
                        .size(14.)
                        .box_size(22.)
                        .title("Open link")
                        .on_click(cx.listener(|v, _, w, cx| v.submit_link(w, cx))),
                )
            });
        let account = div()
            .id("tidal-account")
            .child(IconButton::new("tidal-account-btn", Icon::User).title("TIDAL account"))
            .on_mouse_down(gpui::MouseButton::Left, move |e, _, cx| {
                cx.stop_propagation();
                let label = match &country {
                    Some(c) => format!("Logged in · {c}"),
                    None => "Logged in".into(),
                };
                state::show_menu(
                    cx,
                    e.position,
                    vec![
                        MenuItem::new(label, |_, _| {}).disabled(true),
                        MenuItem::separator(),
                        MenuItem::new("Log Out of TIDAL", |_, cx| sources::tidal_logout(cx)).icon(Icon::Close).danger(),
                    ],
                )
            });
        vec![
            div().w(px(240.)).child(text_input::filter_box(&self.search, sf, &t)).into_any_element(),
            link_box.into_any_element(),
            account.into_any_element(),
        ]
    }

    fn tabs(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx);
        let cur = match &self.page {
            Page::Fav(k) => Some(*k),
            _ => None,
        };
        let mut row = div().flex().items_center().flex_wrap().gap(px(8.)).mb(px(20.));
        for (k, label) in [
            (TidalFavoriteKind::Albums, "Albums"),
            (TidalFavoriteKind::Tracks, "Tracks"),
            (TidalFavoriteKind::Playlists, "Playlists"),
            (TidalFavoriteKind::Artists, "Artists"),
        ] {
            row = row.child(
                pill(SharedString::from(format!("tidal-tab-{}", kind_key(k))), label, cur == Some(k), &t)
                    .on_click(move |_, _, cx| state::navigate(cx, Route::Tidal { tab: Some(kind_key(k).into()), id: None })),
            );
        }
        if let Page::Search(_) = self.page {
            row = row.child(pill(
                "tidal-tab-search",
                div().flex().items_center().gap(px(6.)).child(ic(Icon::Search, 12., t.accent)).child("Search"),
                true,
                &t,
            ));
        }
        row.child(div().ml(px(8.)).text_size(t.fs(12.)).text_color(t.fg_3).child(LOSSLESS_NOTE)).into_any_element()
    }

    fn favorites(&mut self, kind: TidalFavoriteKind, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = theme(cx);
        let n = self.fav.len(kind);
        let noun = kind_key(kind);
        if n == 0 {
            if self.fav.loading || self.fav.total.is_none() && self.fav.error.is_none() {
                return vec![center_spin(Some(format!("Loading your {noun}…")), &t)];
            }
            if let Some(e) = &self.fav.error {
                let retry: Callback = {
                    let me = cx.entity().downgrade();
                    Rc::new(move |_, cx: &mut App| {
                        let _ = me.update(cx, |v, cx| v.load_fav(0, cx));
                    })
                };
                return vec![error_state(Src::Tidal, e, Some(retry), Some(login_cb()), &t)];
            }
            let (icon, title, body) = match kind {
                TidalFavoriteKind::Albums => (Icon::Albums, "No favorite albums", "Albums you add to My Collection on TIDAL show up here."),
                TidalFavoriteKind::Tracks => (Icon::Songs, "No favorite tracks", "Tracks you favorite on TIDAL show up here."),
                TidalFavoriteKind::Playlists => (Icon::Playlist, "No playlists", "Your own and favorited TIDAL playlists show up here."),
                TidalFavoriteKind::Artists => (Icon::Artists, "No favorite artists", "Artists you follow on TIDAL show up here."),
            };
            return vec![empty(Some(icon), title, Some(div().child(body).into_any_element()), &t).into_any_element()];
        }
        let has_more = self.fav.total.is_some() && !self.fav.done;
        if has_more && !self.fav.loading && self.fav.error.is_none() && near_end(&self.scroll) {
            let next = self.fav.next;
            cx.defer_in_window_or(next, |v, next, cx| v.load_fav(next, cx));
        }
        let body = match kind {
            TidalFavoriteKind::Tracks => track_list("fav", &self.fav.tracks, ListMode::List, cx),
            TidalFavoriteKind::Albums => grid(self.width, self.fav.albums.iter().map(|a| album_tile("fav", a, cx)).collect()),
            TidalFavoriteKind::Playlists => grid(self.width, self.fav.playlists.iter().map(|p| playlist_tile("fav", p, cx)).collect()),
            TidalFavoriteKind::Artists => grid(self.width, self.fav.artists.iter().map(|a| artist_tile("fav", a, &t)).collect()),
        };
        let me = cx.entity().downgrade();
        let more: Callback = Rc::new(move |_, cx: &mut App| {
            let _ = me.update(cx, |v, cx| {
                let off = if v.fav.error.is_some() && v.fav.len(kind) == 0 { 0 } else { v.fav.next };
                v.load_fav(off, cx)
            });
        });
        vec![body, load_more(has_more, self.fav.loading, self.fav.error.is_some(), more, n, self.fav.total.map(|x| x as usize), noun, &t)]
    }

    fn search_page(&mut self, q: &str, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = theme(cx);
        if q.is_empty() {
            return vec![
                empty(
                    Some(Icon::Search),
                    "Search TIDAL",
                    Some(div().child("Find artists, albums, tracks and playlists in the TIDAL catalog.").into_any_element()),
                    &t,
                )
                .into_any_element(),
            ];
        }
        let Some(d) = &self.found.data else {
            if let Some(e) = &self.found.error {
                return vec![error_state(Src::Tidal, e, Some(self.reload_cb(cx)), Some(login_cb()), &t)];
            }
            return vec![center_spin(Some(format!("Searching for “{q}”…")), &t)];
        };
        if d.artists.is_empty() && d.albums.is_empty() && d.tracks.is_empty() && d.playlists.is_empty() {
            return vec![
                empty(
                    Some(Icon::Search),
                    format!("No results for “{q}”"),
                    Some(div().child("Check the spelling or try fewer words. You can also paste a TIDAL link.").into_any_element()),
                    &t,
                )
                .into_any_element(),
            ];
        }
        let mut out = vec![];
        if let Some(card) = top_result(d, cx) {
            out.push(section_title("Top Result", None, &t));
            out.push(card);
        }
        if !d.artists.is_empty() {
            out.push(section_title("Artists", None, &t));
            out.push(
                div()
                    .id("tidal-artist-row")
                    .flex()
                    .gap(px(20.))
                    .overflow_x_scroll()
                    .pb(px(8.))
                    .children(d.artists.iter().map(|a| div().w(px(132.)).flex_none().child(artist_tile("sr", a, &t))))
                    .into_any_element(),
            );
        }
        if !d.albums.is_empty() {
            out.push(section_title("Albums, EPs & Singles", None, &t));
            out.push(grid(self.width, d.albums.iter().map(|a| album_tile("sr", a, cx)).collect()));
        }
        if !d.tracks.is_empty() {
            let all = self.all_tracks;
            let toggle = (d.tracks.len() > TRACKS_COLLAPSED).then(|| {
                button("tidal-all-tracks", if all { "Show Less".to_string() } else { format!("Show All {}", d.tracks.len()) })
                    .small()
                    .ghost()
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.all_tracks = !v.all_tracks;
                        cx.notify()
                    }))
                    .into_any_element()
            });
            out.push(section_title("Tracks", toggle, &t));
            let shown = if all { &d.tracks[..] } else { &d.tracks[..d.tracks.len().min(TRACKS_COLLAPSED)] };
            out.push(track_list("sr", shown, ListMode::List, cx));
        }
        if !d.playlists.is_empty() {
            out.push(section_title("Playlists", None, &t));
            out.push(grid(self.width, d.playlists.iter().map(|p| playlist_tile("sr", p, cx)).collect()));
        }
        out
    }

    fn reload_cb(&self, cx: &mut Context<Self>) -> Callback {
        let me = cx.entity().downgrade();
        Rc::new(move |_, cx: &mut App| {
            let _ = me.update(cx, |v, cx| v.refresh(false, cx));
        })
    }

    fn album_page(&mut self, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = theme(cx);
        let Some(d) = &self.album.data else { return self.pending(&self.album.error, cx) };
        let a = &d.album;
        let tracks = &d.tracks;
        let keys = sources::tidal_album_keys(&a.id, a.upc.as_deref());
        let queue = sources::queue_state(&keys, a.queue, cx);
        let job = queue.and_then(|_| sources::queue_job(&keys, cx));
        let ty = release_type(&a.kind, a.number_of_tracks);
        let missing = if a.badge.status == InLibraryStatus::Partial { a.badge.total.saturating_sub(a.badge.have) } else { 0 };
        let unavailable = tracks.iter().filter(|x| !x.streamable).count();
        let total_sec = if a.duration_sec > 0. { a.duration_sec } else { tracks.iter().map(|x| x.duration_sec).sum() };
        let n = if a.number_of_tracks > 0 { a.number_of_tracks as usize } else { tracks.len() };
        let info = join_dot([
            a.year.map(|y| y.to_string()),
            Some(format::plural(n as u64, "song")),
            (total_sec > 0.).then(|| format::long_duration((total_sec * 1000.) as u64)),
            (a.number_of_volumes > 1).then(|| format!("{} discs", a.number_of_volumes)),
        ]);
        let mut chips = vec![];
        if let Some((label, kind, tip)) = quality_chip(a.quality.as_deref(), &a.media_tags) {
            chips.push(div().id("tidal-q").child(src_chip(label, kind, &t)).tooltip(crate::ui::tooltip(tip)).into_any_element());
        }
        chips.extend(lib_badge(&a.badge, queue, false, &t));
        if unavailable > 0 {
            chips.push(src_chip(format!("{} unavailable", format::plural(unavailable as u64, "track")), ChipKind::Warn, &t));
        }
        let mut actions = vec![];
        if queue.is_none() {
            let a2 = a.clone();
            actions.push(big_download(
                "tidal-album-dl",
                Some(&a.badge),
                if a.badge.status == InLibraryStatus::InLibrary { "Download" } else { "Download Album" },
                None,
                move |cx| download_album(cx, &a2, false),
            ));
            if missing > 0 {
                let a2 = a.clone();
                actions.push(big_download("tidal-album-missing", None, &format!("Download {missing} Missing"), Some(false), move |cx| {
                    download_album(cx, &a2, true)
                }));
            }
        }
        let a3 = a.clone();
        actions.push(more_button(
            "tidal-album-more",
            Rc::new(move || {
                let mut v = vec![];
                if let Some(ar) = a3.artists.first() {
                    let id = ar.id.clone();
                    v.push(MenuItem::new("Go to Artist", move |_, cx| open_artist(cx, &id)).icon(Icon::Artists));
                }
                v.extend(link_items(Some(a3.url.clone()), "TIDAL"));
                v
            }),
        ));
        let mut h = SrcHero::new(a.cover.clone(), format!("{ty} · TIDAL"), a.title.clone());
        h.explicit = a.explicit;
        h.sub = Some(artist_links("alh", &a.artists, &a.artist, &t));
        h.info = vec![info];
        h.chips = chips;
        h.actions = actions;
        h.progress = job_progress(job.as_ref(), &t);
        let released = a.release_date.as_deref().and_then(long_date).map(|d| format!("Released {d}"));
        vec![
            src_hero(h, window, &t),
            track_list("al", tracks, ListMode::Album(&a.artist), cx),
            div()
                .mt(px(20.))
                .flex()
                .flex_col()
                .gap(px(4.))
                .children(released.map(|r| note(r, &t)))
                .child(note(
                    "Downloads as LOSSLESS 16-bit/44.1 kHz FLAC, transcoded to your library format with the FLAC master archived.",
                    &t,
                ))
                .into_any_element(),
        ]
    }

    fn pending(&self, error: &Option<SourceError>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = theme(cx);
        match error {
            Some(e) => vec![error_state(Src::Tidal, e, Some(self.reload_cb(cx)), Some(login_cb()), &t)],
            None => vec![center_spin(None, &t)],
        }
    }

    fn artist_page(&mut self, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = theme(cx);
        let Some(d) = &self.artist.data else { return self.pending(&self.artist.error, cx) };
        let all: Vec<&TidalAlbumSummary> = d.albums.iter().chain(&d.eps_and_singles).chain(&d.compilations).collect();
        let in_lib = all.iter().filter(|a| a.badge.status == InLibraryStatus::InLibrary).count();
        let partial = all.iter().filter(|a| a.badge.status == InLibraryStatus::Partial).count();
        let info = join_dot([
            Some(format::plural(d.albums.len() as u64, "album")),
            (!d.eps_and_singles.is_empty()).then(|| {
                let n = d.eps_and_singles.len();
                if n == 1 { "1 EP or single".to_string() } else { format!("{n} EPs & singles") }
            }),
        ]);
        let lib = [(in_lib > 0).then(|| format!("{in_lib} in your library")), (partial > 0).then(|| format!("{partial} partially"))]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(", ");
        let url = d.artist.url.clone();
        let mut h = SrcHero::new(d.artist.picture.clone(), "Artist · TIDAL", d.artist.name.clone());
        h.round = true;
        h.info = vec![info, lib];
        h.actions = vec![more_button("tidal-artist-more", Rc::new(move || link_items(Some(url.clone()), "TIDAL")))];
        let mut out = vec![src_hero(h, window, &t)];
        if all.is_empty() {
            out.push(
                empty(
                    Some(Icon::Albums),
                    "No releases",
                    Some(div().child("TIDAL lists no releases for this artist in your region.").into_any_element()),
                    &t,
                )
                .into_any_element(),
            );
        }
        for (title, list, p) in
            [("Albums", &d.albums, "aa"), ("EPs & Singles", &d.eps_and_singles, "ae"), ("Compilations", &d.compilations, "ac")]
        {
            if list.is_empty() {
                continue;
            }
            out.push(section_title(title, Some(count_aside(list.len(), &t)), &t));
            out.push(grid(self.width, list.iter().map(|a| album_tile(p, a, cx)).collect()));
        }
        out
    }

    fn playlist_page(&mut self, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = theme(cx);
        let Some(d) = &self.playlist.data else { return self.pending(&self.playlist.error, cx) };
        let p = &d.playlist;
        let tracks = &d.tracks;
        let key_sets: Vec<Vec<String>> =
            tracks.iter().map(|x| sources::tidal_track_keys(&x.id, x.album.as_ref().map(|a| a.id.as_str()))).collect();
        let (queued, running) = sources::queue_counts(&key_sets, cx);
        let pseudo = sources::queue_state(&[sources::tidal_playlist_key(&p.uuid)], p.queue, cx);
        let busy = queued + running;
        let active = running > 0 || busy > 0 || pseudo.is_some();
        let unavailable = tracks.iter().filter(|x| !x.streamable).count();
        let total_sec = if p.duration_sec > 0. { p.duration_sec } else { tracks.iter().map(|x| x.duration_sec).sum() };
        let n = if p.number_of_tracks > 0 { p.number_of_tracks as usize } else { tracks.len() };
        let mut chips = vec![];
        if let Some(b) = &p.badge {
            chips.extend(lib_badge(b, None, false, &t));
        }
        if busy > 0 {
            chips.push(
                super::lib_badge(
                    &missing_badge(),
                    Some(if running > 0 { valence_sources::QueueState::Running } else { valence_sources::QueueState::Queued }),
                    false,
                    &t,
                )
                .map(|b| {
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .child(b)
                        .child(div().text_size(px(11.)).text_color(t.accent).child(format::plural(busy as u64, "track")))
                        .into_any_element()
                })
                .unwrap_or_else(|| div().into_any_element()),
            );
        } else if let Some(q) = pseudo {
            chips.extend(lib_badge(p.badge.as_ref().unwrap_or(&missing_badge()), Some(q), false, &t));
        }
        if unavailable > 0 {
            chips.push(src_chip(format!("{} unavailable", format::plural(unavailable as u64, "track")), ChipKind::Warn, &t));
        }
        let mut actions = vec![];
        if !active {
            let (uuid, title) = (p.uuid.clone(), p.title.clone());
            let me = cx.entity().downgrade();
            actions.push(big_download("tidal-pl-dl", p.badge.as_ref(), "Download Playlist", None, move |cx| {
                let me = me.clone();
                // The .m3u8 mirror and badges changed: re-read quietly.
                sources::tidal_download_playlist(
                    cx,
                    uuid.clone(),
                    title.clone(),
                    Some(Box::new(move |cx: &mut App| {
                        let _ = me.update(cx, |v, cx| v.refresh(true, cx));
                    })),
                )
            }));
        }
        let url = p.url.clone();
        actions.push(more_button(
            "tidal-pl-more",
            Rc::new(move || {
                let u = url.clone();
                vec![MenuItem::new("Copy TIDAL Link", move |_, cx| sources::copy_link(cx, Some(&u))).icon(Icon::Link)]
            }),
        ));
        let mut h = SrcHero::new(p.image.clone(), "Playlist · TIDAL", p.title.clone());
        h.sub = p.creator.clone().map(|c| div().text_color(t.fg_2).font_weight(gpui::FontWeight::NORMAL).child(c).into_any_element());
        h.desc = p.description.clone();
        h.info = vec![join_dot([
            Some(format::plural(n as u64, "song")),
            (total_sec > 0.).then(|| format::long_duration((total_sec * 1000.) as u64)),
        ])];
        h.chips = chips;
        h.actions = actions;
        h.note = Some(
            "Downloads every track that isn’t already in your library (one job per track) and writes a relative .m3u8 playlist into your library, so the playlist travels with your files."
                .into(),
        );
        vec![src_hero(h, window, &t), track_list("pl", tracks, ListMode::List, cx)]
    }
}

fn top_result(d: &TidalSearchResult, cx: &App) -> Option<AnyElement> {
    let t = theme(cx);
    let hit = d.top_hit.as_ref()?;
    match hit.kind {
        TidalLinkKind::Artist => {
            let a = d.artists.iter().find(|x| x.id == hit.id)?;
            let id = a.id.clone();
            Some(top_card(
                "tidal-top",
                a.picture.clone(),
                true,
                "Artist",
                a.name.clone(),
                false,
                vec![],
                Rc::new(move |_, cx: &mut App| open_artist(cx, &id)),
                &t,
            ))
        }
        TidalLinkKind::Album => {
            let a = d.albums.iter().find(|x| x.id == hit.id)?;
            let keys = sources::tidal_album_keys(&a.id, a.upc.as_deref());
            let queue = sources::queue_state(&keys, a.queue, cx);
            let a2 = a.clone();
            let id = a.id.clone();
            let lines = vec![
                div()
                    .flex()
                    .items_center()
                    .min_w_0()
                    .text_color(t.fg_2)
                    .child(artist_links("top", &a.artists, &a.artist, &t))
                    .when_some(a.year, |d, y| d.child(format!(" · {y}")))
                    .into_any_element(),
                div()
                    .mt(px(6.))
                    .w(px(220.))
                    .child(download_control(
                        "tidal-top-dl",
                        Some(&a.badge),
                        queue,
                        false,
                        "Download Album",
                        Icon::Download,
                        move |cx| download_album(cx, &a2, false),
                        &t,
                    ))
                    .into_any_element(),
            ];
            Some(top_card(
                "tidal-top",
                a.cover.clone(),
                false,
                release_type(&a.kind, a.number_of_tracks),
                a.title.clone(),
                a.explicit,
                lines,
                Rc::new(move |_, cx: &mut App| open_album(cx, &id)),
                &t,
            ))
        }
        TidalLinkKind::Track => {
            let tr = d.tracks.iter().find(|x| x.id == hit.id)?;
            let keys = sources::tidal_track_keys(&tr.id, tr.album.as_ref().map(|a| a.id.as_str()));
            let queue = sources::queue_state(&keys, tr.queue, cx);
            let t2 = tr.clone();
            let album_id = tr.album.as_ref().map(|a| a.id.clone());
            let control = if tr.streamable {
                download_control(
                    "tidal-top-dl",
                    Some(&track_badge(tr.in_library)),
                    queue,
                    false,
                    "Download Track",
                    Icon::Download,
                    move |cx| download_track(cx, &t2),
                    &t,
                )
            } else {
                src_chip("Unavailable", ChipKind::Plain, &t)
            };
            let lines = vec![
                div()
                    .flex()
                    .items_center()
                    .min_w_0()
                    .text_color(t.fg_2)
                    .child(artist_links("top", &tr.artists, &tr.artist, &t))
                    .when_some(tr.album.as_ref(), |d, a| {
                        d.child(div().min_w_0().overflow_hidden().whitespace_nowrap().child(truncated(format!(" · {}", a.title))))
                    })
                    .into_any_element(),
                div().mt(px(6.)).w(px(220.)).child(control).into_any_element(),
            ];
            Some(top_card(
                "tidal-top",
                tr.album.as_ref().and_then(|a| a.cover.clone()),
                false,
                "Track",
                tr.title.clone(),
                tr.explicit,
                lines,
                Rc::new(move |_, cx: &mut App| {
                    if let Some(id) = &album_id {
                        open_album(cx, id)
                    }
                }),
                &t,
            ))
        }
        TidalLinkKind::Playlist => {
            let p = d.playlists.iter().find(|x| x.uuid == hit.id)?;
            let id = p.uuid.clone();
            let line = join_dot([p.creator.clone(), Some(format::plural(p.number_of_tracks as u64, "track"))]);
            Some(top_card(
                "tidal-top",
                p.image.clone(),
                false,
                "Playlist",
                p.title.clone(),
                false,
                vec![div().text_color(t.fg_2).child(line).into_any_element()],
                Rc::new(move |_, cx: &mut App| open_playlist(cx, &id)),
                &t,
            ))
        }
        _ => None,
    }
}

/// Valence downloads LOSSLESS (16-bit/44.1 kHz FLAC) whatever higher tier TIDAL offers.
fn quality_chip(quality: Option<&str>, tags: &[String]) -> Option<(&'static str, ChipKind, &'static str)> {
    let q = quality.unwrap_or("").to_ascii_uppercase();
    let has = |s: &str| tags.iter().any(|x| x == s);
    if q == "HI_RES_LOSSLESS" || q == "HI_RES" || has("HIRES_LOSSLESS") {
        return Some(("Lossless", ChipKind::Accent, "TIDAL offers Hi-Res for this release; Valence downloads 16-bit/44.1 kHz FLAC"));
    }
    if q == "LOSSLESS" || has("LOSSLESS") {
        return Some(("Lossless", ChipKind::Accent, "Downloads as 16-bit/44.1 kHz FLAC"));
    }
    match q.as_str() {
        "HIGH" => Some(("AAC 320", ChipKind::Warn, "TIDAL only offers a lossy AAC stream for this release")),
        "LOW" => Some(("AAC 96", ChipKind::Warn, "TIDAL only offers a low-quality AAC stream for this release")),
        _ => None,
    }
}

/// "2024-03-01" → "March 1, 2024".
pub fn long_date(s: &str) -> Option<String> {
    const M: [&str; 12] =
        ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    let mut it = s.get(..10)?.split('-');
    let y: i32 = it.next()?.parse().ok()?;
    let m: usize = it.next()?.parse().ok()?;
    let d: u32 = it.next()?.parse().ok()?;
    Some(format!("{} {d}, {y}", M.get(m.checked_sub(1)?)?))
}

impl Render for TidalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let probe = width_probe(cx.entity(), |v: &mut Self| &mut v.width);
        if sources::service(cx).is_none() {
            return frame("tidal", &self.scroll, vec![self.head(None, window, cx), no_service(Icon::Wave, "TIDAL", &t)], cx);
        }
        let session = {
            let m = sources::model(cx).read(cx);
            (m.tidal.status.clone(), m.tidal.error.clone(), m.tidal.logging_in)
        };
        let (status, error, logging_in) = session;
        let Some(status) = status else {
            let body = match error {
                Some(e) => error_state(Src::Tidal, &e, Some(Rc::new(|_, cx: &mut App| sources::refresh_tidal(cx))), None, &t),
                None => center_spin(None, &t),
            };
            return frame("tidal", &self.scroll, vec![self.head(None, window, cx), body], cx);
        };
        if !status.logged_in {
            let mut out = vec![self.head(None, window, cx)];
            out.extend(pause_banner(Src::Tidal, false, Some(login_cb()), cx));
            out.push(
                empty(
                    Some(Icon::Wave),
                    "Log in to TIDAL",
                    Some(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(14.))
                            .child("Browse your TIDAL favorites, search the catalog and download albums, tracks and playlists into your library — one release at a time, only when you click Download.")
                            .child(note(LOSSLESS_NOTE, &t))
                            .child(
                                button("tidal-login", if logging_in { "Waiting for TIDAL login…" } else { "Log in to TIDAL" })
                                    .primary()
                                    .disabled(logging_in)
                                    .on_click(|_, _, cx| sources::tidal_login(cx)),
                            )
                            .into_any_element(),
                    ),
                    &t,
                )
                .into_any_element(),
            );
            return frame("tidal", &self.scroll, out, cx);
        }
        let detail = matches!(self.page, Page::Album(_) | Page::Artist(_) | Page::Playlist(_));
        let mut out: Vec<AnyElement> = vec![];
        if detail {
            out.push(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .mt(px(4.))
                    .mb(px(4.))
                    .child(
                        button("tidal-home", "TIDAL")
                            .ghost()
                            .small()
                            .icon(Icon::Wave)
                            .on_click(|_, _, cx| state::navigate(cx, Route::tidal())),
                    )
                    .child(div().flex_1())
                    .children(self.fields(window, cx))
                    .into_any_element(),
            );
        } else {
            let sub = match &self.page {
                Page::Search(q) if !q.is_empty() => format!("Results for “{q}”"),
                Page::Search(_) => "Search the TIDAL catalog".into(),
                _ => "Your TIDAL favorites".into(),
            };
            out.push(self.head(Some(sub), window, cx));
        }
        out.extend(pause_banner(Src::Tidal, true, Some(login_cb()), cx));
        if !detail {
            out.push(self.tabs(cx));
        }
        let body = match self.page.clone() {
            Page::Fav(k) => self.favorites(k, cx),
            Page::Search(q) => self.search_page(&q, cx),
            Page::Album(_) => self.album_page(window, cx),
            Page::Artist(_) => self.artist_page(window, cx),
            Page::Playlist(_) => self.playlist_page(window, cx),
        };
        out.push(div().relative().w_full().child(probe).children(body).into_any_element());
        frame("tidal", &self.scroll, out, cx)
    }
}

trait DeferExt<V> {
    fn defer_in_window_or<A: 'static>(&mut self, a: A, f: fn(&mut V, A, &mut Context<V>));
}

impl<V: 'static> DeferExt<V> for Context<'_, V> {
    /// Runs `f` after the current frame (the next page loads once the list has drawn).
    fn defer_in_window_or<A: 'static>(&mut self, a: A, f: fn(&mut V, A, &mut Context<V>)) {
        let me = self.entity().downgrade();
        self.defer(move |cx| {
            let _ = me.update(cx, |v, cx| f(v, a, cx));
        });
    }
}
