//! Command palette (Ctrl+K; port of `shell/CommandPalette.tsx`): jump anywhere, run player
//! actions, and search the library from the keyboard. Arrow keys move, Enter runs.

use std::{rc::Rc, time::Duration};

use gpui::{
    AnyElement, App, AppContext, Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement, KeyBinding, MouseButton,
    ParentElement, Render, ScrollHandle, SharedString, StatefulInteractiveElement, Styled, Subscription, Task, Window, actions, div,
    prelude::FluentBuilder, px,
};
use gpui_component::input::{InputEvent, InputState};
use valence_core::model::LibraryCollection;

use crate::ui::truncated;
use crate::{
    backend::{LikeTarget, PlayerCommand, SearchResult, SleepTimer},
    format,
    state::{self, Panel, Route, album_route, app_state, cmd, playback},
    theme::theme,
    ui::{Artwork, Icon, ic, text_input},
};

actions!(palette, [PaletteUp, PaletteDown, PaletteRun]);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("up", PaletteUp, Some("Palette")),
        KeyBinding::new("down", PaletteDown, Some("Palette")),
        KeyBinding::new("enter", PaletteRun, Some("Palette")),
        KeyBinding::new("up", PaletteUp, Some("Palette > Input")),
        KeyBinding::new("down", PaletteDown, Some("Palette > Input")),
    ]);
}

#[derive(Clone)]
struct Cmd {
    group: &'static str,
    label: String,
    sub: Option<String>,
    icon: Option<Icon>,
    art: Option<(Option<String>, bool)>,
    hint: Option<&'static str>,
    keywords: &'static str,
    run: Rc<dyn Fn(&mut App)>,
}

fn c(
    group: &'static str,
    label: impl Into<String>,
    icon: Icon,
    hint: Option<&'static str>,
    keywords: &'static str,
    run: impl Fn(&mut App) + 'static,
) -> Cmd {
    Cmd { group, label: label.into(), sub: None, icon: Some(icon), art: None, hint, keywords, run: Rc::new(run) }
}

