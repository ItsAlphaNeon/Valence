//! Windows integration that GPUI 0.2 doesn't cover: Mica backdrop, caption-button colours,
//! always-on-top, taskbar progress, single instance, global hotkey, and a self-screenshot used by
//! `--screenshot` to verify the UI without a person looking.

#[cfg(windows)]
mod imp {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::Graphics::Dwm::{
        DWM_SYSTEMBACKDROP_TYPE, DWMSBT_MAINWINDOW, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmExtendFrameIntoClientArea,
        DwmSetWindowAttribute,
    };
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleBitmap, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC,
        GetDIBits, ReleaseDC, SelectObject,
    };
    use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
    use windows::Win32::UI::Controls::MARGINS;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetClientRect, HWND_NOTOPMOST, HWND_TOPMOST, SET_WINDOW_POS_FLAGS, SWP_NOMOVE, SWP_NOSIZE, SetForegroundWindow, SetWindowPos,
    };

    pub fn hwnd(window: &gpui::Window) -> Option<HWND> {
        let handle = HasWindowHandle::window_handle(window).ok()?;
        match handle.as_raw() {
            RawWindowHandle::Win32(h) => Some(HWND(h.hwnd.get() as *mut _)),
            _ => None,
        }
    }

    pub fn hwnd_raw(window: &gpui::Window) -> Option<isize> {
        hwnd(window).map(|h| h.0 as isize)
    }

    /// Mica behind a transparent GPUI window (Windows 11 22H2+). Returns whether DWM accepted it.
    pub fn apply_mica(window: &gpui::Window, dark: bool) -> bool {
        let Some(hwnd) = hwnd(window) else { return false };
        unsafe {
            let d: i32 = dark.into();
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &d as *const _ as _, 4);
            let margins = MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 };
            let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
            let kind: DWM_SYSTEMBACKDROP_TYPE = DWMSBT_MAINWINDOW;
            DwmSetWindowAttribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, &kind as *const _ as _, 4).is_ok()
        }
    }

    pub fn set_dark_frame(window: &gpui::Window, dark: bool) {
        let Some(hwnd) = hwnd(window) else { return };
        unsafe {
            let d: i32 = dark.into();
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &d as *const _ as _, 4);
        }
    }

    pub fn show_window(window: &gpui::Window) {
        use windows::Win32::UI::WindowsAndMessaging::{IsIconic, SW_RESTORE, SW_SHOW, ShowWindow};
        let Some(hwnd) = hwnd(window) else { return };
        unsafe {
            let _ = ShowWindow(hwnd, if IsIconic(hwnd).as_bool() { SW_RESTORE } else { SW_SHOW });
            let _ = SetForegroundWindow(hwnd);
        }
    }

    pub fn hide_window(window: &gpui::Window) {
        use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, ShowWindow};
        let Some(hwnd) = hwnd(window) else { return };
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }

    /// Taskbar progress (0..=1), or None to clear it.
    pub fn set_taskbar_progress(window: &gpui::Window, value: Option<f32>) {
        use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
        use windows::Win32::UI::Shell::{ITaskbarList3, TBPF_NOPROGRESS, TBPF_NORMAL, TaskbarList};
        let Some(hwnd) = hwnd(window) else { return };
        unsafe {
            let Ok(tb) = CoCreateInstance::<_, ITaskbarList3>(&TaskbarList, None, CLSCTX_INPROC_SERVER) else { return };
            match value {
                Some(v) => {
                    let _ = tb.SetProgressState(hwnd, TBPF_NORMAL);
                    let _ = tb.SetProgressValue(hwnd, (v.clamp(0.01, 1.) * 1000.) as u64, 1000);
                }
                None => {
                    let _ = tb.SetProgressState(hwnd, TBPF_NOPROGRESS);
                }
            }
        }
    }

    /// One instance per user session. A second launch signals the first (which shows its window)
    /// and gets None.
    pub fn single_instance() -> Option<Instance> {
        use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
        use windows::Win32::System::Threading::{CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, OpenEventW, SetEvent};
        use windows::core::HSTRING;
        // A sandbox (VALENCE_DATA_DIR) is an instance of its own, so a test build can run beside
        // the real app.
        let scope = std::env::var_os("VALENCE_DATA_DIR")
            .map(|d| {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                d.hash(&mut h);
                format!(".{:016x}", h.finish())
            })
            .unwrap_or_default();
        let mutex_name = HSTRING::from(format!("Local\\ValenceNative.SingleInstance{scope}"));
        let event_name = HSTRING::from(format!("Local\\ValenceNative.Show{scope}"));
        unsafe {
            let mutex = CreateMutexW(None, true, &mutex_name).ok()?;
            if GetLastError() == ERROR_ALREADY_EXISTS {
                if let Ok(ev) = OpenEventW(EVENT_MODIFY_STATE, false, &event_name) {
                    let _ = SetEvent(ev);
                }
                return None;
            }
            let event = CreateEventW(None, false, false, &event_name).ok()?;
            Some(Instance { _mutex: mutex.0 as isize, event: event.0 as isize })
        }
    }

    pub struct Instance {
        _mutex: isize,
        event: isize,
    }

    /// Shows the main window when another launch asks for it.
    pub fn watch_instance(i: Instance, cx: &mut gpui::App) {
        use futures::StreamExt;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::System::Threading::{INFINITE, WaitForSingleObject};
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<()>();
        let ev = i.event;
        std::thread::spawn(move || {
            loop {
                let r = unsafe { WaitForSingleObject(HANDLE(ev as *mut _), INFINITE) };
                if r.0 != 0 || tx.unbounded_send(()).is_err() {
                    break;
                }
            }
        });
        cx.spawn(async move |cx| {
            while rx.next().await.is_some() {
                let _ = cx.update(crate::tray::show_main);
            }
        })
        .detach();
        // The mutex and event handles live for the whole process (never closed).
        let _ = i;
    }

    pub fn set_always_on_top(window: &gpui::Window, on: bool) {
        let Some(hwnd) = hwnd(window) else { return };
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                Some(if on { HWND_TOPMOST } else { HWND_NOTOPMOST }),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SET_WINDOW_POS_FLAGS(0x0010),
            );
        }
    }

    /// Renders the window's own pixels into a PNG. Works while other windows cover it, and never
    /// brings it to the front (nothing else on the screen is captured).
    ///
    /// `hwnd` comes from [`hwnd_raw`]; call this outside any GPUI update, since rendering re-enters
    /// the window procedure.
    pub fn capture(hwnd: isize, path: &std::path::Path) -> anyhow::Result<()> {
        let hwnd = HWND(hwnd as *mut _);
        unsafe {
            let mut r = RECT::default();
            GetClientRect(hwnd, &mut r)?;
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            let screen = GetDC(None);
            let mem = CreateCompatibleDC(Some(screen));
            let bmp = CreateCompatibleBitmap(screen, w, h);
            let old = SelectObject(mem, bmp.into());
            // PW_CLIENTONLY | PW_RENDERFULLCONTENT (DirectX content included).
            if !PrintWindow(hwnd, mem, PRINT_WINDOW_FLAGS(1 | 2)).as_bool() {
                SelectObject(mem, old);
                let _ = DeleteObject(bmp.into());
                let _ = DeleteDC(mem);
                ReleaseDC(None, screen);
                anyhow::bail!("PrintWindow failed");
            }
            let mut info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut buf = vec![0u8; (w * h * 4) as usize];
            GetDIBits(mem, bmp, 0, h as u32, Some(buf.as_mut_ptr() as _), &mut info, DIB_RGB_COLORS);
            SelectObject(mem, old);
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(mem);
            ReleaseDC(None, screen);
            for px in buf.as_chunks_mut::<4>().0 {
                px.swap(0, 2);
                px[3] = 255;
            }
            image::save_buffer(path, &buf, w as u32, h as u32, image::ColorType::Rgba8)?;
        }
        Ok(())
    }
}

