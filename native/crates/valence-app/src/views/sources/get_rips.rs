//! Get Rips (port of `views/rips/GetRipsView.tsx` + `YoutubeTab.tsx`): the download side of the
//! SiIvaGunner section. Albums (highquality.rip) and SGFR list the official Google Drive mirrors with
//! in-library badges; YouTube syncs your playlist into one album per channel season.
//!
//! Route `Hqrip { tab }`: "albums" (default), "sgfr" or "youtube".

use std::rc::Rc;

use gpui::{
    AnyElement, App, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::input::{InputEvent, InputState};
use serde_json::Value;
use valence_core::model::InLibraryStatus;
use valence_sources::{
    hqrip::{HqrCatalog, HqrCollection, HqrRelease, HqrSgfrType, parse::DriveFormat},
    youtube::{
        YoutubeEntryState,
        service::{AUTOSYNC_KEY, PLAYLIST_KEY},
    },
};

use super::{
    Remote, Tile, center_spin, download_control, error_state, fetch, grid, load_more, near_end, no_service, observe_sources,
    on_library_change, pause_banner, src_chip, tile, width_probe,
};
use crate::{
    format,
    sources::{self, Src},
    state::{self, Confirm, MenuItem, Route, ToastKind, app_state},
    theme::theme,
    ui::{Icon, IconButton, button, empty, pill, spinner, text_input, view_head},
    views::{frame, import::ChipKind},
};

const STEP: usize = 120;
const YT_STEP: usize = 200;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Albums,
    Sgfr,
    Youtube,
}

impl Tab {
    fn parse(s: Option<&str>) -> Tab {
        match s {
            Some("sgfr") => Tab::Sgfr,
            Some("youtube") => Tab::Youtube,
            _ => Tab::Albums,
        }
    }
    fn key(self) -> &'static str {
        match self {
            Tab::Albums => "albums",
            Tab::Sgfr => "sgfr",
            Tab::Youtube => "youtube",
        }
    }
    fn collection(self) -> HqrCollection {
        if self == Tab::Sgfr { HqrCollection::Sgfr } else { HqrCollection::SiIvaGunner }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    All,
    Missing,
    InLibrary,
    /// YouTube only: other channels and unavailable videos.
    Skipped,
}

fn go_tab(cx: &mut App, tab: Tab) {
    let r = Route::Hqrip { tab: Some(tab.key().to_string()) };
    app_state(cx).update(cx, |s, cx| s.go(r, true, cx));
}

/// "SiIvaGunner's Highest Quality Rips: Volume 🔥" → ("Volume 🔥", series), so tiles don't all truncate alike.
pub fn tile_title(title: &str) -> (String, Option<String>) {
    if let Some(i) = title.find(": ")
        && i > 0
        && title[..i].to_lowercase().contains("highest quality rips")
    {
        return (title[i + 2..].to_string(), Some(title[..i].to_string()));
    }
    (title.to_string(), None)
}

fn format_label(f: DriveFormat) -> &'static str {
    match f {
        DriveFormat::Flac => "FLAC",
        DriveFormat::Mp3 => "MP3",
        DriveFormat::Ogg => "OGG",
    }
}

fn folder_of(r: &HqrRelease) -> Option<String> {
    r.format.and_then(|f| r.folders.get(f).cloned())
}

fn download(cx: &mut App, r: &HqrRelease) {
    sources::rips_download(cx, r.id.clone(), r.title.clone())
}

fn release_menu(r: &HqrRelease) -> Vec<MenuItem> {
    let r2 = r.clone();
    let folder = folder_of(r).map(|f| sources::drive_folder_url(&f));
    let (f1, f2) = (folder.clone(), folder.clone());
    let mut v = vec![
        MenuItem::new(if r.badge.status == InLibraryStatus::InLibrary { "Download Again" } else { "Download" }, move |_, cx| {
            download(cx, &r2)
        })
        .icon(Icon::Download)
        .disabled(r.format.is_none()),
        MenuItem::separator(),
        MenuItem::new("Open Google Drive Folder", move |_, cx| sources::open_link(cx, f1.as_deref()))
            .icon(Icon::Link)
            .disabled(folder.is_none()),
    ];
    if let Some(bc) = r.bandcamp_url.clone() {
        v.push(MenuItem::new("Open on Bandcamp", move |_, cx| sources::open_link(cx, Some(&bc))).icon(Icon::Link));
    }
    v.push(
        MenuItem::new("Copy Drive Link", move |_, cx| {
            if let Some(u) = &f2 {
                sources::copy_link(cx, Some(u))
            }
        })
        .icon(Icon::Link)
        .disabled(folder.is_none()),
    );
    v
}