fn base(cx: &App) -> Vec<Cmd> {
    let pb = playback(cx).read(cx);
    let playing = pb.state.playing;
    let shuffle = pb.state.shuffle;
    let stop_after = pb.state.stop_after_current;
    let app = app_state(cx).read(cx);
    let collapsed = app.sidebar_collapsed;
    let go = |r: Route| move |cx: &mut App| state::navigate(cx, r.clone());
    let mut v = vec![
        c("Go to", "Favorites", Icon::Heart, None, "liked songs favourites", go(Route::Liked { tab: None })),
        c("Go to", "Queue", Icon::Queue, None, "up next", go(Route::Queue)),
        c("Go to", "Playlists", Icon::Library, None, "recently played most played not played history", go(Route::Playlists)),
        c("Go to", "Albums", Icon::Albums, None, "", go(Route::Albums)),
        c("Go to", "Songs", Icon::Songs, None, "tracks", go(Route::Songs)),
        c("Go to", "Artists", Icon::Artists, None, "", go(Route::Artists)),
        c("Go to", "Genres", Icon::Genres, None, "", go(Route::Genres)),
        c("Go to", "Recently added", Icon::MoreTime, None, "new", go(Route::Recent)),
        c("Go to", "Listening stats", Icon::Chart, None, "wrapped history top", go(Route::Stats { range: None })),
        c("Go to", "Now playing", Icon::PlayCircle, None, "fullscreen lyrics", go(Route::Nowplaying)),
        c("Go to", "Import", Icon::Inbox, None, "", go(Route::import())),
        c("Go to", "TIDAL", Icon::Wave, None, "", go(Route::tidal())),
        c("Go to", "Bandcamp", Icon::Disc, None, "", go(Route::bandcamp())),
        c("Go to", "SiIvaGunner Seasons", Icon::Star, None, "rips", go(Route::Rips { tab: Some(state::RipTab::Seasons) })),
        c("Go to", "Get Rips", Icon::Download, None, "rips youtube", go(Route::Hqrip { tab: None })),
        c("Go to", "Settings", Icon::Settings, Some("Ctrl+,"), "preferences options", go(Route::Settings { section: None })),
        c(
            "Go to",
            "Appearance settings",
            Icon::Image,
            None,
            "theme colors dark light accent",
            go(Route::Settings { section: Some("appearance".into()) }),
        ),
        c(
            "Go to",
            "Playback settings",
            Icon::Eq,
            None,
            "crossfade gapless eq equalizer replaygain",
            go(Route::Settings { section: Some("playback".into()) }),
        ),
        c("Playback", if playing { "Pause" } else { "Play" }, if playing { Icon::Pause } else { Icon::Play }, Some("Space"), "", |cx| {
            cmd(cx, PlayerCommand::Toggle)
        }),
        c("Playback", "Next song", Icon::Next, Some("Ctrl+→"), "", |cx| cmd(cx, PlayerCommand::Next)),
        c("Playback", "Previous song", Icon::Prev, Some("Ctrl+←"), "", |cx| cmd(cx, PlayerCommand::Prev)),
        c("Playback", if shuffle { "Turn shuffle off" } else { "Turn shuffle on" }, Icon::Shuffle, Some("Ctrl+S"), "", move |cx| {
            cmd(cx, PlayerCommand::SetShuffle(!shuffle))
        }),
        c("Playback", "Change repeat mode", Icon::Repeat, Some("Ctrl+R"), "", |cx| cmd(cx, PlayerCommand::CycleRepeat)),
        c("Playback", "Like / unlike the current song", Icon::Heart, Some("Alt+Shift+B"), "favorite save heart", |cx| {
            if let Some(t) = app_state(cx).read(cx).current.clone() {
                state::set_liked(cx, LikeTarget::Tracks(vec![t.id]), !t.liked)
            }
        }),
        c("Playback", "Sleep timer: 30 minutes", Icon::Moon, None, "sleep timer stop", |cx| {
            cmd(cx, PlayerCommand::SetSleepTimer(SleepTimer::Time { ends_at: format::now_ms() + 30 * 60_000, minutes: 30 }))
        }),
        c("Playback", "Sleep timer: 1 hour", Icon::Moon, None, "sleep timer stop", |cx| {
            cmd(cx, PlayerCommand::SetSleepTimer(SleepTimer::Time { ends_at: format::now_ms() + 60 * 60_000, minutes: 60 }))
        }),
        c("Playback", "Sleep timer: end of song", Icon::Moon, None, "sleep timer stop", |cx| {
            cmd(cx, PlayerCommand::SetSleepTimer(SleepTimer::Track))
        }),
        c("Playback", "Turn off sleep timer", Icon::Moon, None, "sleep timer cancel", |cx| {
            cmd(cx, PlayerCommand::SetSleepTimer(SleepTimer::Off))
        }),
        c("Playback", "Stop after current song", Icon::Stop, None, "", move |cx| cmd(cx, PlayerCommand::SetStopAfterCurrent(!stop_after))),
        c("View", "Show queue", Icon::Queue, Some("Ctrl+U"), "", |cx| {
            app_state(cx).update(cx, |s, cx| s.set_drawer(Some(Panel::Queue), cx))
        }),
        c("View", "Show lyrics", Icon::Lyrics, Some("Ctrl+L"), "", |cx| {
            app_state(cx).update(cx, |s, cx| s.set_drawer(Some(Panel::Lyrics), cx))
        }),
        c("View", "Show now playing info", Icon::Panel, Some("Ctrl+I"), "", |cx| {
            app_state(cx).update(cx, |s, cx| s.set_drawer(Some(Panel::Info), cx))
        }),
        c(
            "View",
            if collapsed { "Expand the sidebar" } else { "Collapse the sidebar" },
            Icon::Collapse,
            Some("Alt+Shift+L"),
            "",
            move |cx| app_state(cx).update(cx, |s, cx| s.set_sidebar(Some(!collapsed), None, cx)),
        ),
        c("View", "Mini player", Icon::Mini, Some("Ctrl+Shift+M"), "", crate::mini::toggle),
        c("View", "View current album art", Icon::ZoomIn, None, "cover artwork zoom", |cx| {
            let pb = playback(cx).read(cx);
            if let Some(cur) = pb.state.current.clone() {
                let hash = pb.art_hash();
                state::open_art(
                    cx,
                    state::ArtView {
                        hash,
                        album_id: None,
                        title: if cur.album.is_empty() { cur.title } else { cur.album },
                        sub: cur.artist,
                    },
                )
            }
        }),
        c("Library", "New playlist…", Icon::Plus, Some("Ctrl+N"), "", |cx| state::new_playlist(cx, vec![])),
        c("Library", "New smart playlist", Icon::Smart, None, "", go(Route::Smart { id: None })),
        c("Library", "Rescan library", Icon::Refresh, None, "", |cx| state::lib_task(cx, |l| l.rescan(false), state::rescan_done)),
        c("Help", "Keyboard shortcuts", Icon::Keyboard, Some("?"), "", |cx| {
            app_state(cx).update(cx, |s, cx| {
                s.shortcuts = true;
                cx.notify();
            })
        }),
        c("Help", "Run setup again", Icon::Sparkle, None, "onboarding welcome tour", |cx| {
            app_state(cx).update(cx, |s, cx| {
                s.onboarding = true;
                cx.notify();
            })
        }),
    ];
    for p in &app.playlists {
        let id = p.id.clone();
        v.push(Cmd {
            group: "Playlists",
            label: p.name.clone(),
            sub: Some(if p.kind == crate::backend::PlaylistKind::Smart { "Smart playlist".into() } else { "Playlist".into() }),
            icon: Some(if p.kind == crate::backend::PlaylistKind::Smart { Icon::Smart } else { Icon::Playlist }),
            art: None,
            hint: None,
            keywords: "",
            run: Rc::new(move |cx| state::navigate(cx, Route::Playlist { id: id.clone() })),
        });
    }
    v
}

