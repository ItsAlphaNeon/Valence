//! Settings (port of `views/settings/**`): the section list on the left, one section at a time, and
//! the controls every section uses (cards, rows, toggles, selects, text fields that commit on
//! Enter or blur, sliders). Accounts and SiIvaGunner drive the source services (sign-in, YouTube
//! sync, the season table).

mod sections;

use std::{collections::HashMap, rc::Rc};

use gpui::{
    AnyElement, App, AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::input::{InputEvent, InputState};
use serde_json::Value;
use valence_core::shared::path_template;

use crate::ui::truncated;
use crate::{
    state::{self, MenuItem, Route, app_state},
    theme::{Theme, theme},
    ui::{Icon, button, ic, pill, slider, text_input, toggle},
    views::{common::set_header, frame},
};

pub struct SectionDef {
    pub id: &'static str,
    pub label: &'static str,
    pub icon: Icon,
    pub group: &'static str,
}

pub const SECTIONS: &[SectionDef] = &[
    SectionDef { id: "library", label: "Library", icon: Icon::Songs, group: "Library" },
    SectionDef { id: "archive", label: "Archive", icon: Icon::Disc, group: "Library" },
    SectionDef { id: "inbox", label: "Inbox", icon: Icon::Inbox, group: "Library" },
    SectionDef { id: "transcoding", label: "Transcoding", icon: Icon::Wave, group: "Importing" },
    SectionDef { id: "artwork", label: "Artwork", icon: Icon::Albums, group: "Importing" },
    SectionDef { id: "metadata", label: "Metadata", icon: Icon::Tag, group: "Importing" },
    SectionDef { id: "accounts", label: "Accounts", icon: Icon::User, group: "Importing" },
    SectionDef { id: "siivagunner", label: "SiIvaGunner", icon: Icon::Star, group: "Importing" },
    SectionDef { id: "playback", label: "Playback", icon: Icon::Volume, group: "App" },
    SectionDef { id: "appearance", label: "Appearance", icon: Icon::Smart, group: "App" },
    SectionDef { id: "discord", label: "Discord", icon: Icon::Link, group: "App" },
    SectionDef { id: "about", label: "About", icon: Icon::Info, group: "App" },
];

fn resolve(section: Option<&str>) -> &'static str {
    let s = section.unwrap_or("library");
    if let Some(d) = SECTIONS.iter().find(|d| d.id == s) {
        return d.id;
    }
    match s {
        "devices" | "device" => "about",
        "eq" | "equalizer" => "playback",
        "theme" => "appearance",
        "tidal" | "bandcamp" => "accounts",
        "transcode" => "transcoding",
        "art" => "artwork",
        "lyrics" => "metadata",
        "rips" | "seasons" | "youtube" => "siivagunner",
        _ => "library",
    }
}

pub struct SettingsView {
    pub section: &'static str,
    scroll: ScrollHandle,
    /// Text fields bound to setting keys (created on first render of their row).
    inputs: HashMap<&'static str, Entity<InputState>>,
    /// The saved value each text field last showed, so a change made elsewhere (settings loading,
    /// another device) refreshes the field without clobbering typing in progress.
    input_synced: HashMap<&'static str, String>,
    pub(crate) drags: HashMap<&'static str, f32>,
    pub(crate) info: Vec<(String, String)>,
    /// SiIvaGunner season table: what the service has, the unsaved edit, and its text fields.
    pub(crate) seasons: Option<Vec<valence_sources::youtube::SeasonInfo>>,
    pub(crate) season_draft: Option<Vec<valence_sources::youtube::SeasonDef>>,
    pub(crate) season_inputs: HashMap<String, (Entity<InputState>, Entity<InputState>)>,
    pub(crate) season_covers: HashMap<String, (usize, std::sync::Arc<gpui::Image>)>,
    pub(crate) seasons_busy: bool,
    seasons_requested: bool,
    _subs: Vec<Subscription>,
}

