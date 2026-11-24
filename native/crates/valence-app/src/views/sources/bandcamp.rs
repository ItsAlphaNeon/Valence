//! The Bandcamp browser (port of `views/bandcamp/`): the collection of purchases (filter, scope,
//! sort, hidden ones, counts, "Download All Missing" after a confirmation) and a purchase page.
//!
//! Route `Bandcamp { id }`: no id = the collection; id = a purchase key (`BandcampItemSummary.key`).

use std::rc::Rc;

use gpui::{
    AnyElement, App, Context, Entity, Global, InteractiveElement, IntoElement, ParentElement, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::input::{InputEvent, InputState};
use valence_core::model::InLibraryStatus;
use valence_import::source::SourceErrorKind;
use valence_sources::bandcamp::{BandcampCollection, BandcampItemDetail, BandcampItemSummary, BandcampItemType, TralbumType};

use super::{
    Remote, Row, SrcHero, Tile, big_download, center_spin, download_control, error_state, fetch, grid, job_progress, join_dot, lib_badge,
    link_items, list_head, load_more, more_button, near_end, no_service, note, observe_sources, on_library_change, pause_banner, src_chip,
    src_hero, tile, track_badge, track_row, width_probe,
};
use crate::{
    format,
    sources::{self, Src},
    state::{self, Callback, Confirm, MenuItem, Route},
    theme::{Theme, theme},
    ui::{Icon, IconButton, button, empty, pill, spinner, text_input, toggle, view_head},
    views::{common, frame, import::ChipKind},
};

const STEP: usize = 120;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    All,
    Missing,
    InLibrary,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sort {
    Purchased,
    Artist,
    Title,
}

/// Filter, scope, sort and "show hidden", kept for the session.
#[derive(Clone)]
struct Prefs {
    text: String,
    scope: Scope,
    sort: Sort,
    show_hidden: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs { text: String::new(), scope: Scope::All, sort: Sort::Purchased, show_hidden: true }
    }
}

impl Global for Prefs {}

fn prefs(cx: &App) -> Prefs {
    cx.try_global::<Prefs>().cloned().unwrap_or_default()
}

fn set_prefs(cx: &mut App, f: impl FnOnce(&mut Prefs)) {
    let mut p = prefs(cx);
    f(&mut p);
    cx.set_global(p);
}

pub fn release_key(t: TralbumType, id: i64) -> String {
    sources::bandcamp_key(t.as_str(), id)
}

fn key_of(i: &BandcampItemSummary) -> String {
    release_key(i.tralbum_type, i.tralbum_id)
}

/// Why a purchase can't be downloaded (None when it can): (label, detail).
fn unavailable(i: &BandcampItemSummary) -> Option<(&'static str, &'static str)> {
    if i.preorder {
        return Some(("Pre-order", "Pre-orders become downloadable once the release is out."));
    }
    if i.physical_only {
        return Some(("Physical only", "This purchase is a physical item without a digital download."));
    }
    if i.downloadable {
        return None;
    }
    if i.item_type == BandcampItemType::Package {
        return Some(("Package", "This package does not include a digital download."));
    }
    Some(("No download", "Bandcamp did not provide a download link for this purchase."))
}

/// Lowercase without accents, for matching.
fn fold(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' => 'a',
            'è' | 'é' | 'ê' | 'ë' | 'È' | 'É' | 'Ê' | 'Ë' => 'e',
            'ì' | 'í' | 'î' | 'ï' | 'Ì' | 'Í' | 'Î' | 'Ï' => 'i',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' => 'o',
            'ù' | 'ú' | 'û' | 'ü' | 'Ù' | 'Ú' | 'Û' | 'Ü' => 'u',
            'ñ' | 'Ñ' => 'n',
            'ç' | 'Ç' => 'c',
            c => c,
        })
        .flat_map(char::to_lowercase)
        .collect()
}

fn sort_name(s: &str) -> String {
    let f = fold(s);
    f.strip_prefix("the ").map(str::to_string).unwrap_or(f)
}