/// Every query word must start a word in the label/keywords (or appear inside, scored lower).
fn score(c: &Cmd, q: &str) -> u32 {
    let hay = format!("{} {} {}", c.label, c.sub.clone().unwrap_or_default(), c.keywords).to_lowercase();
    let mut total = 0;
    for w in q.to_lowercase().split_whitespace() {
        let Some(i) = hay.find(w) else { return 0 };
        total += if i == 0 {
            3
        } else if hay[..i].ends_with(' ') {
            2
        } else {
            1
        };
    }
    total
}

fn found_cmds(m: &SearchResult, r: &SearchResult) -> Vec<Cmd> {
    let mut v = vec![];
    for a in m.artists.iter().take(3) {
        let n = a.name.clone();
        v.push(Cmd {
            group: "Artists",
            label: a.name.clone(),
            sub: Some(format::plural(a.album_count as u64, "album")),
            icon: None,
            art: Some((a.art_hash.clone(), true)),
            hint: None,
            keywords: "",
            run: Rc::new(move |cx| state::navigate(cx, Route::Artist { artist: n.clone() })),
        });
    }
    for a in m.albums.iter().chain(r.albums.iter()).take(5) {
        let route = album_route(a.id, &a.hq_rip);
        v.push(Cmd {
            group: "Albums",
            label: a.title.clone(),
            sub: Some(a.album_artist.clone()),
            icon: None,
            art: Some((a.art_hash.clone(), false)),
            hint: None,
            keywords: "",
            run: Rc::new(move |cx| state::navigate(cx, route.clone())),
        });
    }
    for t in m.tracks.iter().take(6) {
        let id = t.id;
        v.push(Cmd {
            group: "Songs",
            label: t.title.clone(),
            sub: Some(format!("{} — {}", t.artist, t.album)),
            icon: None,
            art: Some((t.art_hash.clone(), false)),
            hint: None,
            keywords: "",
            run: Rc::new(move |cx| state::play_tracks(cx, vec![id], 0, None)),
        });
    }
    for g in r.games.iter().take(3) {
        let n = g.name.clone();
        v.push(Cmd {
            group: "Games",
            label: g.name.clone(),
            sub: Some(format::plural(g.track_count as u64, "rip")),
            icon: None,
            art: Some((g.art_hash.clone(), false)),
            hint: None,
            keywords: "",
            run: Rc::new(move |cx| state::navigate(cx, Route::Game { game: n.clone() })),
        });
    }
    for t in r.tracks.iter().take(4) {
        let id = t.id;
        v.push(Cmd {
            group: "Rips",
            label: t.title.clone(),
            sub: t.rip_game.clone().or(Some(t.album.clone())),
            icon: None,
            art: Some((t.art_hash.clone(), false)),
            hint: None,
            keywords: "",
            run: Rc::new(move |cx| state::play_tracks(cx, vec![id], 0, None)),
        });
    }
    v
}