impl SettingsView {
    pub fn new(section: Option<String>, scroll: ScrollHandle, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&app_state(cx), |_, _, cx| cx.notify()).detach();
        cx.observe(&state::playback(cx), |_, _, cx| cx.notify()).detach();
        cx.observe(&crate::sources::model(cx), |_, _, cx| cx.notify()).detach();
        cx.observe(&crate::imports::model(cx), |_, _, cx| cx.notify()).detach();
        cx.observe(&crate::updater::model(cx), |_, _, cx| cx.notify()).detach();
        set_header(None, false, Some("Settings".into()), None, cx);
        let lib = state::backend(cx).lib.clone();
        cx.spawn(async move |this, cx| {
            let info = cx.background_spawn(async move { lib.app_info() }).await;
            let _ = this.update(cx, |v, cx| {
                v.info = info;
                cx.notify();
            });
        })
        .detach();
        SettingsView {
            section: resolve(section.as_deref()),
            scroll,
            inputs: HashMap::new(),
            input_synced: HashMap::new(),
            drags: HashMap::new(),
            info: vec![],
            seasons: None,
            season_draft: None,
            season_inputs: HashMap::new(),
            season_covers: HashMap::new(),
            seasons_busy: false,
            seasons_requested: false,
            _subs: vec![],
        }
    }

    /// Loads the season table once (on first render of the SiIvaGunner section).
    pub(crate) fn ensure_seasons(&mut self, cx: &mut Context<Self>) {
        if self.seasons_requested || crate::sources::service(cx).is_none() {
            return;
        }
        self.seasons_requested = true;
        let me = cx.entity().downgrade();
        crate::sources::call(
            cx,
            |s| s.youtube.season_info(),
            move |r, cx| match r {
                Ok(v) => {
                    let _ = me.update(cx, |this, cx| {
                        this.seasons = Some(v);
                        cx.notify()
                    });
                }
                Err(e) => state::toast(cx, e.message, state::ToastKind::Error),
            },
        );
    }

    /// The name and start-date fields of one season row; edits go into the draft.
    pub(crate) fn season_fields(
        &mut self,
        def: &valence_sources::youtube::SeasonDef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<InputState>, Entity<InputState>) {
        if let Some(f) = self.season_inputs.get(&def.key) {
            return f.clone();
        }
        let name = text_input::new_state(window, cx, "Season name", &def.name);
        let start = text_input::new_state(window, cx, "YYYY-MM-DD", &def.start);
        for (input, is_name) in [(&name, true), (&start, false)] {
            let key = def.key.clone();
            let sub = cx.subscribe_in(input, window, move |this, input, ev: &InputEvent, _, cx| {
                if let InputEvent::Change = ev {
                    let v = text_input::value(input, cx);
                    let mut rows = this.season_rows();
                    if let Some(r) = rows.iter_mut().find(|r| r.key == key) {
                        let field = if is_name { &mut r.name } else { &mut r.start };
                        if *field == v {
                            return;
                        }
                        *field = v;
                        this.season_draft = Some(rows);
                        cx.notify();
                    }
                }
            });
            self._subs.push(sub);
        }
        self.season_inputs.insert(def.key.clone(), (name.clone(), start.clone()));
        (name, start)
    }

    /// The rows shown: the unsaved edit, else what the service has.
    pub(crate) fn season_rows(&self) -> Vec<valence_sources::youtube::SeasonDef> {
        self.season_draft.clone().unwrap_or_else(|| self.seasons.iter().flatten().map(|s| s.season.clone()).collect())
    }

    /// A season's cover (a data URL from the service) as an image.
    pub(crate) fn season_cover(&mut self, key: &str, data_url: &str) -> Option<std::sync::Arc<gpui::Image>> {
        use base64::Engine;
        if let Some((len, img)) = self.season_covers.get(key)
            && *len == data_url.len()
        {
            return Some(img.clone());
        }
        let (head, data) = data_url.strip_prefix("data:")?.split_once(',')?;
        let bytes = base64::engine::general_purpose::STANDARD.decode(data).ok()?;
        let format = match head.split(';').next().unwrap_or("") {
            "image/png" => gpui::ImageFormat::Png,
            "image/webp" => gpui::ImageFormat::Webp,
            "image/gif" => gpui::ImageFormat::Gif,
            "image/svg+xml" => gpui::ImageFormat::Svg,
            _ => gpui::ImageFormat::Jpeg,
        };
        let img = std::sync::Arc::new(gpui::Image::from_bytes(format, bytes));
        self.season_covers.insert(key.to_string(), (data_url.len(), img.clone()));
        Some(img)
    }

    /// The text field bound to `key` (commits on Enter / blur).
    pub(crate) fn input(
        &mut self,
        key: &'static str,
        placeholder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let v = saved_text(key, cx);
        if let Some(i) = self.inputs.get(key).cloned() {
            if self.input_synced.get(key) != Some(&v) {
                if !text_input::is_focused(&i, window, cx) {
                    text_input::set_value(&i, &v, window, cx);
                }
                self.input_synced.insert(key, v);
            }
            return i;
        }
        self.input_synced.insert(key, v.clone());
        let input = text_input::new_state(window, cx, placeholder, &v);
        let sub = cx.subscribe_in(&input, window, move |_, input, ev: &InputEvent, _, cx| match ev {
            InputEvent::PressEnter { .. } | InputEvent::Blur => {
                let v = text_input::value(input, cx).trim().to_string();
                if key == valence_sources::youtube::service::PLAYLIST_KEY
                    && let Some(e) = crate::sources::playlist_error(&v)
                {
                    state::toast(cx, e, state::ToastKind::Error);
                    return;
                }
                if key == TEMPLATE_KEY
                    && let Some(e) = path_template::template_error(&v)
                {
                    state::toast(cx, e, state::ToastKind::Error);
                    return;
                }
                if v != saved_text(key, cx) {
                    let msg = if key == TEMPLATE_KEY { "Path template saved" } else { "Saved" };
                    app_state(cx).update(cx, |s, cx| {
                        s.set_setting(key, if v.is_empty() { Value::Null } else { Value::String(v) }, cx);
                        s.toast(msg, state::ToastKind::Ok, None, cx);
                    });
                }
            }
            _ => cx.notify(),
        });
        self._subs.push(sub);
        self.inputs.insert(key, input.clone());
        input
    }
}

