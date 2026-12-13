//! The main window (port of `shell/App.tsx`): top bar | sidebar · main panel · right panel |
//! player bar, plus the overlays (art viewer, command palette, shortcuts, Get Info, onboarding,
//! prompts, toasts, context menus) and the app-wide keyboard shortcuts as GPUI actions.

pub mod art_viewer;
pub mod lyrics;
pub mod main_area;
pub mod onboarding;
pub mod palette;
pub mod playerbar;
pub mod rightpanel;
pub mod shortcuts;
pub mod sidebar;
pub mod topbar;

use gpui::{
    AnyView, App, AppContext, Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement, KeyBinding, MouseButton,
    ParentElement, Render, SharedString, StatefulInteractiveElement, StyleRefinement, Styled, Subscription, Window, actions, div,
    prelude::FluentBuilder, px,
};
use gpui_component::input::InputState;

use crate::ui::truncated;
use crate::{
    backend::PlayerCommand,
    state::{self, AppState, Panel, Route, ToastKind, app_state, cmd, playback},
    theme::theme,
    ui::{self, Icon, button, ic, text_input},
};

actions!(
    valence,
    [
        TogglePlay,
        NextTrack,
        PrevTrack,
        VolumeUp,
        VolumeDown,
        SeekForward,
        SeekBack,
        ToggleShuffle,
        CycleRepeat,
        ToggleMute,
        GoBack,
        GoForward,
        OpenSettings,
        ZoomIn,
        ZoomOut,
        ZoomReset,
        ToggleLyrics,
        ToggleQueue,
        ToggleInfo,
        NewPlaylist,
        LikeCurrent,
        ToggleSidebar,
        ToggleRightPanel,
        ToggleMini,
        TogglePalette,
        ToggleShortcuts,
        FocusSearch,
        Escape,
    ]
);

/// Key bindings mirroring `useShortcuts` in App.tsx. Plain-key ones don't fire while typing.
pub fn bind_keys(cx: &mut App) {
    let not_typing = Some("!Input");
    cx.bind_keys([
        KeyBinding::new("ctrl-k", TogglePalette, None),
        KeyBinding::new("escape", Escape, not_typing),
        KeyBinding::new("alt-left", GoBack, None),
        KeyBinding::new("alt-right", GoForward, None),
        KeyBinding::new("ctrl-,", OpenSettings, None),
        KeyBinding::new("ctrl-=", ZoomIn, None),
        KeyBinding::new("ctrl-+", ZoomIn, None),
        KeyBinding::new("ctrl--", ZoomOut, None),
        KeyBinding::new("ctrl-0", ZoomReset, None),
        KeyBinding::new("ctrl-l", ToggleLyrics, None),
        KeyBinding::new("ctrl-u", ToggleQueue, None),
        KeyBinding::new("ctrl-i", ToggleInfo, not_typing),
        KeyBinding::new("ctrl-n", NewPlaylist, None),
        KeyBinding::new("alt-shift-b", LikeCurrent, None),
        KeyBinding::new("alt-shift-l", ToggleSidebar, None),
        KeyBinding::new("alt-shift-r", ToggleRightPanel, None),
        KeyBinding::new("ctrl-shift-m", ToggleMini, None),
        KeyBinding::new("ctrl-f", FocusSearch, None),
        KeyBinding::new("space", TogglePlay, not_typing),
        KeyBinding::new("ctrl-right", NextTrack, not_typing),
        KeyBinding::new("ctrl-left", PrevTrack, not_typing),
        KeyBinding::new("ctrl-up", VolumeUp, not_typing),
        KeyBinding::new("ctrl-down", VolumeDown, not_typing),
        KeyBinding::new("shift-right", SeekForward, not_typing),
        KeyBinding::new("shift-left", SeekBack, not_typing),
        KeyBinding::new("ctrl-s", ToggleShuffle, not_typing),
        KeyBinding::new("ctrl-r", CycleRepeat, not_typing),
        KeyBinding::new("m", ToggleMute, not_typing),
        KeyBinding::new("shift-/", ToggleShortcuts, not_typing),
        KeyBinding::new("?", ToggleShortcuts, not_typing),
    ]);
}

const ZOOMS: [f64; 9] = [0.75, 0.8, 0.9, 1., 1.1, 1.2, 1.3, 1.4, 1.5];

