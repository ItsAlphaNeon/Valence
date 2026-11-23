//! Get Info (port of `views/library/GetInfo.tsx`): edit tags for one or many tracks. Only fields you
//! touch are written (the core re-paths files when artist / album / title / year change). Artwork
//! can be replaced from a file or removed; the High Quality Rip toggle moves songs in or out of the
//! SiivaGunner section. The MusicBrainz tab (`lookup.rs`) proposes tag fixes from MusicBrainz.

mod lookup;

use std::{collections::HashMap, path::PathBuf, rc::Rc};

use gpui::{
    AnyElement, AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement, PathPromptOptions, Render, ScrollHandle,
    SharedString, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::input::{InputEvent, InputState};
use serde_json::{Map, Value};
use valence_core::model::{RIP_GENRE, TrackRow, TrackTags};

use crate::ui::truncated;
use crate::{
    format,
    state::{self, ToastKind, backend},
    theme::{Theme, theme},
    ui::{Artwork, Icon, button, empty, pill, spinner, stars, text_input, toggle},
};

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Text,
    Int,
    Bool,
    Area,
    Rip,
}

struct FieldDef {
    key: &'static str,
    label: &'static str,
    kind: Kind,
    wide: bool,
    single: bool,
}

const fn f(key: &'static str, label: &'static str, kind: Kind, wide: bool, single: bool) -> FieldDef {
    FieldDef { key, label, kind, wide, single }
}

const DETAILS: &[FieldDef] = &[
    f("title", "Title", Kind::Text, true, true),
    f("artist", "Artist", Kind::Text, true, false),
    f("album", "Album", Kind::Text, true, false),
    f("albumartist", "Album Artist", Kind::Text, true, false),
    f("genre", "Genre", Kind::Text, false, false),
    f("date", "Date (YYYY or YYYY-MM-DD)", Kind::Text, false, false),
    f("tracknumber", "Track", Kind::Int, false, true),
    f("totaltracks", "of", Kind::Int, false, false),
    f("discnumber", "Disc", Kind::Int, false, false),
    f("totaldiscs", "of", Kind::Int, false, false),
    f("compilation", "Compilation (Various Artists)", Kind::Bool, true, false),
    f("hq_rip", "High Quality Rip (SiIvaGunner section, kept out of the main library)", Kind::Rip, true, false),
    f("composer", "Composer", Kind::Text, true, false),
    f("bpm", "BPM", Kind::Int, false, true),
    f("comment", "Comment", Kind::Text, true, false),
];
const SORTING: &[FieldDef] = &[
    f("titlesort", "Sort Title", Kind::Text, false, true),
    f("artistsort", "Sort Artist", Kind::Text, false, false),
    f("albumsort", "Sort Album", Kind::Text, false, false),
    f("albumartistsort", "Sort Album Artist", Kind::Text, false, false),
    f("label", "Label", Kind::Text, false, false),
    f("catalognumber", "Catalog #", Kind::Text, false, false),
    f("isrc", "ISRC", Kind::Text, false, true),
    f("barcode", "Barcode", Kind::Text, false, false),
    f("copyright", "Copyright", Kind::Text, true, false),
    f("rip_game", "Rip: Game", Kind::Text, false, false),
    f("rip_platform", "Rip: Platform", Kind::Text, false, false),
];
const LYRICS: &[FieldDef] = &[f("lyrics", "Lyrics (LRC timestamps make them synced)", Kind::Area, true, true)];

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Details,
    Sorting,
    Lyrics,
    File,
    MusicBrainz,
}

/// A field's value across the selection: shared, or mixed.
#[derive(Clone, PartialEq)]
enum Common {
    Same(Value),
    Mixed,
}

/// `--get-info-tab`: the tab Get Info opens on (debug screenshots); `musicbrainz` also looks up.
pub static DEBUG_START_TAB: std::sync::OnceLock<String> = std::sync::OnceLock::new();

pub struct GetInfo {
    ids: Vec<i64>,
    rows: Option<Vec<TrackRow>>,
    tags: Vec<Map<String, Value>>,
    base: HashMap<&'static str, Common>,
    inputs: HashMap<&'static str, Entity<InputState>>,
    flags: HashMap<&'static str, Option<bool>>,
    art: Option<Option<PathBuf>>,
    tab: Tab,
    saving: bool,
    scroll: ScrollHandle,
    mb: lookup::MbLookup,
}