/// The library's file-naming template setting.
pub(crate) const TEMPLATE_KEY: &str = "library.template";

/// A text setting's saved value ("" when unset; the template falls back to the default).
pub(crate) fn saved_text(key: &str, cx: &App) -> String {
    match app_state(cx).read(cx).settings.get(key).and_then(Value::as_str) {
        Some(v) => v.to_string(),
        None if key == TEMPLATE_KEY => path_template::DEFAULT_TEMPLATE.to_string(),
        None => String::new(),
    }
}

// ---- building blocks ----

pub fn section_head(icon: Icon, title: &str, lede: Option<&str>, t: &Theme) -> AnyElement {
    div()
        .flex()
        .gap(px(14.))
        .items_start()
        .mt(px(2.))
        .mb(px(18.))
        .child(
            div()
                .flex_none()
                .size(px(38.))
                .rounded(px(10.))
                .bg(t.accent_soft)
                .flex()
                .items_center()
                .justify_center()
                .child(ic(icon, 20., t.accent)),
        )
        .child(
            div()
                .flex_1()
                .child(
                    div().text_size(px(20.)).font_weight(gpui::FontWeight::BOLD).line_height(gpui::relative(1.2)).child(title.to_string()),
                )
                .when_some(lede, |d, l| {
                    d.child(div().mt(px(3.)).max_w(px(620.)).text_size(px(12.5)).text_color(t.fg_2).child(l.to_string()))
                }),
        )
        .into_any_element()
}

pub fn card(title: Option<&str>, aside: Option<AnyElement>, rows: Vec<AnyElement>, t: &Theme) -> AnyElement {
    let mut d = div().rounded(px(t.r_md)).pt(px(14.)).px(px(18.)).pb(px(8.)).mb(px(14.)).bg(t.panel_2);
    if title.is_some() || aside.is_some() {
        d = d.child(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .min_h(px(22.))
                .mb(px(4.))
                .when_some(title, |d, title| d.child(div().text_size(px(16.)).font_weight(gpui::FontWeight::BOLD).child(title.to_string())))
                .when_some(aside, |d, a| d.child(div().ml_auto().flex().items_center().gap(px(8.)).child(a))),
        );
    }
    for (i, r) in rows.into_iter().enumerate() {
        d = d.child(div().when(i > 0, |d| d.border_t_1().border_color(t.sep)).child(r));
    }
    d.into_any_element()
}

