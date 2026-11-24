//! The borderless fullscreen window a display is shown in. Each one is created by, and lives
//! on, its display's render thread, which also handles its window messages.

use crate::monitors::Monitor;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Once;
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, PeekMessageW, RegisterClassW, SetCursor,
    SetForegroundWindow, TranslateMessage, HCURSOR, HMENU, MSG, PM_REMOVE, WINDOW_EX_STYLE, WM_CLOSE, WM_KEYDOWN,
    WM_SETCURSOR, WNDCLASSW, WS_POPUP, WS_VISIBLE,
};

const CLASS_NAME: PCWSTR = w!("PaneportScreen");
const ESCAPE_KEY: usize = 0x1B;

/// Set when Esc is pressed (or Alt+F4) on any Paneport screen: the window app then stops
/// showing the displays and comes back to the front.
pub static LEAVE_REQUESTED: AtomicBool = AtomicBool::new(false);

pub struct Screen {
    hwnd: HWND,
}

impl Screen {
    /// Opens a window covering `monitor`. Call `pump` often on the same thread.
    pub fn open(monitor: &Monitor, title: &str) -> windows::core::Result<Screen> {
        let instance = register_class()?;
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                CLASS_NAME,
                &HSTRING::from(title),
                WS_POPUP | WS_VISIBLE,
                monitor.x,
                monitor.y,
                monitor.width,
                monitor.height,
                HWND::default(),
                HMENU::default(),
                instance,
                None,
            )
        }
        .into_window()?;
        unsafe {
            let _ = SetForegroundWindow(hwnd);
        }
        Ok(Screen { hwnd })
    }

    /// The window handle as an integer, for the renderer.
    pub fn handle(&self) -> isize {
        self.hwnd.0 as isize
    }

    /// Handles waiting window messages (keys, cursor, painting).
    pub fn pump(&self) {
        let mut message = MSG::default();
        unsafe {
            while PeekMessageW(&mut message, HWND::default(), 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&message);
                let _ = DispatchMessageW(&message);
            }
        }
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
        self.pump();
    }
}

fn register_class() -> windows::core::Result<HINSTANCE> {
    static REGISTER: Once = Once::new();
    let module = unsafe { GetModuleHandleW(PCWSTR::null())? };
    let instance = HINSTANCE(module.0);
    REGISTER.call_once(|| {
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        unsafe {
            RegisterClassW(&class);
        }
    });
    Ok(instance)
}

unsafe extern "system" fn window_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match message {
        WM_KEYDOWN if wparam.0 == ESCAPE_KEY => {
            leave();
            LRESULT(0)
        }
        WM_CLOSE => {
            // The window app closes the screens; this thread destroys its own window then.
            leave();
            LRESULT(0)
        }
        WM_SETCURSOR => {
            // No Windows pointer on top of the Mac's, which is drawn into the picture.
            SetCursor(HCURSOR::default());
            LRESULT(1)
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

/// Asks the window app to stop showing the displays, bringing it back if it's in the tray.
fn leave() {
    LEAVE_REQUESTED.store(true, Ordering::SeqCst);
    crate::tray::show_window();
}

/// `CreateWindowExW` returns a `Result` in some versions of the `windows` crate and a bare
/// handle in others; this accepts both.
trait IntoWindow {
    fn into_window(self) -> windows::core::Result<HWND>;
}

impl IntoWindow for HWND {
    fn into_window(self) -> windows::core::Result<HWND> {
        if self.0.is_null() {
            Err(windows::core::Error::from_win32())
        } else {
            Ok(self)
        }
    }
}

impl IntoWindow for windows::core::Result<HWND> {
    fn into_window(self) -> windows::core::Result<HWND> {
        self
    }
}
