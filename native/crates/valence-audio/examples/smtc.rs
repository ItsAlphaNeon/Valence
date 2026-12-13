//! Manual check of the Windows media overlay (SMTC): creates a hidden window, starts the
//! media-session bridge and plays a file for a few seconds so `scripts/verify-smtc.ps1` can see
//! the session. Run with VALENCE_MUTE=1 to keep it silent:
//! `cargo run -p valence-audio --example smtc -- <file> [seconds]`

#[cfg(windows)]
fn main() {
    use std::time::{Duration, Instant};

    use valence_audio::integrations::{MediaSession, MediaSessionConfig};
    use valence_audio::{Player, PlayerConfig, QueueItem};
    use valence_core::model::TrackRow;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage, WS_OVERLAPPEDWINDOW,
    };

    let mut args = std::env::args().skip(1);
    let file = args.next().expect("usage: smtc <file> [seconds]");
    let secs: f64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(8.0);
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let (class, title) = (wide("STATIC"), wide("Valence SMTC check"));
    // SAFETY: plain Win32 window creation with a system class; the window is destroyed below.
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            200,
            100,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
        )
    };
    assert!(!hwnd.is_null(), "CreateWindowExW failed");

    let player = Player::new(PlayerConfig { restore: false, ..PlayerConfig::default() });
    let session = MediaSession::start(
        &player,
        MediaSessionConfig { hwnd: Some(hwnd), display_name: "Valence".into(), dbus_name: "valence".into(), art: None },
    );
    println!("media session: {:?}", session.as_ref().map(|_| "attached"));
    let track = TrackRow {
        id: 1,
        title: "Valence SMTC Check".into(),
        artist: "Valence Tests".into(),
        album: "Native Port".into(),
        duration_ms: 10_000,
        ..Default::default()
    };
    player.play_queue(vec![QueueItem::new(track, &file)], 0, None);

    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs_f64(secs) {
        // SAFETY: standard message pump for this thread's window.
        unsafe {
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let s = player.state();
    println!("playing {} at {} ms", s.playing, s.position_ms);
    drop(session);
    player.shutdown();
    // SAFETY: the window this thread created.
    unsafe {
        DestroyWindow(hwnd);
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("SMTC is Windows-only");
}