fn step_zoom(dir: i32, cx: &mut App) {
    let app = app_state(cx);
    let cur = app.read(cx).setting_f64("ui.zoom", 1.);
    let i = ZOOMS.iter().position(|z| *z >= cur - 0.001).unwrap_or(3) as i32;
    let next = if dir == 0 { 1. } else { ZOOMS[(i + dir).clamp(0, ZOOMS.len() as i32 - 1) as usize] };
    app.update(cx, |s, cx| {
        s.set_setting("ui.zoom", next.into(), cx);
        s.toast(format!("Zoom {}%", (next * 100.).round()), ToastKind::Info, None, cx);
    });
}

pub struct Shell {
    focus: FocusHandle,
    topbar: Entity<topbar::TopBar>,
    sidebar: Entity<sidebar::Sidebar>,
    main: Entity<main_area::MainArea>,
    right: Entity<rightpanel::RightPanel>,
    playerbar: Entity<playerbar::PlayerBar>,
    palette: Option<Entity<palette::CommandPalette>>,
    prompt: Option<(Entity<InputState>, state::Prompt)>,
    get_info: Option<Entity<crate::views::get_info::GetInfo>>,
    duplicates: Option<Entity<crate::views::import::duplicates::DuplicatePrompt>>,
    onboarding: Option<Entity<onboarding::Onboarding>>,
    taskbar: Option<f32>,
    title: String,
    _subs: Vec<Subscription>,
}

impl Shell {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let app = app_state(cx);
        let subs = vec![cx.observe_in(&app, window, |this: &mut Shell, app, window, cx| this.sync_overlays(&app, window, cx))];
        let focus = cx.focus_handle();
        window.focus(&focus);
        // Close to tray (Settings → Appearance), else closing the main window quits (mini player too).
        window.on_window_should_close(cx, |window, cx| {
            if crate::tray::keeps_running(cx) {
                crate::platform::hide_window(window);
                false
            } else {
                cx.quit();
                true
            }
        });
        Shell {
            focus,
            topbar: cx.new(|cx| topbar::TopBar::new(window, cx)),
            sidebar: cx.new(sidebar::Sidebar::new),
            main: cx.new(|cx| main_area::MainArea::new(window, cx)),
            right: cx.new(|cx| rightpanel::RightPanel::new(window, cx)),
            playerbar: cx.new(playerbar::PlayerBar::new),
            palette: None,
            prompt: None,
            get_info: None,
            duplicates: None,
            onboarding: None,
            taskbar: None,
            title: String::new(),
            _subs: subs,
        }
    }

    /// Creates / drops the overlay views that own text inputs as AppState opens and closes them.
    fn sync_overlays(&mut self, app: &Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) {
        let s = app.read(cx);
        let (want_palette, prompt, get_info, onboarding) = (s.palette, s.prompt.clone(), s.get_info.clone(), s.onboarding);
        let duplicates = s.duplicates.clone();
        // Taskbar progress while the library scans (imports, phase 2, will report here too).
        let progress = s.scan.filter(|p| p.1 > 0).map(|(d, t)| d as f32 / t as f32);
        if progress != self.taskbar {
            self.taskbar = progress;
            crate::platform::set_taskbar_progress(window, progress);
        }
        if want_palette && self.palette.is_none() {
            self.palette = Some(cx.new(|cx| palette::CommandPalette::new(window, cx)));
        } else if !want_palette && self.palette.is_some() {
            self.palette = None;
            window.focus(&self.focus);
        }
        match (prompt, &self.prompt) {
            (Some(p), None) => {
                let input = text_input::new_state(window, cx, "", &p.initial);
                input.update(cx, |i, cx| i.focus(window, cx));
                self.prompt = Some((input, p));
            }
            (None, Some(_)) => {
                self.prompt = None;
                window.focus(&self.focus);
            }
            _ => {}
        }
        match (get_info, &self.get_info) {
            (Some(ids), None) => self.get_info = Some(cx.new(|cx| crate::views::get_info::GetInfo::new(ids, window, cx))),
            (None, Some(_)) => {
                self.get_info = None;
                window.focus(&self.focus);
            }
            _ => {}
        }
        match (duplicates, &self.duplicates) {
            (Some(id), None) => {
                self.duplicates = Some(cx.new(|cx| crate::views::import::duplicates::DuplicatePrompt::new(id, window, cx)));
            }
            (None, Some(_)) => {
                self.duplicates = None;
                window.focus(&self.focus);
            }
            _ => {}
        }
        if onboarding && self.onboarding.is_none() {
            self.onboarding = Some(cx.new(|cx| onboarding::Onboarding::new(window, cx)));
        } else if !onboarding {
            self.onboarding = None;
        }
        cx.notify();
    }

    fn on_escape(&mut self, _: &Escape, window: &mut Window, cx: &mut Context<Self>) {
        let app = app_state(cx);
        app.update(cx, |s, cx| {
            if s.menu.is_some() {
                s.menu = None;
            } else if s.art_view.is_some() {
                s.art_view = None;
            } else if s.palette {
                s.palette = false;
            } else if s.shortcuts {
                s.shortcuts = false;
            } else if s.prompt.is_some() {
                s.prompt = None;
            } else if s.get_info.is_some() {
                s.get_info = None;
            } else if s.duplicates.is_some() {
                s.duplicates = None;
            } else if s.drawer.is_some() && !s.onboarding {
                s.set_drawer(None, cx);
            }
            cx.notify();
        });
        window.focus(&self.focus);
    }

    fn render_prompt(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let (input, p) = self.prompt.as_ref()?;
        let t = theme(cx);
        let focused = text_input::is_focused(input, window, cx);
        let text = text_input::value(input, cx);
        let ok = {
            let input = input.clone();
            let f = p.on_ok.clone();
            move |window: &mut Window, cx: &mut App| {
                let v = text_input::value(&input, cx).trim().to_string();
                if v.is_empty() {
                    return;
                }
                app_state(cx).update(cx, |s, cx| {
                    s.prompt = None;
                    cx.notify();
                });
                f(v, window, cx);
            }
        };
        let ok2 = ok.clone();
        Some(
            modal("prompt", p.title.clone(), 420., &t)
                .child(
                    div()
                        .px(px(24.))
                        .pt(px(8.))
                        .pb(px(18.))
                        .on_action(move |_: &gpui_component::input::Enter, w, cx| ok2(w, cx))
                        .child(text_input::field(Some(&p.label), input, focused, &t)),
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .px(px(20.))
                        .pt(px(14.))
                        .pb(px(18.))
                        .child(button("prompt-cancel", "Cancel").ghost().on_click(|_, _, cx| {
                            app_state(cx).update(cx, |s, cx| {
                                s.prompt = None;
                                cx.notify();
                            })
                        }))
                        .child(
                            button("prompt-ok", p.ok.clone())
                                .primary()
                                .disabled(text.trim().is_empty())
                                .on_click(move |_, w, cx| ok(w, cx)),
                        ),
                )
                .into_any_element(),
        )
    }
}

