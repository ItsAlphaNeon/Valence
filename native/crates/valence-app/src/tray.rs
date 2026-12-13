//! System tray (port of `src/main/integrations/tray.ts`): now-playing tooltip, Play/Pause, Next,
//! Previous, Show Valence, Mini Player, Quit. Clicking the icon shows the window. With
//! Settings → Appearance → "Close to tray" (`ui.closeToTray`), closing the main window hides it
//! and the music keeps going; Ctrl+Alt+M toggles the mini player from anywhere.

use std::time::Duration;

use futures::StreamExt;
use gpui::{AnyWindowHandle, App, Global};
use tray_icon::{
    Icon, TrayIcon, TrayIconBuilder, TrayIconEvent,
    menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem},
};

use crate::{
    backend::PlayerCommand,
    state::{app_state, cmd, playback},
};

struct TrayState {
    tray: Option<TrayIcon>,
    main: Option<AnyWindowHandle>,
    last_key: String,
    hotkey: Option<global_hotkey::GlobalHotKeyManager>,
}
impl Global for TrayState {}

pub fn set_main(w: AnyWindowHandle, cx: &mut App) {
    if !cx.has_global::<TrayState>() {
        cx.set_global(TrayState { tray: None, main: None, last_key: String::new(), hotkey: None });
    }
    cx.global_mut::<TrayState>().main = Some(w);
}

pub fn main_window(cx: &App) -> Option<AnyWindowHandle> {
    cx.try_global::<TrayState>().and_then(|t| t.main)
}

/// Close-to-tray keeps the app alive with no visible window.
pub fn keeps_running(cx: &App) -> bool {
    app_state(cx).read(cx).setting_bool("ui.closeToTray", false)
}

pub fn show_main(cx: &mut App) {
    match main_window(cx) {
        Some(w) => {
            let _ = w.update(cx, |_, window, _| {
                crate::platform::show_window(window);
                window.activate_window();
            });
        }
        None => {
            let h = crate::open_main_window(cx, &crate::Args::default());
            if let Some(h) = h {
                set_main(h.into(), cx);
            }
        }
    }
}

fn load_icon() -> Option<Icon> {
    let bytes = crate::assets::bytes("tray.png")?;
    let img = image::load_from_memory(&bytes).ok()?.into_rgba8();
    let (w, h) = img.dimensions();
    Icon::from_rgba(img.into_raw(), w, h).ok()
}

fn label(cx: &App) -> String {
    match &playback(cx).read(cx).state.current {
        Some(c) => {
            let t = format!("{} — {}", c.title, c.artist);
            if t.chars().count() > 120 { format!("{}…", t.chars().take(119).collect::<String>()) } else { t }
        }
        None => "Valence".into(),
    }
}

fn build_menu(cx: &App) -> Menu {
    let pb = playback(cx).read(cx);
    let has = pb.state.current.is_some();
    let menu = Menu::new();
    if has {
        let _ = menu.append(&MenuItem::with_id("np", label(cx), false, None));
        let _ = menu.append(&PredefinedMenuItem::separator());
    }
    let _ = menu.append(&MenuItem::with_id("toggle", if pb.state.playing { "Pause" } else { "Play" }, has, None));
    let _ = menu.append(&MenuItem::with_id("next", "Next", has, None));
    let _ = menu.append(&MenuItem::with_id("prev", "Previous", has, None));
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&MenuItem::with_id("show", "Show Valence", true, None));
    let _ = menu.append(&CheckMenuItem::with_id("mini", "Mini Player", true, crate::mini::is_open(cx), None));
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&MenuItem::with_id("quit", "Quit Valence", true, None));
    menu
}

/// Rebuilds the menu and tooltip when what they show changes.
pub fn refresh(cx: &mut App) {
    if !cx.has_global::<TrayState>() {
        return;
    }
    let pb = playback(cx).read(cx);
    let key = format!("{:?}|{}|{}", pb.state.current.as_ref().map(|c| c.id.clone()), pb.state.playing, crate::mini::is_open(cx));
    let tip = label(cx);
    let menu = build_menu(cx);
    let st = cx.global_mut::<TrayState>();
    if st.last_key == key {
        return;
    }
    st.last_key = key;
    if let Some(t) = &st.tray {
        let _ = t.set_tooltip(Some(tip));
        t.set_menu(Some(Box::new(menu)));
    }
}

fn forward<T: Send + 'static>(rx: &'static crossbeam_channel::Receiver<T>) -> futures::channel::mpsc::UnboundedReceiver<T> {
    let (tx, out) = futures::channel::mpsc::unbounded();
    std::thread::spawn(move || {
        while let Ok(v) = rx.recv() {
            if tx.unbounded_send(v).is_err() {
                break;
            }
        }
    });
    out
}

pub fn init(cx: &mut App) {
    if !cx.has_global::<TrayState>() {
        cx.set_global(TrayState { tray: None, main: None, last_key: String::new(), hotkey: None });
    }
    let tray = load_icon().and_then(|icon| {
        TrayIconBuilder::new()
            .with_icon(icon)
            .with_tooltip("Valence")
            .with_menu(Box::new(build_menu(cx)))
            .with_menu_on_left_click(false)
            .build()
            .map_err(|e| tracing::warn!("tray icon: {e}"))
            .ok()
    });
    cx.global_mut::<TrayState>().tray = tray;

    // Ctrl+Alt+M toggles the mini player from anywhere.
    use global_hotkey::{
        GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
        hotkey::{Code, HotKey, Modifiers},
    };
    let hk = HotKey::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::KeyM);
    match GlobalHotKeyManager::new() {
        Ok(m) => {
            if let Err(e) = m.register(hk) {
                tracing::warn!("Ctrl+Alt+M: {e}");
            }
            cx.global_mut::<TrayState>().hotkey = Some(m);
        }
        Err(e) => tracing::warn!("global hotkeys: {e}"),
    }

    let mut menu_rx = forward(MenuEvent::receiver());
    cx.spawn(async move |cx| {
        while let Some(ev) = menu_rx.next().await {
            let id = ev.id().0.clone();
            let _ = cx.update(|cx| match id.as_str() {
                "toggle" => cmd(cx, PlayerCommand::Toggle),
                "next" => cmd(cx, PlayerCommand::Next),
                "prev" => cmd(cx, PlayerCommand::Prev),
                "show" => show_main(cx),
                "mini" => crate::mini::toggle(cx),
                "quit" => cx.quit(),
                _ => {}
            });
        }
    })
    .detach();
    let mut tray_rx = forward(TrayIconEvent::receiver());
    cx.spawn(async move |cx| {
        while let Some(ev) = tray_rx.next().await {
            if let TrayIconEvent::Click { button: tray_icon::MouseButton::Left, button_state: tray_icon::MouseButtonState::Up, .. } = ev {
                let _ = cx.update(show_main);
            }
        }
    })
    .detach();
    let hk_id = hk.id();
    let mut hk_rx = forward(GlobalHotKeyEvent::receiver());
    cx.spawn(async move |cx| {
        while let Some(ev) = hk_rx.next().await {
            if ev.id == hk_id && ev.state == HotKeyState::Pressed {
                let _ = cx.update(crate::mini::toggle);
            }
        }
    })
    .detach();
    // Keep the menu in step with playback (state arrives several times a second; refresh dedupes).
    let pb = playback(cx);
    cx.observe(&pb, |_, cx| refresh(cx)).detach();
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            if cx.update(refresh).is_err() {
                break;
            }
        }
    })
    .detach();
}