/// `.setting-row`: label and description on the left, the control on the right.
pub fn row(label: &str, desc: Option<String>, control: Option<AnyElement>, t: &Theme) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(16.))
        .py(px(12.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(label.to_string()))
                .when_some(desc, |d, desc| d.child(div().mt(px(3.)).text_size(px(12.5)).text_color(t.fg_2).child(desc))),
        )
        .when_some(control, |d, c| d.child(div().flex_none().flex().items_center().gap(px(8.)).max_w(gpui::relative(0.6)).child(c)))
        .into_any_element()
}

/// Label on top, control below (long inputs).
pub fn stack_row(label: &str, desc: Option<String>, control: AnyElement, t: &Theme) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .py(px(12.))
        .child(
            div()
                .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(label.to_string()))
                .when_some(desc, |d, desc| d.child(div().mt(px(3.)).text_size(px(12.5)).text_color(t.fg_2).child(desc))),
        )
        .child(control)
        .into_any_element()
}

pub fn toggle_row(key: &'static str, fallback: bool, label: &str, desc: Option<&str>, cx: &App) -> AnyElement {
    let t = theme(cx);
    let on = app_state(cx).read(cx).setting_bool(key, fallback);
    row(
        label,
        desc.map(str::to_string),
        Some(
            toggle(SharedString::from(format!("tg-{key}")), on, &t, move |v, _, cx| {
                app_state(cx).update(cx, |s, cx| s.set_setting(key, v.into(), cx))
            })
            .into_any_element(),
        ),
        &t,
    )
}

/// A `<select>`: the current value in an outlined box; the choices open as a menu.
pub fn select_box(id: impl Into<SharedString>, current: &str, items: Vec<MenuItem>, width: Option<f32>, t: &Theme) -> AnyElement {
    let items = Rc::new(items);
    div()
        .id(id.into())
        .h(px(36.))
        .when_some(width, |d, w| d.w(px(w)))
        .flex()
        .items_center()
        .gap(px(6.))
        .pl(px(12.))
        .pr(px(6.))
        .rounded(px(t.r_sm))
        .border_1()
        .border_color(t.border)
        .text_size(px(13.5))
        .text_color(t.fg)
        .cursor_pointer()
        .hover(|s| s.border_color(t.fg_3))
        .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().child(truncated(current.to_string())))
        .child(ic(Icon::ArrowDropDown, 20., t.fg_2))
        .on_click(move |e, _, cx| state::show_menu(cx, e.position(), (*items).clone()))
        .into_any_element()
}

pub fn select_setting(
    key: &'static str,
    fallback: &str,
    options: &[(&'static str, &'static str)],
    width: Option<f32>,
    cx: &App,
) -> AnyElement {
    let t = theme(cx);
    let v = app_state(cx).read(cx).setting_str(key, fallback);
    let label = options.iter().find(|o| o.0 == v).map(|o| o.1).unwrap_or(options[0].1);
    let items = options
        .iter()
        .map(|(val, l)| {
            let val = *val;
            MenuItem::new(*l, move |_, cx| app_state(cx).update(cx, |s, cx| s.set_setting(key, val.into(), cx))).checked(val == v)
        })
        .collect();
    select_box(SharedString::from(format!("sel-{key}")), label, items, width, &t)
}

/// Outlined pills, the chosen one in the accent (`Segmented`).
pub fn seg_setting(key: &'static str, fallback: &str, options: &[(&'static str, &'static str)], cx: &App) -> AnyElement {
    let t = theme(cx);
    let v = app_state(cx).read(cx).setting_str(key, fallback);
    div()
        .flex()
        .flex_wrap()
        .gap(px(8.))
        .children(options.iter().map(|(val, label)| {
            let val = *val;
            pill(SharedString::from(format!("seg-{key}-{val}")), *label, v == val, &t)
                .on_click(move |_, _, cx| app_state(cx).update(cx, |s, cx| s.set_setting(key, val.into(), cx)))
        }))
        .into_any_element()
}