/// The open yes/no dialog, if any.
fn render_confirm(cx: &mut App) -> Option<gpui::AnyElement> {
    let c = app_state(cx).read(cx).confirm.clone()?;
    let t = theme(cx);
    let close = |cx: &mut App| {
        app_state(cx).update(cx, |s, cx| {
            s.confirm = None;
            cx.notify();
        })
    };
    let on_ok = c.on_ok.clone();
    let mut ok = button("confirm-ok", c.ok.clone()).primary().on_click(move |_, w, cx| {
        close(cx);
        on_ok(w, cx);
    });
    if let Some(i) = c.ok_icon {
        ok = ok.icon(i);
    }
    Some(
        modal("confirm", c.title.clone(), 440., &t)
            .child(div().px(px(24.)).pt(px(4.)).pb(px(8.)).flex().flex_col().gap(px(10.)).text_size(t.fs(14.)).text_color(t.fg_2).children(
                c.body.iter().map(|line| {
                    match line.strip_prefix("• ") {
                        Some(item) => div()
                            .flex()
                            .gap(px(8.))
                            .pl(px(6.))
                            .child(div().text_color(t.fg_3).child("•"))
                            .child(div().flex_1().child(SharedString::from(item.to_string())))
                            .into_any_element(),
                        None => div().child(line.clone()).into_any_element(),
                    }
                }),
            ))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .px(px(20.))
                    .pt(px(14.))
                    .pb(px(18.))
                    .child(button("confirm-cancel", "Cancel").ghost().on_click(move |_, _, cx| close(cx)))
                    .child(ok),
            )
            .into_any_element(),
    )
}

