//! First-run welcome (port of `shell/Onboarding.tsx`): a few short steps — welcome, the library,
//! the look, playback, where music comes from, tips. Finishing sets `ui.onboarded`.

use gpui::{
    AnyElement, App, Context, InteractiveElement, IntoElement, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled,
    Window, div, prelude::FluentBuilder, px,
};

use crate::{
    state::{Route, app_state, backend},
    theme::{ACCENTS, Rgb, builtin_themes, theme},
    ui::{Icon, button, ic},
};

pub struct Onboarding {
    step: usize,
}

const STEPS: usize = 6;

impl Onboarding {
    pub fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&app_state(cx), |_, _, cx| cx.notify()).detach();
        Onboarding { step: 0 }
    }
}

fn finish(to: Option<Route>, cx: &mut App) {
    app_state(cx).update(cx, |s, cx| {
        s.set_setting("ui.onboarded", true.into(), cx);
        s.onboarding = false;
        if let Some(r) = to {
            s.navigate(r, cx);
        }
        cx.notify();
    });
}

fn head(icon: Icon, kicker: &str, title: &str, body: &str, cx: &App) -> AnyElement {
    let t = theme(cx);
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(div().size(px(44.)).rounded(px(12.)).bg(t.accent_soft).flex().items_center().justify_center().child(ic(icon, 24., t.accent)))
        .child(div().text_size(px(11.5)).font_weight(gpui::FontWeight::BOLD).text_color(t.accent).child(kicker.to_uppercase()))
        .child(div().text_size(px(28.)).font_weight(gpui::FontWeight::BOLD).child(title.to_string()))
        .when(!body.is_empty(), |d| d.child(div().text_color(t.fg_2).max_w(px(520.)).child(body.to_string())))
        .into_any_element()
}