fn release_tile(r: &HqrRelease, cx: &App) -> AnyElement {
    let t = theme(cx);
    let (title, series) = tile_title(&r.title);
    let sub = super::join_dot([
        series,
        r.catalog_number.clone(),
        match r.sgfr_type {
            Some(HqrSgfrType::Single) => Some("Single".into()),
            Some(HqrSgfrType::Soundtrack) => Some("Compilation".into()),
            _ => None,
        },
        r.track_count.filter(|n| *n > 0).map(|n| format::plural(n as u64, "track")),
        r.format.map(|f| format_label(f).to_string()),
    ]);
    let footer = match r.format {
        Some(_) => {
            let queue = sources::queue_state(std::slice::from_ref(&r.id), r.queue, cx);
            let r2 = r.clone();
            download_control(
                format!("hqr-dl-{}", r.id),
                Some(&r.badge),
                queue,
                false,
                "Download Album",
                Icon::Download,
                move |cx| download(cx, &r2),
                &t,
            )
        }
        None => src_chip("No download", ChipKind::Plain, &t),
    };
    let r2 = r.clone();
    tile(
        Tile {
            sub: Some(sub),
            footer: Some(footer),
            menu: Some(Rc::new(move || release_menu(&r2))),
            ..Tile::new(format!("hqr-{}", r.id), r.cover.clone(), title)
        },
        &t,
    )
}

fn entry_state(s: YoutubeEntryState) -> (&'static str, ChipKind) {
    match s {
        YoutubeEntryState::InLibrary => ("In Library", ChipKind::Ok),
        YoutubeEntryState::Arriving => ("Syncing from another device", ChipKind::Accent),
        YoutubeEntryState::Queued => ("Queued", ChipKind::Accent),
        YoutubeEntryState::Running => ("Downloading", ChipKind::Accent),
        YoutubeEntryState::Missing => ("Not downloaded", ChipKind::Plain),
        YoutubeEntryState::NotSiivagunner => ("Other channel", ChipKind::Warn),
        YoutubeEntryState::Unavailable => ("Unavailable", ChipKind::Warn),
    }
}

pub struct GetRipsView {
    scroll: ScrollHandle,
    tab: Tab,
    width: f32,
    filter: Entity<InputState>,
    playlist: Entity<InputState>,
    playlist_err: Option<&'static str>,
    text: String,
    scope: Scope,
    kind: Option<HqrSgfrType>,
    shown: usize,
    rev: u64,
    catalog: Remote<HqrCatalog>,
    force: bool,
    confirming: bool,
    dup_loading: bool,
    _subs: Vec<Subscription>,
}

impl GetRipsView {
    pub fn new(tab: Option<String>, scroll: ScrollHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let tab = Tab::parse(tab.as_deref());
        let filter = text_input::new_state(window, cx, "Filter albums", "");
        let url = state::app_state(cx).read(cx).setting_str(PLAYLIST_KEY, "");
        let playlist = text_input::new_state(window, cx, "Paste your public SiIvaGunner playlist link (youtube.com/playlist?list=…)", &url);
        let subs = vec![
            cx.subscribe_in(&filter, window, |this, s, ev: &InputEvent, _, cx| {
                if let InputEvent::Change = ev {
                    this.text = text_input::value(s, cx);
                    this.shown = STEP;
                }
                cx.notify()
            }),
            cx.subscribe_in(&playlist, window, |this, s, ev: &InputEvent, _, cx| {
                match ev {
                    InputEvent::PressEnter { .. } | InputEvent::Blur => this.commit_playlist(text_input::value(s, cx), cx),
                    InputEvent::Change => this.playlist_err = None,
                    _ => {}
                }
                cx.notify()
            }),
        ];
        observe_sources(cx);
        // Folder details (track counts, covers) arrive in the background as catalog-updated events.
        cx.observe(&sources::model(cx), |this: &mut Self, m, cx| {
            let rev = m.read(cx).rips_rev;
            if rev != this.rev {
                this.rev = rev;
                if this.tab != Tab::Youtube {
                    this.load(true, cx);
                }
            }
        })
        .detach();
        on_library_change(cx, 1500, |this, cx| {
            if this.tab != Tab::Youtube {
                this.load(true, cx)
            }
        });
        crate::views::common::set_header(None, false, Some("Get Rips".into()), None, cx);
        let rev = sources::model(cx).read(cx).rips_rev;
        let mut v = GetRipsView {
            scroll,
            tab,
            width: 800.,
            filter,
            playlist,
            playlist_err: None,
            text: String::new(),
            scope: Scope::All,
            kind: None,
            shown: STEP,
            rev,
            catalog: Remote::default(),
            force: false,
            confirming: false,
            dup_loading: false,
            _subs: subs,
        };
        if tab != Tab::Youtube {
            v.load(false, cx);
        }
        v
    }