/// A centered modal card on a dim scrim (`.modal`); the header has the title and a close button.
pub fn modal(id: &'static str, title: impl Into<SharedString>, width: f32, t: &crate::theme::Theme) -> gpui::Stateful<gpui::Div> {
    let title = title.into();
    div()
        .id(id)
        .occlude()
        .w(px(width))
        .max_h(gpui::relative(0.9))
        .rounded(px(t.r_lg))
        .bg(t.elev)
        .shadow(vec![gpui::BoxShadow {
            color: t.shadow_pop.3,
            offset: gpui::point(px(t.shadow_pop.0), px(t.shadow_pop.1)),
            blur_radius: px(t.shadow_pop.2),
            spread_radius: px(0.),
        }])
        .flex()
        .flex_col()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .pt(px(20.))
                .pr(px(16.))
                .pb(px(8.))
                .pl(px(24.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(22.))
                        .font_weight(gpui::FontWeight::BOLD)
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(truncated(title)),
                )
                .child(ui::IconButton::new((id, 0usize), Icon::Close).title("Close").on_click(|_, _, cx| {
                    app_state(cx).update(cx, |s, cx| {
                        s.prompt = None;
                        s.confirm = None;
                        s.get_info = None;
                        s.duplicates = None;
                        s.shortcuts = false;
                        cx.notify();
                    })
                })),
        )
}

/// The dim layer behind modals; clicking it closes them.
pub fn scrim(child: impl IntoElement, close: impl Fn(&mut Window, &mut App) + 'static) -> impl IntoElement {
    gpui::deferred(
        div()
            .id("scrim")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::hsla(0., 0., 0., 0.55))
            .occlude()
            .on_mouse_down(MouseButton::Left, move |_, w, cx| close(w, cx))
            .child(child),
    )
    .with_priority(5)
}