impl Render for Onboarding {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let app = app_state(cx).read(cx);
        let body: AnyElement = match self.step {
            0 => head(
                Icon::Sparkle,
                "Welcome",
                "Welcome to Valence",
                "Your music library, kept tidy and in sync across your computers and your phone. A few quick choices and you're set.",
                cx,
            ),
            1 => {
                let root = backend(cx).lib.library_root().display().to_string();
                div()
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .child(head(Icon::Folder, "Step 1", "Your library", "Valence keeps your music in one folder, organized as Album Artist / Album / Title, with everything it knows stored in the files' tags.", cx))
                    .child(div().px(px(14.)).py(px(10.)).rounded(px(t.r_md)).bg(t.panel_2).font_family("Cascadia Mono").text_size(px(12.)).text_color(t.fg_2).child(root))
                    .into_any_element()
            }
            2 => {
                let cur = app.setting_str("ui.theme", "dark");
                let acc = app.setting_str("ui.accent", crate::theme::ACCENTS[0].id);
                div()
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .child(head(Icon::Image, "Step 2", "Make it yours", "", cx))
                    .child(div().text_size(px(12.5)).font_weight(gpui::FontWeight::SEMIBOLD).text_color(t.fg_2).child("Palette"))
                    .child(div().flex().flex_wrap().gap(px(8.)).children(builtin_themes().into_iter().map(|d| {
                        let id = d.id.clone();
                        crate::ui::pill(SharedString::from(format!("ob-th-{}", d.id)), d.name.clone(), d.id == cur, &t)
                            .on_click(move |_, _, cx| app_state(cx).update(cx, |s, cx| s.set_setting("ui.theme", id.clone().into(), cx)))
                    })))
                    .child(div().text_size(px(12.5)).font_weight(gpui::FontWeight::SEMIBOLD).text_color(t.fg_2).child("Accent"))
                    .child(div().flex().gap(px(10.)).children(ACCENTS.iter().map(|a| {
                        let id = a.id;
                        div()
                            .id(SharedString::from(format!("ob-acc-{id}")))
                            .size(px(32.))
                            .rounded_full()
                            .border_2()
                            .border_color(if acc == id { t.fg } else { gpui::transparent_black() })
                            .p(px(3.))
                            .cursor_pointer()
                            .child(div().size_full().rounded_full().bg(Rgb::hex(a.hex).map(|c| c.hsla()).unwrap_or(t.accent)))
                            .on_click(move |_, _, cx| app_state(cx).update(cx, |s, cx| s.set_setting("ui.accent", id.into(), cx)))
                    })))
                    .into_any_element()
            }
            3 => head(
                Icon::Eq,
                "Step 3",
                "How it plays",
                "Gapless playback, crossfade, ReplayGain and a 10-band equalizer live in Settings → Playback. Autoplay keeps going with similar music when the queue runs out.",
                cx,
            ),
            4 => {
                let tile = |id: &'static str, icon: Icon, title: &'static str, sub: &'static str, to: Route| {
                    div()
                        .id(id)
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .p(px(14.))
                        .rounded(px(t.r_md))
                        .bg(t.panel_2)
                        .cursor_pointer()
                        .hover(|s| s.bg(t.card_hover))
                        .child(ic(icon, 22., t.accent))
                        .child(
                            div()
                                .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(title))
                                .child(div().text_size(px(12.5)).text_color(t.fg_2).child(sub)),
                        )
                        .on_click(move |_, _, cx| finish(Some(to.clone()), cx))
                };
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(head(Icon::Download, "Step 4", "Where your music comes from", "", cx))
                    .child(tile(
                        "ob-import",
                        Icon::Inbox,
                        "Import files",
                        "Drop folders or zips on the window, or use the Inbox",
                        Route::import(),
                    ))
                    .child(tile("ob-tidal", Icon::Wave, "TIDAL", "Download what you stream", Route::tidal()))
                    .child(tile("ob-bc", Icon::Store, "Bandcamp", "Your purchases", Route::bandcamp()))
                    .child(tile(
                        "ob-rips",
                        Icon::Download,
                        "SiIvaGunner rips",
                        "High Quality Rips in their own section",
                        Route::Hqrip { tab: None },
                    ))
                    .into_any_element()
            }
            _ => div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(head(Icon::Sparkle, "All set", "A few things worth knowing", "", cx))
                .children(
                    [
                        "Ctrl+K opens the command palette: jump anywhere or search.",
                        "Right-click any song, album or playlist for more.",
                        "Press ? for every keyboard shortcut.",
                        "Ctrl+Alt+M opens the mini player from anywhere.",
                    ]
                    .into_iter()
                    .map(|tip| div().flex().gap(px(8.)).child(ic(Icon::Check, 16., t.accent)).child(tip)),
                )
                .into_any_element(),
        };
        let step = self.step;
        div().id("onboarding").size_full().occlude().flex().items_center().justify_center().bg(gpui::hsla(0., 0., 0., 0.55)).child(
            div()
                .w(px(640.))
                .rounded(px(t.r_lg))
                .bg(t.elev)
                .p(px(32.))
                .flex()
                .flex_col()
                .gap(px(24.))
                .child(div().min_h(px(260.)).child(body))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(div().flex().gap(px(6.)).children(
                            (0..STEPS).map(|i| div().size(px(8.)).rounded_full().bg(if i == step { t.accent } else { t.surface_active })),
                        ))
                        .child(div().flex_1())
                        .child(button("ob-skip", "Skip").ghost().on_click(|_, _, cx| finish(None, cx)))
                        .when(step > 0, |d| {
                            d.child(button("ob-back", "Back").on_click(cx.listener(|v, _, _, cx| {
                                v.step -= 1;
                                cx.notify();
                            })))
                        })
                        .child(button("ob-next", if step + 1 == STEPS { "Start listening" } else { "Next" }).primary().on_click(
                            cx.listener(move |v, _, _, cx| {
                                if step + 1 == STEPS {
                                    finish(None, cx)
                                } else {
                                    v.step += 1;
                                    cx.notify();
                                }
                            }),
                        )),
                ),
        )
    }
}