/// `.set-slider`: a slider 260 wide with its value on the right.
pub fn slider_control(
    id: &'static str,
    value: f32,
    max: f32,
    label: String,
    on_change: impl Fn(f32, &mut Window, &mut App) + 'static,
    on_commit: impl Fn(f32, &mut Window, &mut App) + 'static,
    t: &Theme,
) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .w(px(260.))
        .child(slider(id, value, max).on_change(on_change).on_commit(on_commit))
        .child(div().w(px(58.)).flex_none().flex().justify_end().text_size(px(12.)).text_color(t.fg_2).child(label))
        .into_any_element()
}

pub fn path_line(path: Option<String>, empty: &str, t: &Theme) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .py(px(8.))
        .child(ic(Icon::Folder, 16., t.fg_2))
        .child(match path.clone() {
            Some(p) => div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .font_family("Cascadia Mono")
                .text_size(px(12.))
                .child(truncated(p)),
            None => div().flex_1().text_color(t.fg_3).child(empty.to_string()),
        })
        .when_some(path, |d, p| {
            d.child(
                button(SharedString::from(format!("open-{p}")), "Show in Explorer").ghost().small().on_click(move |_, _, _| open_path(&p)),
            )
        })
        .into_any_element()
}

pub fn open_path(p: &str) {
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("explorer").arg(p).spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("xdg-open").arg(p).spawn();
    }
}

pub fn stat(label: &str, value: String, t: &Theme) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(2.))
        .min_w(px(110.))
        .child(div().text_size(px(22.)).font_weight(gpui::FontWeight::BOLD).child(value))
        .child(div().text_size(px(12.)).text_color(t.fg_2).child(label.to_string()))
        .into_any_element()
}

pub fn note(text: &str, t: &Theme) -> AnyElement {
    div()
        .flex()
        .items_start()
        .gap(px(8.))
        .my(px(8.))
        .max_w(px(620.))
        .text_size(px(12.5))
        .text_color(t.fg_2)
        .child(ic(Icon::Info, 14., t.fg_3))
        .child(text.to_string())
        .into_any_element()
}

/// The text field for `key` in an outlined box (or underlined when `underline`).
pub fn text_setting(
    v: &mut SettingsView,
    key: &'static str,
    placeholder: &str,
    window: &mut Window,
    cx: &mut Context<SettingsView>,
) -> AnyElement {
    let t = theme(cx);
    let input = v.input(key, placeholder, window, cx);
    let focused = text_input::is_focused(&input, window, cx);
    text_input::boxed(&input, focused, None, &t).into_any_element()
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let cur = self.section;
        let mut nav = div().flex().flex_col().gap(px(14.)).w(px(188.)).flex_none();
        for group in ["Library", "Importing", "App"] {
            let mut g = div().flex().flex_col().child(
                div().px(px(10.)).pb(px(4.)).text_size(px(11.)).font_weight(gpui::FontWeight::SEMIBOLD).text_color(t.fg_3).child(group),
            );
            for s in SECTIONS.iter().filter(|s| s.group == group) {
                let on = s.id == cur;
                let id = s.id;
                g = g.child(
                    div()
                        .id(SharedString::from(format!("set-nav-{}", s.id)))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .h(px(30.))
                        .px(px(10.))
                        .rounded(px(8.))
                        .text_size(px(13.))
                        .text_color(t.fg)
                        .when(on, |d| d.bg(t.accent_soft).font_weight(gpui::FontWeight::SEMIBOLD))
                        .when(!on, |d| d.hover(|s| s.bg(t.surface_hover)))
                        .cursor_pointer()
                        .child(ic(s.icon, 16., t.accent))
                        .child(s.label)
                        .on_click(move |_, _, cx| {
                            app_state(cx).update(cx, |st, cx| st.go(Route::Settings { section: Some(id.into()) }, true, cx))
                        }),
                );
            }
            nav = nav.child(g);
        }
        let content = sections::render(self, window, cx);
        let head = crate::ui::view_head("Settings", Some("Changes take effect right away.".into()), vec![], &t);
        let layout = div()
            .flex()
            .items_start()
            .gap(px(32.))
            .pb(px(24.))
            .child(nav)
            .child(div().flex_1().min_w_0().max_w(px(780.)).children(content));
        frame("settings", &self.scroll, vec![head.into_any_element(), layout.into_any_element()], cx)
    }
}