fn text_of(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

impl GetInfo {
    pub fn new(ids: Vec<i64>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut me = GetInfo {
            ids,
            rows: None,
            tags: vec![],
            base: HashMap::new(),
            inputs: HashMap::new(),
            flags: HashMap::new(),
            art: None,
            tab: Tab::Details,
            saving: false,
            scroll: ScrollHandle::new(),
            mb: lookup::MbLookup::default(),
        };
        me.load(window, cx);
        match DEBUG_START_TAB.get().map(String::as_str) {
            Some("sorting") => me.tab = Tab::Sorting,
            Some("lyrics") => me.tab = Tab::Lyrics,
            Some("file") => me.tab = Tab::File,
            Some("musicbrainz") => {
                me.tab = Tab::MusicBrainz;
                me.mb_lookup(None, cx);
            }
            _ => {}
        }
        me
    }

    /// (Re)read the selection's rows and file tags; also used after a MusicBrainz apply.
    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let lib = backend(cx).lib.clone();
        let ids = self.ids.clone();
        let win = window.window_handle();
        cx.spawn(async move |this, cx| {
            let (rows, tags) = cx
                .background_spawn(async move {
                    let rows = lib.tracks_by_ids(&ids);
                    // Reading full tags probes each file; cap it so big selections stay snappy.
                    let tags: Vec<TrackTags> = rows.iter().take(200).map(|r| lib.get_tags(r.id).unwrap_or_default()).collect();
                    (rows, tags)
                })
                .await;
            let _ = win.update(cx, |_, window, cx| {
                let _ = this.update(cx, |v, cx| v.loaded(rows, tags, window, cx));
            });
        })
        .detach();
    }

    fn multi(&self) -> bool {
        self.ids.len() > 1
    }

    fn loaded(&mut self, rows: Vec<TrackRow>, tags: Vec<TrackTags>, window: &mut Window, cx: &mut Context<Self>) {
        self.tags = tags.iter().map(|t| serde_json::to_value(t).ok().and_then(|v| v.as_object().cloned()).unwrap_or_default()).collect();
        for fd in DETAILS.iter().chain(SORTING).chain(LYRICS) {
            let vals: Vec<Value> = self.tags.iter().map(|m| m.get(fd.key).cloned().unwrap_or(Value::Null)).collect();
            let c = match vals.first() {
                Some(first) if vals.iter().all(|v| v == first) => Common::Same(first.clone()),
                Some(_) => Common::Mixed,
                None => Common::Same(Value::Null),
            };
            match fd.kind {
                Kind::Bool | Kind::Rip => {
                    let on = match &c {
                        Common::Same(v) => Some(v.as_bool().unwrap_or(!v.is_null() && v != &Value::String(String::new()))),
                        Common::Mixed => None,
                    };
                    self.flags.insert(fd.key, on);
                }
                _ => {
                    let (text, placeholder) = match &c {
                        Common::Same(v) => (text_of(v), ""),
                        Common::Mixed => (String::new(), "Mixed"),
                    };
                    let input = if fd.kind == Kind::Area {
                        text_input::new_multiline(window, cx, 16, &text)
                    } else {
                        text_input::new_state(window, cx, placeholder, &text)
                    };
                    cx.subscribe_in(&input, window, |_, _, _: &InputEvent, _, cx| cx.notify()).detach();
                    self.inputs.insert(fd.key, input);
                }
            }
            self.base.insert(fd.key, c);
        }
        self.rows = Some(rows);
        cx.notify();
    }

    /// Fields the user changed, as a tag patch (empty strings clear).
    fn patch(&self, cx: &gpui::App) -> Map<String, Value> {
        let mut out = Map::new();
        for fd in DETAILS.iter().chain(SORTING).chain(LYRICS) {
            let base = self.base.get(fd.key);
            match fd.kind {
                Kind::Bool => {
                    let was = match base {
                        Some(Common::Same(v)) => Some(v.as_bool().unwrap_or(false)),
                        _ => None,
                    };
                    if let Some(Some(now)) = self.flags.get(fd.key)
                        && Some(*now) != was
                    {
                        out.insert(fd.key.into(), Value::Bool(*now));
                    }
                }
                Kind::Rip => {
                    let was = match base {
                        Some(Common::Same(v)) => Some(!v.is_null() && v != &Value::String(String::new())),
                        _ => None,
                    };
                    if let Some(Some(now)) = self.flags.get(fd.key)
                        && Some(*now) != was
                    {
                        if *now {
                            let keep = match base {
                                Some(Common::Same(Value::String(s))) if !s.is_empty() => s.clone(),
                                _ => "SiIvaGunner".into(),
                            };
                            out.insert("hq_rip".into(), Value::String(keep));
                            out.insert("genre".into(), Value::String(RIP_GENRE.into()));
                        } else {
                            out.insert("hq_rip".into(), Value::Null);
                            if matches!(base_text(self, "genre", cx).as_deref(), Some(RIP_GENRE)) {
                                out.insert("genre".into(), Value::Null);
                            }
                        }
                    }
                }
                _ => {
                    if self.multi() && fd.single {
                        continue;
                    }
                    let Some(input) = self.inputs.get(fd.key) else { continue };
                    let now = text_input::value(input, cx);
                    let was = match base {
                        Some(Common::Same(v)) => text_of(v),
                        _ => String::new(),
                    };
                    if now == was {
                        continue;
                    }
                    let v = if now.trim().is_empty() {
                        Value::Null
                    } else if fd.kind == Kind::Int {
                        now.trim().parse::<u64>().map(Value::from).unwrap_or(Value::Null)
                    } else {
                        Value::String(now)
                    };
                    out.insert(fd.key.into(), v);
                }
            }
        }
        out
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let patch = self.patch(cx);
        let art = self.art.clone();
        let ids = self.ids.clone();
        self.saving = true;
        cx.notify();
        state::lib_task(
            cx,
            move |l| {
                let mut err = None;
                if let Some(a) = art
                    && let Err(e) = l.set_artwork(&ids, a)
                {
                    err = Some(e.to_string());
                }
                let res = (!patch.is_empty()).then(|| l.edit_tags(&ids, &patch));
                (err, res)
            },
            |(err, res), cx| {
                crate::ui::art::invalidate(cx);
                match (err, res) {
                    (Some(e), _) => state::toast(cx, e, ToastKind::Error),
                    (None, Some(r)) if !r.errors.is_empty() => state::toast(
                        cx,
                        format!("{} couldn’t be saved: {}", format::plural(r.errors.len() as u64, "file"), r.errors[0].error),
                        ToastKind::Error,
                    ),
                    (None, Some(r)) if r.moved > 0 => {
                        state::toast(cx, format!("Saved · {} renamed to match", format::plural(r.moved as u64, "file")), ToastKind::Ok)
                    }
                    _ => state::toast(cx, "Saved", ToastKind::Ok),
                }
                state::open_get_info(cx, vec![]);
            },
        );
    }

    fn pick_art(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose artwork".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(p) = paths.into_iter().next()
            {
                let _ = this.update(cx, |v, cx| {
                    v.art = Some(Some(p));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn field(&self, fd: &FieldDef, window: &Window, cx: &mut Context<Self>, t: &Theme) -> Option<AnyElement> {
        if self.multi() && fd.single {
            return None;
        }
        let key = fd.key;
        Some(match fd.kind {
            Kind::Bool | Kind::Rip => {
                let v = self.flags.get(key).copied().flatten();
                let chip = if fd.kind == Kind::Rip {
                    match self.base.get(key) {
                        Some(Common::Same(Value::String(s))) if !s.is_empty() && v == Some(true) => Some(s.clone()),
                        _ => None,
                    }
                } else {
                    None
                };
                let me = cx.entity();
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .py(px(4.))
                    .child(toggle(SharedString::from(format!("gi-{key}")), v == Some(true), t, move |on, _, cx| {
                        me.update(cx, |g, cx| {
                            g.flags.insert(key, Some(on));
                            cx.notify();
                        })
                    }))
                    .child(fd.label)
                    .when(v.is_none(), |d| d.child(div().text_color(t.fg_3).child("(mixed)")))
                    .when_some(chip, |d, c| {
                        d.child(
                            div()
                                .h(px(22.))
                                .px(px(9.))
                                .flex()
                                .items_center()
                                .rounded_full()
                                .border_1()
                                .border_color(t.border)
                                .text_size(px(12.))
                                .text_color(t.fg_2)
                                .child(c),
                        )
                    })
                    .into_any_element()
            }
            _ => {
                let input = self.inputs.get(key)?;
                let focused = text_input::is_focused(input, window, cx);
                if fd.kind == Kind::Area {
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .text_size(px(12.5))
                        .text_color(t.fg_2)
                        .child(div().font_weight(gpui::FontWeight::MEDIUM).child(fd.label))
                        .child(
                            div()
                                .h(px(320.))
                                .px(px(4.))
                                .rounded(px(t.r_sm))
                                .border_1()
                                .border_color(if focused { t.accent } else { t.border })
                                .text_color(t.fg)
                                .font_family("Cascadia Mono")
                                .child(gpui_component::input::Input::new(input).appearance(false).h_full()),
                        )
                        .into_any_element()
                } else {
                    div()
                        .when(fd.wide, |d| d.w_full())
                        .when(!fd.wide, |d| d.w(px(200.)))
                        .child(text_input::field(Some(fd.label), input, focused, t))
                        .into_any_element()
                }
            }
        })
    }
}

fn base_text(g: &GetInfo, key: &str, cx: &gpui::App) -> Option<String> {
    let k: &'static str = DETAILS.iter().find(|f| f.key == key).map(|f| f.key)?;
    g.inputs.get(k).map(|i| text_input::value(i, cx))
}

impl Render for GetInfo {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let multi = self.multi();
        let title: String = if multi {
            format!("{} selected", format::plural(self.ids.len() as u64, "song"))
        } else {
            self.rows.as_ref().and_then(|r| r.first()).map(|r| r.title.clone()).unwrap_or_else(|| "Get Info".into())
        };
        let modal = crate::shell::modal("get-info", title, 640., &t);
        let Some(rows) = self.rows.clone() else {
            return modal.child(div().flex().justify_center().py(px(60.)).child(spinner(18., &t)));
        };
        if rows.is_empty() {
            return modal.child(empty(Some(Icon::Info), "These songs are no longer in the library", None, &t));
        }
        let first = rows[0].clone();
        let dirty = !self.patch(cx).is_empty() || self.art.is_some();
        let art_el: AnyElement = match &self.art {
            Some(None) => Artwork::new(None, 300, first.album.clone()).size(120.).radius(t.r_xs).into_any_element(),
            Some(Some(p)) => {
                Artwork::new(None, 300, first.album.clone()).file(Some(p.clone())).size(120.).radius(t.r_xs).into_any_element()
            }
            None => Artwork::new(first.art_hash.as_deref(), 300, first.album.clone()).size(120.).radius(t.r_xs).into_any_element(),
        };
        let has_art = first.art_hash.is_some() || matches!(self.art, Some(Some(_)));
        let mixed = |k: &str| matches!(self.base.get(k), Some(Common::Mixed));
        let shared = |k: &str| match self.base.get(k) {
            Some(Common::Same(v)) => text_of(v),
            _ => String::new(),
        };
        let fid = first.id;
        let top = div()
            .flex()
            .gap(px(16.))
            .child(
                div().flex().flex_col().gap(px(8.)).child(art_el).child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .child(button("gi-art-replace", "Replace…").small().on_click(cx.listener(|v, _, _, cx| v.pick_art(cx))))
                        .when(has_art && !matches!(self.art, Some(None)), |d| {
                            d.child(button("gi-art-remove", "Remove").ghost().small().on_click(cx.listener(|v, _, _, cx| {
                                v.art = Some(None);
                                cx.notify();
                            })))
                        }),
                ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().overflow_hidden().whitespace_nowrap().font_weight(gpui::FontWeight::SEMIBOLD).text_size(px(15.)).child(
                        truncated(if multi {
                            if mixed("album") { "Multiple albums".into() } else { shared("album") }
                        } else {
                            first.title.clone()
                        }),
                    ))
                    .child(div().overflow_hidden().whitespace_nowrap().text_color(t.fg_2).child(truncated(if multi {
                        if mixed("albumartist") { "Multiple artists".into() } else { shared("albumartist") }
                    } else {
                        format!("{} — {}", first.artist, first.album)
                    })))
                    .when(!multi, |d| {
                        d.child(div().mt(px(6.)).child(stars(
                            "gi-stars",
                            first.rating,
                            14.,
                            true,
                            Some(Rc::new(move |s, _, cx| state::set_rating(cx, vec![fid], s))),
                            &t,
                        )))
                        .child(div().text_size(px(12.)).text_color(t.fg_3).child(format!(
                            "{} · {}",
                            format::quality(&first),
                            format::duration(first.duration_ms)
                        )))
                    })
                    .when(multi && self.ids.len() > self.tags.len(), |d| {
                        d.child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.fg_3)
                                .child(format!("Showing shared values from the first {}.", self.tags.len())),
                        )
                    }),
            );
        let mut tabs: Vec<(Tab, &str)> = vec![(Tab::Details, "Details"), (Tab::Sorting, "Sorting & IDs")];
        if !multi {
            tabs.push((Tab::Lyrics, "Lyrics"));
            tabs.push((Tab::File, "File"));
        }
        tabs.push((Tab::MusicBrainz, "MusicBrainz"));
        let tabbar = div().flex().flex_wrap().gap(px(8.)).children(tabs.into_iter().map(|(tb, label)| {
            pill(SharedString::from(format!("gi-tab-{label}")), label, self.tab == tb, &t).on_click(cx.listener(move |v, _, _, cx| {
                v.tab = tb;
                cx.notify();
            }))
        }));
        let body: AnyElement = match self.tab {
            Tab::Details | Tab::Sorting | Tab::Lyrics => {
                let defs = match self.tab {
                    Tab::Details => DETAILS,
                    Tab::Sorting => SORTING,
                    _ => LYRICS,
                };
                div()
                    .flex()
                    .flex_wrap()
                    .gap_x(px(14.))
                    .gap_y(px(12.))
                    .children(defs.iter().filter_map(|fd| self.field(fd, window, cx, &t)))
                    .into_any_element()
            }
            Tab::File => {
                let tg = self.tags.first().cloned().unwrap_or_default();
                let g = |k: &str| tg.get(k).filter(|v| !v.is_null()).map(text_of).unwrap_or_else(|| "—".into());
                let mut kv: Vec<(&str, String)> = vec![
                    ("Location", first.rel_path.clone()),
                    ("Format", format::quality(&first)),
                    ("Sample rate", format!("{:.1} kHz", first.sample_rate as f32 / 1000.)),
                    ("Bit rate", format!("{} kbps", (first.bitrate as f32 / 1000.).round())),
                    ("Duration", format::duration(first.duration_ms)),
                    ("Added", format::relative_time(Some(first.added_at))),
                    ("Plays", first.play_count.to_string()),
                    ("Source", first.source.clone().unwrap_or_else(|| "import".into())),
                    (
                        "ReplayGain",
                        first
                            .rg_track_gain
                            .map(|g| {
                                format!("{g:.2} dB track{}", first.rg_album_gain.map(|a| format!(" · {a:.2} dB album")).unwrap_or_default())
                            })
                            .unwrap_or_else(|| "—".into()),
                    ),
                    ("MusicBrainz recording", g("musicbrainz_recordingid")),
                    ("MusicBrainz release", g("musicbrainz_albumid")),
                    ("AcoustID", g("acoustid_id")),
                    ("TIDAL track", first.tidal_track_id.clone().unwrap_or_else(|| "—".into())),
                    ("Bandcamp item", first.bandcamp_item_id.clone().unwrap_or_else(|| "—".into())),
                ];
                if tg.get("youtube_video_id").is_some_and(|v| !v.is_null()) {
                    kv.push(("YouTube video", g("youtube_video_id")));
                    kv.push(("Uploaded", g("youtube_uploaded")));
                }
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .text_size(px(13.))
                    .children(kv.into_iter().map(|(k, v)| {
                        div()
                            .flex()
                            .gap(px(16.))
                            .child(div().w(px(160.)).flex_none().text_color(t.fg_2).child(k))
                            .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().child(truncated(v)))
                    }))
                    .into_any_element()
            }
            Tab::MusicBrainz => self.mb_tab(cx, &t),
        };
        let reveal = (!multi).then(|| {
            button("gi-reveal", "Show in File Explorer")
                .ghost()
                .icon(Icon::Folder)
                .on_click(move |_, _, cx| state::lib_task(cx, move |l| l.reveal(fid), |_, _| {}))
        });
        modal
            .child(
                div()
                    .id("gi-body")
                    .px(px(24.))
                    .pt(px(8.))
                    .pb(px(18.))
                    .max_h(px(560.))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .child(top)
                    .child(tabbar)
                    .child(body),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(20.))
                    .pt(px(14.))
                    .pb(px(18.))
                    .children(reveal)
                    .child(div().flex_1())
                    .child(button("gi-cancel", "Cancel").ghost().on_click(|_, _, cx| state::open_get_info(cx, vec![])))
                    .child(
                        button("gi-save", if self.saving { "Saving…" } else { "Save" })
                            .primary()
                            .disabled(!dirty || self.saving)
                            .on_click(cx.listener(|v, _, _, cx| v.save(cx))),
                    ),
            )
    }
}