impl Focusable for Shell {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        if window.focused(cx).is_none() {
            window.focus(&self.focus);
        }
        // Window (and taskbar) title: "<title> • <artist>" while a track is loaded.
        let title = match &playback(cx).read(cx).state.current {
            Some(c) if !c.title.trim().is_empty() => {
                let t = if c.artist.trim().is_empty() {
                    c.title.trim().to_string()
                } else {
                    format!("{} • {}", c.title.trim(), c.artist.trim())
                };
                if t.chars().count() > 200 { format!("{}…", t.chars().take(199).collect::<String>()) } else { t }
            }
            _ => "Valence".to_string(),
        };
        if title != self.title {
            window.set_window_title(&title);
            self.title = title;
        }
        let app = app_state(cx);
        let s = app.read(cx);
        let np = s.route == Route::Nowplaying;
        let menu = s.menu.clone();
        let toasts = s.toasts.clone();
        let (art_view, shortcuts_open) = (s.art_view.clone(), s.shortcuts);
        let sidebar_w = if s.sidebar_collapsed { state::RAIL_W } else { s.sidebar_w };
        let right_w = if s.drawer.is_some() { s.right_w } else { 0. };
        let a = app.clone();
        let root = div()
            .id("shell")
            .key_context("Shell")
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .font_family("Roboto")
            .text_size(t.fs(14.))
            .line_height(gpui::relative(1.4))
            .text_color(t.fg)
            .bg(t.base)
            .on_action(cx.listener(Self::on_escape))
            // Escape in a text field (prompt, Get Info) closes the overlay it belongs to.
            .on_action(cx.listener(|this, _: &gpui_component::input::Escape, window, cx| this.on_escape(&Escape, window, cx)))
            .on_action(|_: &TogglePlay, _, cx| cmd(cx, PlayerCommand::Toggle))
            .on_action(|_: &NextTrack, _, cx| cmd(cx, PlayerCommand::Next))
            .on_action(|_: &PrevTrack, _, cx| cmd(cx, PlayerCommand::Prev))
            .on_action(|_: &VolumeUp, _, cx| {
                let v = playback(cx).read(cx).state.volume;
                cmd(cx, PlayerCommand::SetVolume((v + 0.05).min(1.)))
            })
            .on_action(|_: &VolumeDown, _, cx| {
                let v = playback(cx).read(cx).state.volume;
                cmd(cx, PlayerCommand::SetVolume((v - 0.05).max(0.)))
            })
            .on_action(|_: &SeekForward, _, cx| cmd(cx, PlayerCommand::SeekBy(10_000)))
            .on_action(|_: &SeekBack, _, cx| cmd(cx, PlayerCommand::SeekBy(-10_000)))
            .on_action(|_: &ToggleShuffle, _, cx| {
                let s = playback(cx).read(cx).state.shuffle;
                cmd(cx, PlayerCommand::SetShuffle(!s))
            })
            .on_action(|_: &CycleRepeat, _, cx| cmd(cx, PlayerCommand::CycleRepeat))
            .on_action(|_: &ToggleMute, _, cx| {
                let m = playback(cx).read(cx).state.muted;
                cmd(cx, PlayerCommand::SetMuted(!m))
            })
            .on_action({
                let a = a.clone();
                move |_: &GoBack, _, cx| a.update(cx, |s, cx| s.go_back(cx))
            })
            .on_action({
                let a = a.clone();
                move |_: &GoForward, _, cx| a.update(cx, |s, cx| s.go_forward(cx))
            })
            .on_action(|_: &OpenSettings, _, cx| state::navigate(cx, Route::Settings { section: None }))
            .on_action(|_: &ZoomIn, _, cx| step_zoom(1, cx))
            .on_action(|_: &ZoomOut, _, cx| step_zoom(-1, cx))
            .on_action(|_: &ZoomReset, _, cx| step_zoom(0, cx))
            .on_action({
                let a = a.clone();
                move |_: &ToggleLyrics, _, cx| a.update(cx, |s, cx| s.toggle_drawer(Panel::Lyrics, cx))
            })
            .on_action({
                let a = a.clone();
                move |_: &ToggleQueue, _, cx| a.update(cx, |s, cx| s.toggle_drawer(Panel::Queue, cx))
            })
            .on_action({
                let a = a.clone();
                move |_: &ToggleInfo, _, cx| a.update(cx, |s, cx| s.toggle_drawer(Panel::Info, cx))
            })
            .on_action(|_: &NewPlaylist, _, cx| state::new_playlist(cx, vec![]))
            .on_action(|_: &LikeCurrent, _, cx| {
                let cur = app_state(cx).read(cx).current.clone();
                if let Some(t) = cur {
                    state::set_liked(cx, crate::backend::LikeTarget::Tracks(vec![t.id]), !t.liked);
                }
            })
            .on_action({
                let a = a.clone();
                move |_: &ToggleSidebar, _, cx| {
                    a.update(cx, |s, cx| {
                        let c = s.sidebar_collapsed;
                        s.set_sidebar(Some(!c), None, cx)
                    })
                }
            })
            .on_action({
                let a = a.clone();
                move |_: &ToggleRightPanel, _, cx| {
                    a.update(cx, |s, cx| {
                        let p = s.drawer.unwrap_or(Panel::Info);
                        s.toggle_drawer(p, cx)
                    })
                }
            })
            .on_action(|_: &ToggleMini, _, cx| crate::mini::toggle(cx))
            .on_action(cx.listener(|this, _: &FocusSearch, window, cx| this.topbar.update(cx, |tb, cx| tb.focus_search(window, cx))))
            .on_action({
                let a = a.clone();
                move |_: &TogglePalette, _, cx| {
                    a.update(cx, |s, cx| {
                        s.palette = !s.palette;
                        cx.notify();
                    })
                }
            })
            .on_action({
                let a = a.clone();
                move |_: &ToggleShortcuts, _, cx| {
                    a.update(cx, |s, cx| {
                        s.shortcuts = !s.shortcuts;
                        cx.notify();
                    })
                }
            })
            // Music, folders and zips dropped anywhere on the window are imported.
            .on_drop(|paths: &gpui::ExternalPaths, _, cx| {
                crate::imports::import_paths(cx, paths.paths().to_vec());
                state::navigate(cx, state::Route::Import { tab: Some(state::ImportTab::Queue), report: None });
            })
            .on_mouse_down(MouseButton::Navigate(gpui::NavigationDirection::Back), {
                let a = a.clone();
                move |_, _, cx| a.update(cx, |s, cx| s.go_back(cx))
            })
            .on_mouse_down(MouseButton::Navigate(gpui::NavigationDirection::Forward), {
                let a = a.clone();
                move |_, _, cx| a.update(cx, |s, cx| s.go_forward(cx))
            })
            .when(np, |d| d.child(main_area::now_playing_backdrop(cx)))
            // The side and player bars re-render only when their own state changes (not on every
            // scroll frame). The top bar is not cached: gpui doesn't carry a reused view's window-control areas (the title-bar drag
            // region and the caption buttons) into the next frame, so a cached top bar loses them.
            .child(div().w_full().h(px(t.topbar_h)).flex_none().child(self.topbar.clone()))
            // The shell's focus lives below the top bar: a focusable element under the cursor marks
            // the press as handled (to take focus), and gpui then won't let Windows drag the window
            // or press the caption buttons. Actions still bubble up to the root from here.
            .child(
                div()
                    .track_focus(&self.focus)
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_1()
                            .min_h_0()
                            .child(
                                AnyView::from(self.sidebar.clone())
                                    .cached(StyleRefinement::default().w(px(sidebar_w)).h_full().flex_none()),
                            )
                            .child(self.main.clone())
                            .child(
                                AnyView::from(self.right.clone()).cached(StyleRefinement::default().w(px(right_w)).h_full().flex_none()),
                            ),
                    )
                    .child(
                        AnyView::from(self.playerbar.clone()).cached(StyleRefinement::default().w_full().h(px(t.playerbar_h)).flex_none()),
                    ),
            );

        let root = root
            .when_some(self.get_info.clone(), |d, gi| d.child(scrim(gi, |_, cx| state::open_get_info(cx, vec![]))))
            .when_some(self.duplicates.clone(), |d, p| d.child(scrim(p, |_, cx| crate::views::import::duplicates::open(cx, None))))
            .when_some(art_view, |d, av| d.child(art_viewer::render(av, window, cx)))
            .when_some(self.palette.clone(), |d, p| {
                d.child(gpui::deferred(div().absolute().top_0().left_0().size_full().child(p)).with_priority(6))
            })
            .when(shortcuts_open, |d| d.child(shortcuts::render(cx)))
            .when_some(self.onboarding.clone(), |d, o| {
                d.child(gpui::deferred(div().absolute().top_0().left_0().size_full().child(o)).with_priority(7))
            });
        let prompt = self.render_prompt(window, cx);
        let confirm = render_confirm(cx);
        root.when_some(confirm, |d, c| {
            d.child(scrim(c, |_, cx| {
                app_state(cx).update(cx, |s, cx| {
                    s.confirm = None;
                    cx.notify();
                })
            }))
        })
        .when_some(prompt, |d, p| {
            d.child(scrim(p, |_, cx| {
                app_state(cx).update(cx, |s, cx| {
                    s.prompt = None;
                    cx.notify();
                })
            }))
        })
        .child(render_toasts(toasts, &t))
        .when_some(menu, |d, m| d.child(ui::menu::render_menu(&m, window, cx)))
    }
}

