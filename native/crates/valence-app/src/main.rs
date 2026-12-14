//! Valence: the native (GPUI) desktop app. See `native/README.md`.
//!
//! Debug flags (for checking the UI without a person at the screen):
//! - `--route <view>` opens a route (`songs`, `albums`, `nowplaying`, `settings`, …) or a route as
//!   JSON (`{"view":"album","id":3}`);
//! - `--size <w>x<h>` sets the window size;
//! - `--screenshot <file.png>` captures the window once it has settled (1.2 s, or
//!   `--screenshot-delay <ms>`), then quits;
//! - `--play` starts playing the first album (so the player UI has something to show), and
//!   `--play-album <id>` a given one;
//! - `--drawer info|queue|lyrics` opens the right panel;
//! - `--scroll <px>` scrolls the main view before the screenshot;
//! - `--mini` also opens the mini player;
//! - `--get-info <id,id…>` opens Get Info for those tracks, and `--get-info-tab <tab>` picks its tab
//!   (`details`, `sorting`, `lyrics`, `file`, `musicbrainz`; `musicbrainz` also runs the lookup).

// Release builds are GUI apps on Windows (no console window); debug builds keep the console for logs.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

/// The app version: the packager's (nightlies) or the crate's.
pub const VERSION: &str = match option_env!("VALENCE_BUILD_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};

mod assets;
mod backend;
mod format;
mod imports;
mod migrate;
mod mini;
mod platform;
mod shell;
mod sources;
mod state;
mod theme;
mod tray;
mod ui;
mod updater;
mod views;

use std::{path::PathBuf, time::Duration};

use gpui::{App, AppContext, Application, Bounds, TitlebarOptions, WindowBackgroundAppearance, WindowBounds, WindowOptions, px, size};
use valence_core::model::TrackQuery;

use crate::state::{Panel, Route, app_state};

#[derive(Default, Clone)]
pub struct Args {
    pub route: Option<Route>,
    pub size: Option<(f32, f32)>,
    pub screenshot: Option<PathBuf>,
    pub screenshot_delay_ms: Option<u64>,
    pub play: bool,
    pub play_album: Option<i64>,
    pub drawer: Option<Panel>,
    pub scroll: Option<f32>,
    pub mini: bool,
    pub bench: bool,
    pub get_info: Option<Vec<i64>>,
    pub get_info_tab: Option<String>,
}

fn parse_route(s: &str) -> Option<Route> {
    if s.starts_with('{') {
        return serde_json::from_str(s).ok();
    }
    serde_json::from_str(&format!("{{\"view\":\"{s}\"}}")).ok()
}

fn parse_args() -> Args {
    let mut a = Args::default();
    let mut it = std::env::args().skip(1);
    while let Some(x) = it.next() {
        match x.as_str() {
            "--route" => a.route = it.next().and_then(|s| parse_route(&s)),
            "--size" => {
                a.size = it.next().and_then(|s| {
                    let (w, h) = s.split_once('x')?;
                    Some((w.parse().ok()?, h.parse().ok()?))
                })
            }
            "--screenshot" => a.screenshot = it.next().map(PathBuf::from),
            "--screenshot-delay" => a.screenshot_delay_ms = it.next().and_then(|s| s.parse().ok()),
            "--play" => a.play = true,
            "--play-album" => {
                a.play = true;
                a.play_album = it.next().and_then(|s| s.parse().ok());
            }
            "--drawer" => {
                a.drawer = it.next().and_then(|s| match s.as_str() {
                    "info" => Some(Panel::Info),
                    "queue" => Some(Panel::Queue),
                    "lyrics" => Some(Panel::Lyrics),
                    _ => None,
                })
            }
            "--scroll" => a.scroll = it.next().and_then(|s| s.parse().ok()),
            "--mini" => a.mini = true,
            "--bench-scroll" => a.bench = true,
            "--get-info" => a.get_info = it.next().map(|s| s.split(',').filter_map(|id| id.trim().parse().ok()).collect()),
            "--get-info-tab" => a.get_info_tab = it.next(),
            _ => {}
        }
    }
    a
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,gpui=warn,naga=warn,blade=warn,symphonia=error,symphonia_bundle_mp3=error".into()),
        )
        .init();
    let args = parse_args();
    // One Valence at a time: a second launch asks the first to show itself and exits.
    let Some(instance) = platform::single_instance() else {
        tracing::info!("Valence is already running");
        return;
    };

    Application::new().with_assets(assets::Assets).run(move |cx: &mut App| {
        gpui_component::init(cx);
        assets::load_fonts(cx);
        let backend = match backend::Backend::open() {
            Ok(b) => b,
            Err(e) => {
                platform::fatal_error(&format!("Valence couldn't open your music library.\n\n{e:#}"));
                cx.quit();
                return;
            }
        };
        if backend.fake {
            tracing::warn!("running on generated data (no real library)");
        }
        let mut inputs = theme::ThemeInputs::new();
        inputs.settings = backend.lib.settings_all();
        inputs.system_dark = matches!(cx.window_appearance(), gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark);
        inputs.user = backend.lib.themes();
        theme::init(cx, inputs);
        ui::text_input::sync_component_theme(cx);
        state::init(cx, backend);
        shell::bind_keys(cx);
        views::track_table::bind_keys(cx);

        // Before the window: a restored Settings → About page reads the updater as it's built.
        updater::init(cx);
        let main = open_main_window(cx, &args);
        tray::init(cx);
        platform::watch_instance(instance, cx);
        if let Some(r) = args.route.clone() {
            app_state(cx).update(cx, |s, cx| {
                s.onboarding = false;
                s.go(r, true, cx)
            });
        }
        if let Some(d) = args.drawer {
            app_state(cx).update(cx, |s, cx| s.set_drawer(Some(d), cx));
        }
        if args.play {
            state::play_query(cx, TrackQuery { album_id: Some(args.play_album.unwrap_or(1)), ..Default::default() }, None, None, false);
            if std::env::var("VALENCE_FAKE").is_ok() || state::backend(cx).fake {
                let p = state::backend(cx).player.clone();
                cx.background_spawn(async move {
                    std::thread::sleep(Duration::from_millis(400));
                    p.command(backend::PlayerCommand::Seek(9_000));
                })
                .detach();
            }
        }
        if args.mini {
            mini::open(cx);
        }
        if let Some(ids) = args.get_info.clone() {
            if let Some(tab) = args.get_info_tab.clone() {
                let _ = views::get_info::DEBUG_START_TAB.set(tab);
            }
            state::open_get_info(cx, ids);
        }
        if let (true, Some(win)) = (args.bench, main) {
            cx.spawn(async move |cx| {
                cx.background_executor().timer(Duration::from_millis(1500)).await;
                let _ = win.update(cx, |_, window, cx| bench_frame(window, cx, Vec::new()));
            })
            .detach();
        }
        if let (Some(path), Some(win)) = (args.screenshot.clone(), main) {
            let scroll = args.scroll;
            let delay = args.screenshot_delay_ms.unwrap_or(1200);
            cx.spawn(async move |cx| {
                cx.background_executor().timer(Duration::from_millis(delay)).await;
                if let Some(y) = scroll {
                    let _ = win.update(cx, |_, window, cx| {
                        shell::debug_scroll(window, cx, y);
                    });
                    cx.background_executor().timer(Duration::from_millis(500)).await;
                }
                let hwnd = win.update(cx, |_, window, _| platform::hwnd_raw(window)).ok().flatten();
                match hwnd.map(|h| platform::capture(h, &path)) {
                    Some(Ok(())) => tracing::info!("screenshot saved to {}", path.display()),
                    Some(Err(e)) => tracing::error!("screenshot failed: {e:#}"),
                    None => tracing::error!("screenshot failed: no window handle"),
                }
                if let Some(m) = cx.update(|cx| mini::window(cx)).ok().flatten() {
                    let mp = path.with_file_name(format!(
                        "{}-mini.png",
                        path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()
                    ));
                    if let Some(h) = m.update(cx, |_, window, _| platform::hwnd_raw(window)).ok().flatten() {
                        let _ = platform::capture(h, &mp);
                    }
                }
                let _ = cx.update(|cx| cx.quit());
            })
            .detach();
        }
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() && !tray::keeps_running(cx) {
                cx.quit();
            }
        })
        .detach();
        cx.activate(true);
    });
}

