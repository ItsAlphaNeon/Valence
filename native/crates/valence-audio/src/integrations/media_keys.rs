//! Global media keys (port of `src/main/integrations/media-keys.ts`). Normally the OS media
//! controls ([`MediaSession`](super::MediaSession)) deliver the keys. This optional fallback grabs
//! them system-wide for setups where that doesn't reach Valence; it is off by default
//! (`playback.globalMediaKeys`) because a global grab takes the keys away from other apps.

use crate::player::Player;

/// Settings key that turns the grab on.
pub const KEY: &str = "playback.globalMediaKeys";

/// A running global grab; releases the keys when dropped.
pub struct GlobalMediaKeys {
    #[cfg(windows)]
    _grab: win::Grab,
}

impl GlobalMediaKeys {
    /// Grabs play/pause, next, previous and stop. Err when the platform can't (other platforms
    /// rely on MPRIS / Now Playing) or another app holds the keys.
    pub fn start(player: &Player) -> Result<GlobalMediaKeys, String> {
        #[cfg(windows)]
        {
            Ok(GlobalMediaKeys { _grab: win::Grab::start(player.downgrade())? })
        }
        #[cfg(not(windows))]
        {
            let _ = player;
            Err("global media keys are only grabbed on Windows".into())
        }
    }
}

#[cfg(windows)]
mod win {
    use std::thread::JoinHandle;
    use std::time::Duration;

    use crossbeam_channel::bounded;
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey, VK_MEDIA_NEXT_TRACK, VK_MEDIA_PLAY_PAUSE, VK_MEDIA_PREV_TRACK, VK_MEDIA_STOP,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetMessageW, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, WM_HOTKEY, WM_QUIT, WM_USER,
    };

    use crate::player::{PlayerCommand, WeakPlayer};

    type Binding = (i32, u16, fn() -> PlayerCommand);

    /// (hotkey id, virtual key, command) — the TS bindings.
    const BINDINGS: [Binding; 4] = [
        (1, VK_MEDIA_PLAY_PAUSE, || PlayerCommand::Toggle),
        (2, VK_MEDIA_NEXT_TRACK, || PlayerCommand::Next),
        (3, VK_MEDIA_PREV_TRACK, || PlayerCommand::Prev),
        (4, VK_MEDIA_STOP, || PlayerCommand::Pause),
    ];

    pub struct Grab {
        thread_id: u32,
        thread: Option<JoinHandle<()>>,
    }

    impl Grab {
        pub fn start(player: WeakPlayer) -> Result<Grab, String> {
            let (ready_tx, ready_rx) = bounded::<Result<u32, String>>(1);
            let thread = std::thread::Builder::new()
                .name("valence-media-keys".into())
                .spawn(move || {
                    // SAFETY: plain Win32 calls on this thread's own message queue; `msg` is a
                    // valid out-parameter and the hotkeys are registered to no window (the
                    // thread), so WM_HOTKEY arrives in this loop.
                    unsafe {
                        let mut msg: MSG = std::mem::zeroed();
                        // make sure the thread has a queue before anyone posts WM_QUIT to it
                        PeekMessageW(&mut msg, std::ptr::null_mut(), WM_USER, WM_USER, PM_NOREMOVE);
                        let mut any = false;
                        for (id, vk, _) in BINDINGS {
                            // a key another app already grabbed is skipped, like the TS
                            any |= RegisterHotKey(std::ptr::null_mut(), id, MOD_NOREPEAT, vk as u32) != 0;
                        }
                        if !any {
                            let _ = ready_tx.send(Err("media keys are taken by another app".into()));
                            return;
                        }
                        let _ = ready_tx.send(Ok(GetCurrentThreadId()));
                        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                            if msg.message != WM_HOTKEY {
                                continue;
                            }
                            if let Some((_, _, cmd)) = BINDINGS.iter().find(|b| b.0 as usize == msg.wParam) {
                                player.command(cmd());
                            }
                        }
                        for (id, _, _) in BINDINGS {
                            UnregisterHotKey(std::ptr::null_mut(), id);
                        }
                    }
                })
                .map_err(|e| e.to_string())?;
            match ready_rx.recv_timeout(Duration::from_secs(5)) {
                Ok(Ok(thread_id)) => Ok(Grab { thread_id, thread: Some(thread) }),
                Ok(Err(e)) => {
                    let _ = thread.join();
                    Err(e)
                }
                Err(_) => Err("media keys did not start".into()),
            }
        }
    }

    impl Drop for Grab {
        fn drop(&mut self) {
            // SAFETY: posting WM_QUIT to a thread id we own ends its GetMessage loop.
            unsafe {
                PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0);
            }
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }
}