fn filter_sort<'a>(items: &'a [BandcampItemSummary], p: &Prefs) -> Vec<&'a BandcampItemSummary> {
    let words: Vec<String> = fold(&p.text).split_whitespace().map(str::to_string).collect();
    let mut out: Vec<&BandcampItemSummary> = items
        .iter()
        .filter(|i| {
            if !p.show_hidden && i.hidden {
                return false;
            }
            match p.scope {
                Scope::InLibrary if i.badge.status != InLibraryStatus::InLibrary => return false,
                Scope::Missing if i.badge.status == InLibraryStatus::InLibrary => return false,
                _ => {}
            }
            if words.is_empty() {
                return true;
            }
            let hay = fold(&format!("{} {}", i.title, i.artist));
            words.iter().all(|w| hay.contains(w.as_str()))
        })
        .collect();
    match p.sort {
        // Newest first; undated last in collection order (ISO dates sort as text).
        Sort::Purchased => out.sort_by(|a, b| b.purchased.as_deref().unwrap_or("").cmp(a.purchased.as_deref().unwrap_or(""))),
        Sort::Artist => {
            out.sort_by(|a, b| sort_name(&a.artist).cmp(&sort_name(&b.artist)).then_with(|| fold(&a.title).cmp(&fold(&b.title))))
        }
        Sort::Title => {
            out.sort_by(|a, b| fold(&a.title).cmp(&fold(&b.title)).then_with(|| sort_name(&a.artist).cmp(&sort_name(&b.artist))))
        }
    }
    out
}

/// Purchases "Download All Missing" would queue: downloadable, not in the library, not active.
fn missing_to_download<'a>(items: &'a [BandcampItemSummary], cx: &App) -> Vec<&'a BandcampItemSummary> {
    let mut seen = std::collections::HashSet::new();
    items
        .iter()
        .filter(|i| i.downloadable && i.badge.status != InLibraryStatus::InLibrary)
        .filter(|i| {
            let k = key_of(i);
            !sources::is_active(&k, cx) && seen.insert(k)
        })
        .collect()
}

/// "Jul 7, 2023" from an ISO date.
fn purchased_label(iso: Option<&str>) -> Option<String> {
    const M: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let s = iso?.get(..10)?;
    let mut it = s.split('-');
    let y: i32 = it.next()?.parse().ok()?;
    let m: usize = it.next()?.parse().ok()?;
    let d: u32 = it.next()?.parse().ok()?;
    Some(format!("{} {d}, {y}", M.get(m.checked_sub(1)?)?))
}

/// A bigger rendition of a Bandcamp art URL (`…/a123_9.jpg` → `…/a123_16.jpg`).
fn art_at(url: Option<&str>, size: u32) -> Option<String> {
    let u = url?;
    let dot = u.rfind('.')?;
    let us = u[..dot].rfind('_')?;
    let tail = &u[us + 1..dot];
    if tail.is_empty() || !tail.chars().all(|c| c.is_ascii_digit()) {
        return Some(u.to_string());
    }
    Some(format!("{}_{size}{}", &u[..us], &u[dot..]))
}

fn open_item(cx: &mut App, key: &str) {
    state::navigate(cx, Route::Bandcamp { id: Some(key.to_string()) })
}

fn download(cx: &mut App, i: &BandcampItemSummary) {
    sources::bandcamp_download(cx, i.key.clone(), key_of(i), format!("{} — {}", i.artist, i.title))
}

fn login_cb() -> Callback {
    Rc::new(|_, cx: &mut App| sources::bandcamp_login(cx))
}

fn show_artist(cx: &mut App, artist: &str) {
    let a = artist.to_string();
    set_prefs(cx, |p| {
        p.text = a;
        p.scope = Scope::All;
    });
    state::navigate(cx, Route::bandcamp())
}

fn purchase_menu(i: &BandcampItemSummary) -> Vec<MenuItem> {
    let i = Rc::new(i.clone());
    let why = unavailable(&i);
    let (k, i2, i3) = (i.key.clone(), i.clone(), i.clone());
    let mut v = vec![
        MenuItem::new("Open", move |_, cx| open_item(cx, &k)).icon(Icon::Albums),
        MenuItem::new(if i.badge.status == InLibraryStatus::InLibrary { "Download Again" } else { "Download" }, move |_, cx| {
            download(cx, &i2)
        })
        .icon(Icon::Download)
        .disabled(why.is_some()),
        MenuItem::separator(),
        MenuItem::new(format!("More by {}", i.artist), move |_, cx| show_artist(cx, &i3.artist)).icon(Icon::Artists),
    ];
    v.extend(link_items(i.item_url.clone(), "Bandcamp").into_iter().map(|m| m.disabled(i.item_url.is_none())));
    v
}