/// `--bench-scroll`: scrolls the main view 60 px per frame for 600 frames, then logs frame times.
fn bench_frame(window: &mut gpui::Window, cx: &mut App, mut times: Vec<std::time::Instant>) {
    times.push(std::time::Instant::now());
    if times.len() >= 600 {
        let gaps: Vec<f64> = times.windows(2).map(|w| (w[1] - w[0]).as_secs_f64() * 1000.).collect();
        let avg = gaps.iter().sum::<f64>() / gaps.len() as f64;
        let mut sorted = gaps.clone();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let p99 = sorted[(sorted.len() as f64 * 0.99) as usize];
        let max = sorted.last().copied().unwrap_or(0.);
        let slow = gaps.iter().filter(|g| **g > 20.).count();
        tracing::info!(
            "bench-scroll: {} frames, avg {avg:.2} ms ({:.0} fps), p99 {p99:.2} ms, max {max:.2} ms, {slow} frames over 20 ms",
            gaps.len(),
            1000. / avg
        );
        std::process::exit(0);
    }
    shell::main_area::debug_scroll_by(60.);
    shell::main_area::debug_notify(cx);
    window.on_next_frame(move |window, cx| bench_frame(window, cx, times));
}

pub fn open_main_window(cx: &mut App, args: &Args) -> Option<gpui::WindowHandle<gpui_component::Root>> {
    let (w, h) = args.size.unwrap_or((1280., 820.));
    let bounds = Bounds::centered(None, size(px(w), px(h)), cx);
    let mica = std::env::var("VALENCE_MICA").is_ok_and(|v| v == "1") && std::env::var("VALENCE_NO_MICA").is_err();
    let handle = cx
        .open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions { title: Some("Valence".into()), appears_transparent: true, traffic_light_position: None }),
                window_background: if mica { WindowBackgroundAppearance::Transparent } else { WindowBackgroundAppearance::Opaque },
                window_min_size: Some(size(px(720.), px(480.))),
                app_id: Some("Valence".into()),
                ..Default::default()
            },
            |window, cx| {
                let dark = theme::theme(cx).dark;
                if mica {
                    platform::apply_mica(window, dark);
                } else {
                    platform::set_dark_frame(window, dark);
                }
                window.set_window_title("Valence");
                // OS media controls attach to the main window (once per run).
                static STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
                if !STARTED.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    let b = state::backend(cx);
                    let all = b.lib.settings_all();
                    b.player.start_integrations(platform::hwnd_raw(window), &|k| all.get(k).cloned());
                }
                let shell = cx.new(|cx| shell::Shell::new(window, cx));
                cx.new(|cx| gpui_component::Root::new(shell, window, cx))
            },
        )
        .ok()?;
    tray::set_main(handle.into(), cx);
    Some(handle)
}