pub struct CommandPalette {
    input: Entity<InputState>,
    focus: FocusHandle,
    base: Vec<Cmd>,
    found: Option<(SearchResult, SearchResult)>,
    sel: usize,
    scroll: ScrollHandle,
    search: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

impl CommandPalette {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        bind_keys(cx);
        let input = text_input::new_state(window, cx, "Type a command or search your library", "");
        input.update(cx, |i, cx| i.focus(window, cx));
        let subs = vec![cx.subscribe_in(&input, window, |this, input, ev: &InputEvent, _, cx| {
            if let InputEvent::Change = ev {
                this.sel = 0;
                let q = text_input::value(input, cx).trim().to_string();
                if q.chars().count() < 2 {
                    this.found = None;
                    this.search = None;
                } else {
                    let lib = state::backend(cx).lib.clone();
                    this.search = Some(cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(Duration::from_millis(120)).await;
                        let r = cx
                            .background_spawn(
                                async move { (lib.search(&q, LibraryCollection::Main), lib.search(&q, LibraryCollection::Rips)) },
                            )
                            .await;
                        let _ = this.update(cx, |p, cx| {
                            p.found = Some(r);
                            cx.notify();
                        });
                    }));
                }
            }
            if let InputEvent::PressEnter { .. } = ev {
                this.run_selected(cx);
            }
            cx.notify();
        })];
        CommandPalette {
            input,
            focus: cx.focus_handle(),
            base: base(cx),
            found: None,
            sel: 0,
            scroll: ScrollHandle::new(),
            search: None,
            _subs: subs,
        }
    }

    fn items(&self, cx: &App) -> Vec<Cmd> {
        let q = text_input::value(&self.input, cx).trim().to_string();
        if q.is_empty() {
            return self.base.iter().filter(|c| c.group != "Playlists").take(40).cloned().collect();
        }
        let mut scored: Vec<(u32, &Cmd)> = self.base.iter().map(|c| (score(c, &q), c)).filter(|(s, _)| *s > 0).collect();
        scored.sort_by_key(|a| std::cmp::Reverse(a.0));
        let mut v: Vec<Cmd> = scored.into_iter().take(12).map(|(_, c)| c.clone()).collect();
        if let Some((m, r)) = &self.found {
            v.extend(found_cmds(m, r));
        }
        v
    }

    fn close(cx: &mut App) {
        app_state(cx).update(cx, |s, cx| {
            s.palette = false;
            cx.notify();
        });
    }

    fn run_selected(&mut self, cx: &mut Context<Self>) {
        let items = self.items(cx);
        if let Some(c) = items.get(self.sel).cloned() {
            Self::close(cx);
            (c.run)(cx);
        }
    }
}