    fn load(&mut self, quiet: bool, cx: &mut Context<Self>) {
        let refresh = std::mem::take(&mut self.force);
        fetch(self, cx, |v| &mut v.catalog, quiet, move |s| s.rips.catalog(refresh));
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        self.force = true;
        self.load(false, cx);
    }

    fn commit_playlist(&mut self, v: String, cx: &mut Context<Self>) {
        let v = v.trim().to_string();
        if let Some(e) = sources::playlist_error(&v) {
            self.playlist_err = Some(e);
            return;
        }
        self.playlist_err = None;
        let cur = state::app_state(cx).read(cx).setting_str(PLAYLIST_KEY, "");
        if cur == v {
            return;
        }
        let val = if v.is_empty() { Value::Null } else { Value::String(v) };
        app_state(cx).update(cx, |s, cx| s.set_setting(PLAYLIST_KEY, val, cx));
    }

    fn releases<'a>(&self, c: &'a HqrCatalog) -> Vec<&'a HqrRelease> {
        let col = self.tab.collection();
        c.releases.iter().filter(|r| r.collection == col).collect()
    }

    fn missing<'a>(releases: &[&'a HqrRelease], cx: &App) -> Vec<&'a HqrRelease> {
        releases
            .iter()
            .copied()
            .filter(|r| r.format.is_some() && r.badge.status != InLibraryStatus::InLibrary && !sources::is_active(&r.id, cx))
            .collect()
    }

    fn confirm_all(&mut self, cx: &mut Context<Self>) {
        let Some(c) = &self.catalog.data else { return };
        let releases = self.releases(c);
        let n = Self::missing(&releases, cx).len();
        if n == 0 || self.confirming {
            return;
        }
        let ids: Vec<String> = releases.iter().map(|r| r.id.clone()).collect();
        let collection = self.tab.collection();
        let me = cx.entity().downgrade();
        state::confirm(
            cx,
            Confirm {
                title: format!("Download every missing {}?", if collection == HqrCollection::Sgfr { "SGFR release" } else { "rip album" }).into(),
                body: vec![
                    format!(
                        "Valence will queue {} from Google Drive, one at a time. The FLAC versions are large (a Highest Quality Rips volume is over 10 GB): MP3 320 copies go to your library and the FLAC masters to your lossless archive.",
                        format::plural(n as u64, "album")
                    )
                    .into(),
                    "If Drive limits downloads, Valence waits and retries; follow progress in Import.".into(),
                ],
                ok: format!("Download {}", format::plural(n as u64, "Album")).into(),
                ok_icon: Some(Icon::Download),
                on_ok: Rc::new(move |_, cx: &mut App| {
                    let me = me.clone();
                    let _ = me.update(cx, |v, cx| {
                        v.confirming = true;
                        cx.notify()
                    });
                    sources::rips_download_all(
                        cx,
                        collection,
                        ids.clone(),
                        Box::new(move |cx| {
                            let _ = me.update(cx, |v, cx| {
                                v.confirming = false;
                                cx.notify()
                            });
                        }),
                    )
                }),
            },
        );
    }

    fn head(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx);
        let tabs = div()
            .flex()
            .gap(px(6.))
            .children([(Tab::Albums, "Albums"), (Tab::Sgfr, "SGFR"), (Tab::Youtube, "YouTube")].map(|(tab, label)| {
                let on = self.tab == tab;
                pill(SharedString::from(format!("rips-tab-{label}")), label, on, &t)
                    .on_click(move |_, _, cx| {
                        if !on {
                            go_tab(cx, tab)
                        }
                    })
                    .into_any_element()
            }))
            .into_any_element();
        view_head("Get Rips", Some("Official SiIvaGunner mirrors and your YouTube playlist".into()), vec![tabs], &t).into_any_element()
    }

    fn scope_pills(&self, options: &[(Scope, &'static str)], cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx);
        div()
            .flex()
            .gap(px(6.))
            .children(options.iter().map(|&(s, label)| {
                pill(SharedString::from(format!("rips-scope-{label}")), label, self.scope == s, &t)
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.scope = s;
                        v.shown = STEP;
                        cx.notify()
                    }))
                    .into_any_element()
            }))
            .into_any_element()
    }

    fn catalog_page(&mut self, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = theme(cx);
        let mut out = vec![];
        out.extend(pause_banner(Src::Hqrip, true, None, cx));
        let Some(c) = &self.catalog.data else {
            match self.catalog.error.clone() {
                Some(e) => {
                    let me = cx.entity().downgrade();
                    out.push(error_state(
                        Src::Hqrip,
                        &e,
                        Some(Rc::new(move |_, cx: &mut App| {
                            let _ = me.update(cx, |v, cx| v.reload(cx));
                        })),
                        None,
                        &t,
                    ))
                }
                None => out.push(center_spin(Some("Reading the rip album index…".into()), &t)),
            }
            return out;
        };
        let sgfr = self.tab == Tab::Sgfr;
        let releases = self.releases(c);
        let words = self.text.trim().to_lowercase();
        let shown: Vec<&HqrRelease> = releases
            .iter()
            .copied()
            .filter(|r| {
                (words.is_empty()
                    || r.title.to_lowercase().contains(&words)
                    || r.catalog_number.as_deref().is_some_and(|c| c.to_lowercase().contains(&words)))
                    && match self.scope {
                        Scope::InLibrary => r.badge.status != InLibraryStatus::Missing,
                        Scope::Missing => r.badge.status != InLibraryStatus::InLibrary,
                        _ => true,
                    }
                    && (!sgfr || self.kind.is_none() || r.sgfr_type == self.kind)
            })
            .collect();
        let in_lib = releases.iter().filter(|r| r.badge.status == InLibraryStatus::InLibrary).count();
        let missing = Self::missing(&releases, cx).len();
        let (fetched_at, index_err, loading) = (c.fetched_at, c.error.clone(), self.catalog.loading);

        // Toolbar
        let focused = text_input::is_focused(&self.filter, window, cx);
        let mut bar = div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap(px(10.))
            .mb(px(20.))
            .child(div().w(px(240.)).child(text_input::filter_box(&self.filter, focused, &t)))
            .child(self.scope_pills(&[(Scope::All, "All"), (Scope::Missing, "Missing"), (Scope::InLibrary, "In Library")], cx));
        if sgfr {
            bar = bar.child(div().w(px(1.)).h(px(20.)).bg(t.sep)).child(
                div().flex().gap(px(6.)).children(
                    [
                        (None, "All"),
                        (Some(HqrSgfrType::Album), "Albums"),
                        (Some(HqrSgfrType::Single), "Singles"),
                        (Some(HqrSgfrType::Soundtrack), "Compilations"),
                    ]
                    .map(|(k, label)| {
                        pill(SharedString::from(format!("rips-kind-{label}")), label, self.kind == k, &t)
                            .on_click(cx.listener(move |v, _, _, cx| {
                                v.kind = k;
                                v.shown = STEP;
                                cx.notify()
                            }))
                            .into_any_element()
                    }),
                ),
            );
        }
        let count = format!(
            "{}{}{}",
            format::plural(releases.len() as u64, if sgfr { "release" } else { "album" }),
            if in_lib > 0 { format!(" · {in_lib} in library") } else { String::new() },
            if fetched_at > 0 { format!(" · updated {}", format::relative_time(Some(fetched_at as i64))) } else { String::new() },
        );
        bar = bar.child(div().text_size(px(12.5)).text_color(t.fg_3).child(count));
        let refresh: AnyElement = if loading {
            spinner(16., &t).into_any_element()
        } else {
            IconButton::new("rips-refresh", Icon::Refresh)
                .title("Refresh the album index")
                .on_click(cx.listener(|v, _, _, cx| v.reload(cx)))
                .into_any_element()
        };
        bar = bar.child(
            div().ml_auto().flex().items_center().gap(px(10.)).child(refresh).child(
                button("rips-all", if missing > 0 { format!("Download All Missing ({missing})") } else { "Download All Missing".into() })
                    .primary()
                    .icon(Icon::Download)
                    .disabled(missing == 0 || self.confirming)
                    .on_click(cx.listener(|v, _, _, cx| v.confirm_all(cx))),
            ),
        );
        out.push(bar.into_any_element());
        if let Some(e) = index_err {
            out.push(
                div()
                    .mb(px(16.))
                    .px(px(14.))
                    .py(px(10.))
                    .rounded(px(8.))
                    .bg(t.warn.opacity(0.12))
                    .text_color(t.warn)
                    .text_size(px(13.))
                    .child(format!("Couldn’t refresh the index ({e}); showing the last copy."))
                    .into_any_element(),
            );
        }
        if shown.is_empty() {
            out.push(
                empty(
                    Some(Icon::Search),
                    "Nothing matches",
                    Some(
                        button("rips-clear", "Clear Filters")
                            .small()
                            .on_click(cx.listener(|v, _, w, cx| {
                                text_input::set_value(&v.filter, "", w, cx);
                                v.text.clear();
                                v.scope = Scope::All;
                                v.kind = None;
                                cx.notify()
                            }))
                            .into_any_element(),
                    ),
                    &t,
                )
                .into_any_element(),
            );
            return out;
        }
        let n = shown.len();
        let visible = self.shown.min(n);
        if visible < n && near_end(&self.scroll) {
            self.shown += STEP;
            cx.notify();
        }
        let tiles: Vec<AnyElement> = shown[..visible].iter().map(|r| release_tile(r, cx)).collect();
        out.push(grid(self.width, tiles));
        let me = cx.entity().downgrade();
        out.push(load_more(
            visible < n,
            false,
            false,
            Rc::new(move |_, cx: &mut App| {
                let _ = me.update(cx, |v, cx| {
                    v.shown += STEP;
                    cx.notify()
                });
            }),
            visible,
            Some(n),
            if sgfr { "releases" } else { "albums" },
            &t,
        ));
        out
    }

    fn show_duplicates(&mut self, cx: &mut Context<Self>) {
        if self.dup_loading {
            return;
        }
        self.dup_loading = true;
        cx.notify();
        let me = cx.entity().downgrade();
        sources::call(
            cx,
            |s| s.youtube.duplicates(),
            move |r, cx| {
                let _ = me.update(cx, |v, cx| {
                    v.dup_loading = false;
                    cx.notify()
                });
                let groups = match r {
                    Ok(g) => g,
                    Err(e) => return state::toast(cx, e.message, ToastKind::Error),
                };
                if groups.is_empty() {
                    return state::toast(cx, "Every video in your library has one copy.", ToastKind::Info);
                }
                let files: Vec<String> = groups.iter().flat_map(|g| g.trash.iter().cloned()).collect();
                let mut body: Vec<SharedString> = vec![format!(
                    "{} {} more than one copy. Syncthing will remove the listed files from your other devices too. Plays, likes and playlist entries move to the copy that stays.",
                    format::plural(groups.len() as u64, "video"),
                    if groups.len() == 1 { "has" } else { "have" }
                )
                .into()];
                const MAX: usize = 25;
                for g in groups.iter().take(MAX) {
                    body.push(g.title.clone().into());
                    body.push(format!("• Stays: {}", g.keep).into());
                    for rel in &g.trash {
                        body.push(format!("• Trash: {rel}").into());
                    }
                }
                if groups.len() > MAX {
                    body.push(format!("and {} more", format::plural((groups.len() - MAX) as u64, "video")).into());
                }
                let n = files.len();
                state::confirm(
                    cx,
                    Confirm {
                        title: "Duplicate rips".into(),
                        body,
                        ok: format!("Move {} to the Trash", format::plural(n as u64, "File")).into(),
                        ok_icon: Some(Icon::Trash),
                        on_ok: Rc::new(move |_, cx: &mut App| {
                            let files = files.clone();
                            sources::call(
                                cx,
                                move |s| s.youtube.trash_duplicates(&files),
                                |r, cx| match r {
                                    Ok(r) => {
                                        let moved = format!("Moved {} to the Trash", format::plural(r.trashed.len() as u64, "file"));
                                        match r.errors.first() {
                                            Some(e) => state::toast(cx, format!("{moved}. {}: {}", e.rel_path, e.error), ToastKind::Error),
                                            None => state::toast(cx, moved, ToastKind::Ok),
                                        }
                                    }
                                    Err(e) => state::toast(cx, e.message, ToastKind::Error),
                                },
                            )
                        }),
                    },
                );
            },
        );
    }

    fn youtube_page(&mut self, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = theme(cx);
        let mut out = vec![];
        out.extend(pause_banner(Src::Youtube, true, None, cx));
        let status = sources::model(cx).read(cx).youtube.clone();
        let syncing = sources::youtube_syncing(cx);
        let auto = state::app_state(cx).read(cx).setting_bool(AUTOSYNC_KEY, true);
        let has_url = status.as_ref().and_then(|s| s.playlist_url.as_ref()).is_some();

        // Playlist panel
        let focused = text_input::is_focused(&self.playlist, window, cx);
        let mut panel = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(18.))
            .mb(px(20.))
            .rounded(px(10.))
            .bg(t.surface)
            .border_1()
            .border_color(t.border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(div().flex_1().min_w_0().child(text_input::boxed(&self.playlist, focused, None, &t)))
                    .child(
                        button("yt-sync", if syncing { "Syncing…" } else { "Sync Now" })
                            .primary()
                            .icon(Icon::Refresh)
                            .disabled(!has_url || syncing)
                            .on_click(|_, _, cx| sources::youtube_sync(cx)),
                    )
                    .child(
                        button("yt-seasons", "Seasons…")
                            .icon(Icon::Settings)
                            .on_click(|_, _, cx| state::navigate(cx, Route::Settings { section: Some("siivagunner".into()) })),
                    )
                    .child(
                        button("yt-dups", if self.dup_loading { "Checking…" } else { "Duplicates…" })
                            .icon(Icon::Trash)
                            .disabled(self.dup_loading)
                            .on_click(cx.listener(|v, _, _, cx| v.show_duplicates(cx))),
                    ),
            );
        if let Some(e) = self.playlist_err {
            panel = panel.child(div().text_size(px(12.5)).text_color(t.danger).child(e));
        }
        let meta = super::join_dot([
            status.as_ref().and_then(|s| s.playlist_title.clone()),
            Some(match status.as_ref().and_then(|s| s.last_sync) {
                Some(ts) => format!("synced {}", format::relative_time(Some(ts as i64))),
                None => "not synced yet".into(),
            }),
            status.as_ref().and_then(|s| s.summary.clone()),
            Some(if auto { "syncs on its own every 6 hours".into() } else { "automatic sync is off".into() }),
            status.as_ref().and_then(|s| s.yt_dlp_version.as_ref().map(|v| format!("yt-dlp {v}"))),
        ]);
        panel = panel.child(div().text_size(px(12.5)).text_color(t.fg_3).child(meta));
        if let Some(e) = status.as_ref().and_then(|s| s.error.clone()) {
            panel = panel.child(
                div().px(px(12.)).py(px(8.)).rounded(px(6.)).bg(t.warn.opacity(0.12)).text_color(t.warn).text_size(px(13.)).child(e),
            );
        }
        panel = panel.child(div().text_size(px(12.5)).text_color(t.fg_3).child(
            "Only uploads from the SiIvaGunner channel are downloaded (best audio, kept as-is). Each goes into its season’s album, numbered by upload date, so an older rip added later slots in where it was released.",
        ));
        out.push(panel.into_any_element());

        let Some(status) = status else {
            out.push(center_spin(None, &t));
            return out;
        };
        let entries = &status.entries;
        if entries.is_empty() {
            let (title, body) = if has_url {
                ("No entries yet", "Press Sync Now to read your playlist.")
            } else {
                ("No playlist yet", "Paste the link to your public SiIvaGunner playlist above.")
            };
            out.push(empty(Some(Icon::Star), title, Some(div().child(body).into_any_element()), &t).into_any_element());
            return out;
        }
        let shown: Vec<_> = entries
            .iter()
            .filter(|e| match self.scope {
                Scope::All => true,
                Scope::InLibrary => e.state == YoutubeEntryState::InLibrary,
                Scope::Skipped => matches!(e.state, YoutubeEntryState::NotSiivagunner | YoutubeEntryState::Unavailable),
                Scope::Missing => matches!(
                    e.state,
                    YoutubeEntryState::Missing | YoutubeEntryState::Arriving | YoutubeEntryState::Queued | YoutubeEntryState::Running
                ),
            })
            .collect();
        let in_lib = entries.iter().filter(|e| e.state == YoutubeEntryState::InLibrary).count();
        out.push(
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .mb(px(14.))
                .child(self.scope_pills(
                    &[(Scope::All, "All"), (Scope::Missing, "Not Yet"), (Scope::InLibrary, "In Library"), (Scope::Skipped, "Skipped")],
                    cx,
                ))
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(t.fg_3)
                        .child(format!("{} · {in_lib} in library", format::plural(entries.len() as u64, "video"))),
                )
                .into_any_element(),
        );
        let n = shown.len();
        let visible = self.shown.max(YT_STEP).min(n);
        if visible < n && near_end(&self.scroll) {
            self.shown = visible + YT_STEP;
            cx.notify();
        }
        let rows: Vec<AnyElement> = shown[..visible]
            .iter()
            .enumerate()
            .map(|(i, e)| {
                let (label, kind) = entry_state(e.state);
                let other = e.state == YoutubeEntryState::NotSiivagunner;
                let channel = if other {
                    Some(e.channel.clone().unwrap_or_else(|| "unknown channel".into()))
                } else {
                    e.channel.clone().filter(|c| c != "SiIvaGunner")
                };
                let url = format!("https://www.youtube.com/watch?v={}", e.id);
                div()
                    .id(SharedString::from(format!("yt-{}", e.id)))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .px(px(14.))
                    .h(px(38.))
                    .when(i % 2 == 1, |d| d.bg(t.fg.opacity(0.03)))
                    .hover(|s| s.bg(t.fg.opacity(0.06)))
                    .text_size(px(13.5))
                    .child(div().flex_1().min_w_0().truncate().text_color(t.fg).child(e.title.clone()))
                    .when_some(channel, |d, c| d.child(div().max_w(px(200.)).truncate().text_color(t.fg_3).child(c)))
                    .child(
                        div()
                            .w(px(52.))
                            .text_right()
                            .text_color(t.fg_3)
                            .child(e.duration_sec.map(|s| format::duration(s as u64 * 1000)).unwrap_or_default()),
                    )
                    .child(src_chip(label, kind, &t))
                    .tooltip(crate::ui::tooltip("Double-click to open on YouTube"))
                    .on_click(move |ev, _, cx| {
                        if ev.click_count() == 2 {
                            sources::open_link(cx, Some(&url))
                        }
                    })
                    .into_any_element()
            })
            .collect();
        out.push(div().rounded(px(10.)).border_1().border_color(t.border).overflow_hidden().children(rows).into_any_element());
        let me = cx.entity().downgrade();
        out.push(load_more(
            visible < n,
            false,
            false,
            Rc::new(move |_, cx: &mut App| {
                let _ = me.update(cx, |v, cx| {
                    v.shown = v.shown.max(YT_STEP) + YT_STEP;
                    cx.notify()
                });
            }),
            visible,
            Some(n),
            "videos",
            &t,
        ));
        out
    }
}

impl Render for GetRipsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let mut out = vec![self.head(cx)];
        if sources::service(cx).is_none() {
            out.push(no_service(Icon::Disc, "Get Rips", &t));
            return frame("hqrip", &self.scroll, out, cx);
        }
        let body = if self.tab == Tab::Youtube { self.youtube_page(window, cx) } else { self.catalog_page(window, cx) };
        let probe = width_probe(cx.entity(), |v: &mut Self| &mut v.width);
        out.push(div().relative().w_full().child(probe).children(body).into_any_element());
        frame("hqrip", &self.scroll, out, cx)
    }
}