fn purchase_status(prefix: &str, i: &BandcampItemSummary, cx: &App) -> AnyElement {
    let t = theme(cx);
    let queue = sources::queue_state(&[key_of(i)], i.queue, cx);
    if let (Some((label, detail)), None) = (unavailable(i), queue) {
        return div()
            .id(SharedString::from(format!("{prefix}-why-{}", i.key)))
            .child(src_chip(label, if i.preorder { ChipKind::Accent } else { ChipKind::Plain }, &t))
            .tooltip(crate::ui::tooltip(detail))
            .into_any_element();
    }
    let i2 = i.clone();
    download_control(
        format!("{prefix}-dl-{}", i.key),
        Some(&i.badge),
        queue,
        false,
        "Download",
        Icon::Download,
        move |cx| download(cx, &i2),
        &t,
    )
}

fn purchase_tile(i: &BandcampItemSummary, cx: &App) -> AnyElement {
    let t = theme(cx);
    let (k, i2) = (i.key.clone(), i.clone());
    let sub = if i.hidden { format!("{} · Hidden", i.artist) } else { i.artist.clone() };
    let date = purchased_label(i.purchased.as_deref());
    let foot = div()
        .id(SharedString::from(format!("bc-foot-{}", i.key)))
        .w_full()
        .child(purchase_status("bc", i, cx))
        .when_some(date, |d, date| d.tooltip(crate::ui::tooltip(format!("Purchased {date}"))))
        .into_any_element();
    tile(
        Tile {
            sub: Some(sub),
            footer: Some(foot),
            on_open: Some(Rc::new(move |_, cx: &mut App| open_item(cx, &k))),
            menu: Some(Rc::new(move || purchase_menu(&i2))),
            ..Tile::new(format!("bc-{}", i.key), i.art_url.clone(), i.title.clone())
        },
        &t,
    )
}

pub struct BandcampView {
    scroll: ScrollHandle,
    id: Option<String>,
    width: f32,
    filter: Entity<InputState>,
    epoch: Option<u64>,
    rev: u64,
    collection: Remote<BandcampCollection>,
    item: Remote<BandcampItemDetail>,
    shown: usize,
    confirming: bool,
    _subs: Vec<Subscription>,
}

impl BandcampView {
    pub fn new(id: Option<String>, scroll: ScrollHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let p = prefs(cx);
        let filter = text_input::new_state(window, cx, "Filter by title or artist", &p.text);
        let subs = vec![cx.subscribe_in(&filter, window, |this, s, ev: &InputEvent, _, cx| {
            if let InputEvent::Change = ev {
                let v = text_input::value(s, cx);
                set_prefs(cx, |p| p.text = v);
                this.shown = STEP;
            }
            cx.notify()
        })];
        observe_sources(cx);
        cx.observe(&sources::model(cx), |this: &mut Self, _, cx| this.sync_session(cx)).detach();
        on_library_change(cx, 1500, |this, cx| this.refresh(true, false, cx));
        common::set_header(None, false, Some("Bandcamp".into()), None, cx);
        let rev = sources::model(cx).read(cx).bandcamp_rev;
        let mut v = BandcampView {
            scroll,
            id,
            width: 800.,
            filter,
            epoch: None,
            rev,
            collection: Remote::default(),
            item: Remote::default(),
            shown: STEP,
            confirming: false,
            _subs: subs,
        };
        v.sync_session(cx);
        v
    }

    fn sync_session(&mut self, cx: &mut Context<Self>) {
        let m = sources::model(cx).read(cx);
        let rev = m.bandcamp_rev;
        let Some(st) = &m.bandcamp.status else { return };
        if !st.logged_in {
            return;
        }
        let e = m.bandcamp.epoch;
        if self.epoch != Some(e) {
            self.epoch = Some(e);
            self.rev = rev;
            self.refresh(false, false, cx);
        } else if rev != self.rev {
            // collection-updated (login, new purchases, a download enqueued): re-read quietly.
            self.rev = rev;
            self.refresh(true, false, cx);
        }
    }

    fn refresh(&mut self, quiet: bool, force: bool, cx: &mut Context<Self>) {
        if self.epoch.is_none() {
            return;
        }
        match self.id.clone() {
            None => fetch(self, cx, |v| &mut v.collection, quiet, move |s| s.bandcamp.collection(force)),
            Some(id) => fetch(self, cx, |v| &mut v.item, quiet, move |s| s.bandcamp.item(&id)),
        }
    }