impl Focusable for CommandPalette {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for CommandPalette {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let items = self.items(cx);
        let n = items.len();
        self.sel = self.sel.min(n.saturating_sub(1));
        let vh = f32::from(window.viewport_size().height);
        let mut list =
            div().id("palette-list").flex().flex_col().p(px(6.)).max_h(px(vh * 0.64 - 100.)).overflow_y_scroll().track_scroll(&self.scroll);
        let mut last_group = "";
        for (i, c) in items.iter().enumerate() {
            if c.group != last_group {
                last_group = c.group;
                list = list.child(
                    div()
                        .pt(px(10.))
                        .px(px(10.))
                        .pb(px(4.))
                        .text_size(px(11.5))
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(t.fg_3)
                        .child(c.group.to_uppercase()),
                );
            }
            let on = i == self.sel;
            let run = c.run.clone();
            let lead: AnyElement = match &c.art {
                Some((hash, round)) => Artwork::new(hash.as_deref(), 96, c.label.clone())
                    .size(36.)
                    .radius(if *round { 18. } else { t.r_xs })
                    .into_any_element(),
                None => div()
                    .size(px(36.))
                    .flex_none()
                    .rounded(px(t.r_xs))
                    .bg(t.surface_2)
                    .flex()
                    .items_center()
                    .justify_center()
                    .children(c.icon.map(|i| ic(i, 18., t.fg_2)))
                    .into_any_element(),
            };
            list = list.child(
                div()
                    .id(("palette-item", i))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .min_h(px(44.))
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(t.r_sm))
                    .when(on, |d| d.bg(t.surface_hover))
                    .cursor_pointer()
                    .child(lead)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().overflow_hidden().whitespace_nowrap().child(truncated(c.label.clone())))
                            .when_some(c.sub.clone(), |d, s| {
                                d.child(
                                    div().overflow_hidden().whitespace_nowrap().text_size(px(12.5)).text_color(t.fg_2).child(truncated(s)),
                                )
                            }),
                    )
                    .when_some(c.hint, |d, h| d.child(div().ml_auto().text_size(px(12.)).text_color(t.fg_3).whitespace_nowrap().child(h)))
                    .on_hover(cx.listener(move |p, h: &bool, _, cx| {
                        if *h && p.sel != i {
                            p.sel = i;
                            cx.notify();
                        }
                    }))
                    .on_click(move |_, _, cx| {
                        Self::close(cx);
                        run(cx)
                    }),
            );
        }
        if n == 0 {
            list = list.child(div().py(px(24.)).text_center().text_color(t.fg_3).child("Nothing matches"));
        }
        div()
            .id("palette-scrim")
            .key_context("Palette")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .justify_center()
            .pt(px(vh * 0.12))
            .bg(gpui::hsla(0., 0., 0., 0.5))
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| Self::close(cx))
            .on_action(cx.listener(|p, _: &PaletteUp, _, cx| {
                p.sel = p.sel.saturating_sub(1);
                cx.notify();
            }))
            .on_action(cx.listener(move |p, _: &PaletteDown, _, cx| {
                p.sel = (p.sel + 1).min(n.saturating_sub(1));
                cx.notify();
            }))
            .on_action(cx.listener(|p, _: &PaletteRun, _, cx| p.run_selected(cx)))
            .on_action(|_: &gpui_component::input::Escape, _, cx| Self::close(cx))
            .child(
                div()
                    .id("palette")
                    .w(px(640.))
                    .max_h(px(vh * 0.64))
                    .flex()
                    .flex_col()
                    .rounded(px(t.r_lg))
                    .bg(t.elev)
                    .border_1()
                    .border_color(t.sep)
                    .shadow(vec![gpui::BoxShadow {
                        color: t.shadow_pop.3,
                        offset: gpui::point(px(0.), px(8.)),
                        blur_radius: px(24.),
                        spread_radius: px(0.),
                    }])
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .px(px(16.))
                            .h(px(56.))
                            .border_b_1()
                            .border_color(t.sep)
                            .child(ic(Icon::Search, 20., t.fg_2))
                            .child(div().flex_1().text_color(t.fg).child(text_input::bare(&self.input, 17.))),
                    )
                    .child(list)
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .gap(px(16.))
                            .px(px(16.))
                            .py(px(8.))
                            .border_t_1()
                            .border_color(t.sep)
                            .text_size(px(12.))
                            .text_color(t.fg_3)
                            .child("↑↓ to move")
                            .child("Enter to run")
                            .child("Esc to close"),
                    ),
            )
            .map(|d| {
                let _ = SharedString::default();
                d
            })
    }
}