fn render_toasts(toasts: Vec<state::Toast>, t: &crate::theme::Theme) -> impl IntoElement {
    gpui::deferred(div().absolute().left_0().right_0().bottom(px(76. + 18.)).flex().flex_col_reverse().items_center().gap(px(8.)).children(
        toasts.into_iter().map(|toast| {
            let id = toast.id;
            div()
                .id(("toast", id as usize))
                .occlude()
                .flex()
                .items_center()
                .gap(px(12.))
                .pl(px(16.))
                .pr(px(12.))
                .py(px(10.))
                .rounded(px(t.r_sm))
                .bg(t.elev)
                .text_size(px(14.))
                .text_color(t.fg)
                .shadow(vec![gpui::BoxShadow {
                    color: t.shadow_pop.3,
                    offset: gpui::point(px(0.), px(8.)),
                    blur_radius: px(24.),
                    spread_radius: px(0.),
                }])
                .when(toast.kind == ToastKind::Error, |d| d.border_l(px(3.)).border_color(t.danger))
                .child(toast.text.clone())
                .when_some(toast.action.clone(), |d, (label, f)| {
                    d.child(
                        div()
                            .id(("toast-action", id as usize))
                            .px(px(10.))
                            .h(px(28.))
                            .flex()
                            .items_center()
                            .rounded(px(t.r_sm))
                            .text_color(t.accent)
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_size(px(12.5))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.surface_2))
                            .child(label.to_uppercase())
                            .on_click(move |_, w, cx| {
                                f(w, cx);
                                app_state(cx).update(cx, |s, cx| s.dismiss_toast(id, cx));
                            }),
                    )
                })
        }),
    ))
    .with_priority(20)
}

/// Renders an icon inside a `pb-art`-like hover layer (used by the player bar and mini player).
pub fn hover_layer(icon: Icon, t: &crate::theme::Theme, group: &'static str) -> impl IntoElement {
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(2.))
        .bg(gpui::hsla(0., 0., 0., 0.55))
        .opacity(0.)
        .group_hover(group, |s| s.opacity(1.))
        .child(ic(icon, 22., gpui::white()))
        .text_color(t.fg)
}

/// `--scroll`: scrolls the main view (debug screenshots).
pub fn debug_scroll(window: &mut Window, cx: &mut App, y: f32) {
    if let Some(root) = window.root::<gpui_component::Root>().flatten() {
        let _ = root;
    }
    crate::shell::main_area::debug_scroll_to(y, cx);
    window.refresh();
}