#[cfg(windows)]
pub use imp::*;

/// A blocking error dialog for failures that happen before any window exists (the library
/// couldn't be opened). Also logged, so a console run shows it too.
pub fn fatal_error(message: &str) {
    tracing::error!("{message}");
    #[cfg(windows)]
    {
        use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
        use windows::core::HSTRING;
        // SAFETY: plain modal dialog with no owner window and valid, owned UTF-16 strings.
        unsafe {
            MessageBoxW(None, &HSTRING::from(message), &HSTRING::from("Valence"), MB_OK | MB_ICONERROR);
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn apply_mica(_: &gpui::Window, _: bool) -> bool {
        false
    }
    pub fn set_dark_frame(_: &gpui::Window, _: bool) {}
    pub fn hwnd_raw(_: &gpui::Window) -> Option<isize> {
        None
    }
    pub fn set_always_on_top(_: &gpui::Window, _: bool) {}
    pub fn capture(_: isize, _: &std::path::Path) -> anyhow::Result<()> {
        anyhow::bail!("screenshots are Windows-only")
    }
    pub fn show_window(_: &gpui::Window) {}
    pub fn hide_window(_: &gpui::Window) {}
    pub fn set_taskbar_progress(_: &gpui::Window, _: Option<f32>) {}
    pub struct Instance;
    pub fn single_instance() -> Option<Instance> {
        Some(Instance)
    }
    pub fn watch_instance(_: Instance, _: &mut gpui::App) {}
}
#[cfg(not(windows))]
pub use imp::*;