    fn reload_cb(&self, force: bool, cx: &mut Context<Self>) -> Callback {
        let me = cx.entity().downgrade();
        Rc::new(move |_, cx: &mut App| {
            let _ = me.update(cx, |v, cx| v.refresh(false, force, cx));
        })
    }

    fn error_page(&self, e: &valence_import::source::SourceError, cx: &mut Context<Self>) -> AnyElement {
        if e.kind == SourceErrorKind::Auth {
            sources::refresh_bandcamp(cx);
        }
        error_state(Src::Bandcamp, e, Some(self.reload_cb(self.id.is_none(), cx)), Some(login_cb()), &theme(cx))
    }

    fn confirm_all(&mut self, cx: &mut Context<Self>) {
        let Some(c) = &self.collection.data else { return };
        let items = missing_to_download(&c.items, cx);
        let n = items.len();
        if n == 0 || self.confirming {
            return;
        }
        let partial = items.iter().filter(|i| i.badge.status == InLibraryStatus::Partial).count();
        let keys: Vec<String> = items.iter().map(|i| key_of(i)).collect();
        let mut body: Vec<SharedString> = vec![
            format!(
                "Valence will queue {} that {} fully in your library{}. Bandcamp prepares the FLAC files on demand, so a large batch takes a while — follow it in Import.",
                format::plural(n as u64, "purchase"),
                if n == 1 { "isn’t" } else { "aren’t" },
                if partial > 0 { format!(" ({partial} partially there)") } else { String::new() }
            )
            .into(),
            "Pre-orders, physical-only items and releases that are already queued are skipped.".into(),
        ];
        body.extend(items.iter().take(6).map(|i| SharedString::from(format!("• {} — {}", i.artist, i.title))));
        if n > 6 {
            body.push(format!("and {} more", n - 6).into());
        }
        let me = cx.entity().downgrade();
        state::confirm(
            cx,
            Confirm {
                title: "Download all missing purchases?".into(),
                body,
                ok: format!("Download {}", format::plural(n as u64, "Purchase")).into(),
                ok_icon: Some(Icon::Download),
                on_ok: Rc::new(move |_, cx: &mut App| {
                    let me = me.clone();
                    let _ = me.update(cx, |v, cx| {
                        v.confirming = true;
                        cx.notify()
                    });
                    sources::bandcamp_download_all(
                        cx,
                        keys.clone(),
                        Box::new(move |_, cx| {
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

    fn collection_head(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx);
        let items = self.collection.data.as_ref().map(|c| &c.items[..]);
        let sub = match items {
            Some(items) => {
                let (mut lib, mut part, mut un, mut hid) = (0, 0, 0, 0);
                for i in items {
                    if i.hidden {
                        hid += 1;
                    }
                    match i.badge.status {
                        InLibraryStatus::InLibrary => lib += 1,
                        InLibraryStatus::Partial => part += 1,
                        _ => {}
                    }
                    if unavailable(i).is_some() {
                        un += 1;
                    }
                }
                let n = |x: usize, s: &str| (x > 0).then(|| format!("{} {s}", format::num(x as u64)));
                join_dot([
                    Some(format::plural(items.len() as u64, "purchase")),
                    n(lib, "in library"),
                    n(part, "partial"),
                    n(un, "not downloadable"),
                    n(hid, "hidden"),
                ])
            }
            None => "Your purchases".into(),
        };
        let sub = match self.collection.data.as_ref().map(|c| c.fetched_at).filter(|t| *t > 0) {
            Some(ts) => format!("{sub} · updated {}", format::relative_time(Some(ts as i64))),
            None => sub,
        };
        let missing = items.map(|i| missing_to_download(i, cx).len()).unwrap_or(0);
        let username = sources::model(cx).read(cx).bandcamp.status.as_ref().and_then(|s| s.username.clone());
        let refresh: AnyElement = if self.collection.loading && items.is_some() {
            spinner(16., &t).into_any_element()
        } else {
            let f = self.reload_cb(true, cx);
            IconButton::new("bc-refresh", Icon::Refresh)
                .title("Refresh collection from Bandcamp")
                .disabled(self.collection.loading)
                .on_click(move |_, w, cx| f(w, cx))
                .into_any_element()
        };
        let all = button(
            "bc-all",
            if missing > 0 { format!("Download All Missing ({})", format::num(missing as u64)) } else { "Download All Missing".into() },
        )
        .primary()
        .icon(Icon::Download)
        .disabled(missing == 0 || self.confirming)
        .title(if missing > 0 {
            "Queue every downloadable purchase that isn’t in your library"
        } else {
            "Every downloadable purchase is in your library or queued"
        })
        .on_click(cx.listener(|v, _, _, cx| v.confirm_all(cx)))
        .into_any_element();
        let account = div()
            .id("bc-account")
            .child(IconButton::new("bc-account-btn", Icon::User).title("Bandcamp account"))
            .on_mouse_down(gpui::MouseButton::Left, move |e, _, cx| {
                cx.stop_propagation();
                let label = match &username {
                    Some(u) => format!("Logged in as {u}"),
                    None => "Logged in".into(),
                };
                state::show_menu(
                    cx,
                    e.position,
                    vec![
                        MenuItem::new(label, |_, _| {}).disabled(true),
                        MenuItem::separator(),
                        MenuItem::new("Log Out of Bandcamp", |_, cx| sources::bandcamp_logout(cx)).icon(Icon::Close).danger(),
                    ],
                )
            })
            .into_any_element();
        view_head("Bandcamp", Some(sub.into()), vec![refresh, all, account], &t).into_any_element()
    }

    fn toolbar(&self, total: usize, shown: usize, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx);
        let p = prefs(cx);
        let focused = text_input::is_focused(&self.filter, window, cx);
        let mut row = div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap(px(10.))
            .mb(px(20.))
            .child(div().w(px(260.)).child(text_input::filter_box(&self.filter, focused, &t)))
            .when(!p.text.is_empty(), |d| {
                d.child(IconButton::new("bc-clear", Icon::Close).size(12.).title("Clear filter").on_click(cx.listener(|v, _, w, cx| {
                    text_input::set_value(&v.filter, "", w, cx);
                    set_prefs(cx, |p| p.text.clear());
                    cx.notify()
                })))
            });
        let sep = || div().w(px(1.)).h(px(20.)).mx(px(2.)).bg(t.sep);
        row = row.child(sep());
        for (s, label) in [(Scope::All, "All"), (Scope::Missing, "Missing"), (Scope::InLibrary, "In Library")] {
            row = row.child(pill(SharedString::from(format!("bc-scope-{label}")), label, p.scope == s, &t).on_click(cx.listener(
                move |v, _, _, cx| {
                    set_prefs(cx, |p| p.scope = s);
                    v.shown = STEP;
                    cx.notify()
                },
            )));
        }
        row = row.child(sep()).child(div().text_size(px(12.5)).text_color(t.fg_3).child("Sort"));
        for (s, label) in [(Sort::Purchased, "Purchase Date"), (Sort::Artist, "Artist"), (Sort::Title, "Title")] {
            row = row.child(pill(SharedString::from(format!("bc-sort-{label}")), label, p.sort == s, &t).on_click(cx.listener(
                move |v, _, _, cx| {
                    set_prefs(cx, |p| p.sort = s);
                    v.shown = STEP;
                    cx.notify()
                },
            )));
        }
        let me = cx.entity().downgrade();
        row = row.child(sep()).child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .text_size(px(13.))
                .text_color(t.fg_2)
                .child(toggle("bc-hidden", p.show_hidden, &t, move |on, _, cx| {
                    set_prefs(cx, |p| p.show_hidden = on);
                    let _ = me.update(cx, |v, cx| {
                        v.shown = STEP;
                        cx.notify()
                    });
                }))
                .child("Show hidden"),
        );
        if shown != total {
            row = row.child(div().text_size(px(12.5)).text_color(t.fg_3).child(format!(
                "{} of {}",
                format::num(shown as u64),
                format::num(total as u64)
            )));
        }
        row.into_any_element()
    }

    fn collection_page(&mut self, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = theme(cx);
        let mut out = vec![self.collection_head(cx)];
        out.extend(pause_banner(Src::Bandcamp, true, Some(login_cb()), cx));
        let Some(c) = &self.collection.data else {
            if let Some(e) = self.collection.error.clone() {
                out.push(self.error_page(&e, cx));
            } else {
                out.push(center_spin(Some("Loading your Bandcamp collection…".into()), &t));
            }
            return out;
        };
        let p = prefs(cx);
        let shown = filter_sort(&c.items, &p);
        out.push(self.toolbar(c.items.len(), shown.len(), window, cx));
        if c.items.is_empty() {
            out.push(
                empty(
                    Some(Icon::Disc),
                    "No purchases yet",
                    Some(div().child("Albums and tracks you buy on Bandcamp show up here.").into_any_element()),
                    &t,
                )
                .into_any_element(),
            );
            return out;
        }
        if shown.is_empty() {
            let me = cx.entity().downgrade();
            out.push(
                empty(
                    Some(Icon::Search),
                    "Nothing matches",
                    Some(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(14.))
                            .child(format!("Try another filter{}.", if p.show_hidden { "" } else { " or show hidden purchases" }))
                            .child(button("bc-clear-all", "Clear Filters").small().on_click(move |_, w, cx| {
                                set_prefs(cx, |p| {
                                    p.text.clear();
                                    p.scope = Scope::All;
                                    p.show_hidden = true;
                                });
                                let _ = me.update(cx, |v, cx| {
                                    text_input::set_value(&v.filter, "", w, cx);
                                    cx.notify()
                                });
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
            // Grow the rendered prefix as the end comes into view (a cheap stand-in for virtualization).
            self.shown += STEP;
            cx.notify();
        }
        let tiles: Vec<AnyElement> = shown[..visible].iter().map(|i| purchase_tile(i, cx)).collect();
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
            "purchases",
            &t,
        ));
        out
    }

    fn item_page(&mut self, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = theme(cx);
        let mut out = vec![
            div()
                .flex()
                .items_center()
                .mt(px(4.))
                .mb(px(4.))
                .child(
                    button("bc-home", "Bandcamp")
                        .ghost()
                        .small()
                        .icon(Icon::Store)
                        .on_click(|_, _, cx| state::navigate(cx, Route::bandcamp())),
                )
                .into_any_element(),
        ];
        out.extend(pause_banner(Src::Bandcamp, true, Some(login_cb()), cx));
        let Some(d) = self.item.data.clone() else {
            match self.item.error.clone() {
                Some(e) => out.push(self.error_page(&e, cx)),
                None => out.push(center_spin(None, &t)),
            }
            return out;
        };
        let i = &d.summary;
        let keys = vec![key_of(i)];
        let queue = sources::queue_state(&keys, i.queue, cx);
        let job = queue.and_then(|_| sources::queue_job(&keys, cx));
        let why = unavailable(i);
        let total_ms: u64 = d.tracks.iter().map(|x| x.duration_ms).sum();
        let tracks = i.track_count.map(|n| n as usize).unwrap_or(d.tracks.len());
        let various = d.tracks.iter().any(|x| !x.artist.is_empty() && x.artist != i.artist);
        let kind = match i.item_type {
            BandcampItemType::Album => "Album",
            BandcampItemType::Track => "Track",
            BandcampItemType::Package => "Package",
        };
        let with_album =
            if i.item_type == BandcampItemType::Package && i.tralbum_type == TralbumType::Album { " (with album)" } else { "" };
        let mut chips: Vec<AnyElement> = lib_badge(&i.badge, queue, false, &t).into_iter().collect();
        if let Some((label, detail)) = why {
            chips.push(
                div()
                    .id("bc-why")
                    .child(src_chip(label, if i.preorder { ChipKind::Accent } else { ChipKind::Plain }, &t))
                    .tooltip(crate::ui::tooltip(detail))
                    .into_any_element(),
            );
        }
        if i.hidden {
            chips.push(src_chip("Hidden", ChipKind::Plain, &t));
        }
        for tag in d.tags.iter().flatten().take(6) {
            chips.push(src_chip(tag.clone(), ChipKind::Plain, &t));
        }
        let mut actions = vec![];
        if why.is_none() && queue.is_none() {
            let i2 = i.clone();
            actions.push(big_download("bc-dl", Some(&i.badge), "Download", None, move |cx| download(cx, &i2)));
        }
        let (artist, url) = (i.artist.clone(), i.item_url.clone());
        actions.push(more_button(
            "bc-more",
            Rc::new(move || {
                let a = artist.clone();
                let mut v = vec![MenuItem::new(format!("More by {a}"), move |_, cx| show_artist(cx, &a)).icon(Icon::Artists)];
                v.extend(link_items(url.clone(), "Bandcamp").into_iter().map(|m| m.disabled(url.is_none())));
                v
            }),
        ));
        let artist = i.artist.clone();
        let sub = div()
            .id("bc-artist")
            .cursor_pointer()
            .hover(|s| s.underline())
            .text_color(t.fg)
            .child(i.artist.clone())
            .tooltip(crate::ui::tooltip(format!("Show {} in your collection", i.artist)))
            .on_click(move |_, _, cx| show_artist(cx, &artist))
            .into_any_element();
        let mut h = SrcHero::new(
            art_at(i.art_url.as_deref(), 16).or_else(|| i.art_url.clone()),
            format!("{kind}{with_album} · Bandcamp"),
            i.title.clone(),
        );
        h.sub = Some(sub);
        h.info = vec![
            join_dot([
                d.release_date.as_deref().and_then(super::tidal::long_date),
                d.label.clone(),
                (tracks > 0).then(|| format::plural(tracks as u64, "song")),
                (total_ms > 0).then(|| format::long_duration(total_ms)),
            ]),
            purchased_label(i.purchased.as_deref()).map(|b| format!("Purchased {b}")).unwrap_or_default(),
        ];
        h.chips = chips;
        h.actions = actions;
        h.note = match (why, queue) {
            (Some((_, detail)), _) => Some(detail.to_string()),
            (None, None) => Some("Downloads the FLAC release from Bandcamp and imports it into your library.".into()),
            _ => None,
        };
        h.progress = job_progress(job.as_ref(), &t);
        out.push(src_hero(h, window, &t));
        if d.tracks.is_empty() {
            out.push(note("Bandcamp didn’t list the tracks for this purchase.", &t));
            return out;
        }
        let mut rows = vec![list_head(false, "#", &t)];
        for (n, tr) in d.tracks.iter().enumerate() {
            rows.push(track_row(
                Row {
                    id: format!("bc-tr-{n}").into(),
                    lead: if tr.track_num > 0 { tr.track_num.to_string() } else { String::new() },
                    art: None,
                    title: tr.title.clone(),
                    explicit: false,
                    sub: various.then(|| div().child(tr.artist.clone()).into_any_element()),
                    album: None,
                    duration_sec: tr.duration_ms as f64 / 1000.,
                    right: lib_badge(&track_badge(tr.in_library), None, true, &t),
                    dim: None,
                    menu: None,
                },
                n % 2 == 1,
                false,
                &t,
            ));
        }
        out.push(div().mx(px(-12.)).children(rows).into_any_element());
        out
    }
}

impl Render for BandcampView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let head = |t: &Theme| view_head("Bandcamp", None, vec![], t).into_any_element();
        if sources::service(cx).is_none() {
            return frame("bandcamp", &self.scroll, vec![head(&t), no_service(Icon::Store, "Bandcamp", &t)], cx);
        }
        let (status, error, logging_in) = {
            let m = sources::model(cx).read(cx);
            (m.bandcamp.status.clone(), m.bandcamp.error.clone(), m.bandcamp.logging_in)
        };
        let Some(status) = status else {
            let body = match error {
                Some(e) => error_state(Src::Bandcamp, &e, Some(Rc::new(|_, cx: &mut App| sources::refresh_bandcamp(cx))), None, &t),
                None => center_spin(None, &t),
            };
            return frame("bandcamp", &self.scroll, vec![head(&t), body], cx);
        };
        if !status.logged_in {
            let mut out = vec![head(&t)];
            out.extend(pause_banner(Src::Bandcamp, false, Some(login_cb()), cx));
            out.push(
                empty(
                    Some(Icon::Disc),
                    "Log in to Bandcamp",
                    Some(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(14.))
                            .child("See everything you’ve bought on Bandcamp — including hidden purchases — and download releases into your library as FLAC.")
                            .child(note("Nothing downloads until you choose it: per release, or with “Download All Missing” after a confirmation.", &t))
                            .child(
                                button("bc-login", if logging_in { "Waiting for Bandcamp login…" } else { "Log in to Bandcamp" })
                                    .primary()
                                    .disabled(logging_in)
                                    .on_click(|_, _, cx| sources::bandcamp_login(cx)),
                            )
                            .into_any_element(),
                    ),
                    &t,
                )
                .into_any_element(),
            );
            return frame("bandcamp", &self.scroll, out, cx);
        }
        let body = if self.id.is_some() { self.item_page(window, cx) } else { self.collection_page(window, cx) };
        let probe = width_probe(cx.entity(), |v: &mut Self| &mut v.width);
        frame("bandcamp", &self.scroll, vec![div().relative().w_full().child(probe).children(body).into_any_element()], cx)
    }
}
