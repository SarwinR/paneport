//! The borderless fullscreen window a display is shown in. Each one is created by, and lives
//! on, its display's render thread, which also handles its window messages.
//!
//! When the Mac allows control, the window also sends this PC's keyboard and mouse to the Mac
//! (crate::input). Esc then goes to the Mac too, so Ctrl+Alt+Esc leaves instead.

use crate::input::{self, Button, HeldKeys, KeyState};
use crate::monitors::Monitor;
use crate::session::Shared;
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Once};
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetForegroundWindow,
    PeekMessageW, RegisterClassW, SetCursor, SetForegroundWindow, SetWindowsHookExW, TranslateMessage,
    UnhookWindowsHookEx, HCURSOR, HHOOK, HMENU, KBDLLHOOKSTRUCT, MSG, PM_REMOVE, WH_KEYBOARD_LL, WINDOW_EX_STYLE,
    WM_CHAR, WM_CLOSE, WM_KEYDOWN, WM_KEYUP, WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP,
    WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETCURSOR, WM_SYSCHAR, WM_SYSKEYDOWN,
    WM_SYSKEYUP, WNDCLASSW, WS_POPUP, WS_VISIBLE,
};

const CLASS_NAME: PCWSTR = w!("PaneportScreen");
const ESCAPE_KEY: usize = 0x1B;
const LEFT_WINDOWS_KEY: u32 = 0x5B;
const RIGHT_WINDOWS_KEY: u32 = 0x5C;

/// Set when Esc (Ctrl+Alt+Esc while controlling the Mac) or Alt+F4 is pressed on any Paneport
/// screen: the window app then stops showing the displays and comes back to the front.
pub static LEAVE_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Where a screen sends input: the display's network thread, which encrypts it for the Mac.
pub struct InputLink {
    pub outbox: Sender<String>,
    pub shared: Arc<Shared>,
}

/// Input state for this thread's window. Window messages arrive on the thread that created
/// the window, so each render thread has its own.
struct Target {
    link: InputLink,
    hwnd: HWND,
    width: u32,
    height: u32,
    held: HeldKeys,
    buttons_down: u32,
}

thread_local! {
    static TARGET: RefCell<Option<Target>> = const { RefCell::new(None) };
}

impl Target {
    fn send(&self, message: String) {
        let _ = self.link.outbox.send(message);
    }

    fn controlling(&self) -> bool {
        self.link.shared.control.load(Ordering::SeqCst)
    }

    /// Sends the pointer position; returns false when it's outside the picture.
    fn mouse_at(&self, lparam: LPARAM) -> bool {
        let x = (lparam.0 & 0xFFFF) as u16 as i16 as f64;
        let y = ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as f64;
        let (stream_width, stream_height) = *self.link.shared.stream_size.lock().unwrap();
        let dragging = self.buttons_down > 0;
        match input::to_stream(x, y, self.width, self.height, stream_width, stream_height, dragging) {
            Some((sx, sy)) => {
                self.send(input::mouse_move(sx, sy));
                true
            }
            None => false,
        }
    }

    fn button(&mut self, button: Button, down: bool, lparam: LPARAM) {
        if down {
            if !self.mouse_at(lparam) {
                return; // a click in the black bars
            }
            if self.buttons_down == 0 {
                // Keep receiving the mouse while dragging past the window's edge.
                unsafe {
                    SetCapture(self.hwnd);
                }
            }
            self.buttons_down |= 1 << (button as u32);
        } else {
            if self.buttons_down & (1 << (button as u32)) == 0 {
                return;
            }
            self.mouse_at(lparam);
            self.buttons_down &= !(1 << (button as u32));
            if self.buttons_down == 0 {
                unsafe {
                    let _ = ReleaseCapture();
                }
            }
        }
        self.send(input::mouse_button(button, down));
    }

    fn key(&mut self, code: &'static str, down: bool) {
        let state = self.held.press(code, down);
        self.send(input::key(code, state));
    }

    /// Lets go of everything on the Mac, as when this window loses focus.
    fn release(&mut self) {
        self.held.clear();
        if self.buttons_down != 0 {
            self.buttons_down = 0;
            unsafe {
                let _ = ReleaseCapture();
            }
        }
        self.send(input::RELEASE_ALL.to_string());
    }
}

/// Runs `body` with this thread's target, if there is one and the Mac allows control.
/// Messages can arrive while the target is in use (SetCapture sends some straight away);
/// those are left to Windows.
fn with_control<R>(body: impl FnOnce(&mut Target) -> R) -> Option<R> {
    TARGET.with(|target| {
        let mut target = target.try_borrow_mut().ok()?;
        let target = target.as_mut()?;
        target.controlling().then(|| body(target))
    })
}

pub struct Screen {
    hwnd: HWND,
    hook: Option<HHOOK>,
}

impl Screen {
    /// Opens a window covering `monitor`. Call `pump` often on the same thread.
    pub fn open(monitor: &Monitor, title: &str, link: InputLink) -> windows::core::Result<Screen> {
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
        .into_handle()?;
        TARGET.with(|target| {
            *target.borrow_mut() = Some(Target {
                link,
                hwnd,
                width: monitor.width.max(0) as u32,
                height: monitor.height.max(0) as u32,
                held: HeldKeys::default(),
                buttons_down: 0,
            })
        });
        // The Windows keys never reach a window (Windows keeps them for the Start menu), so a
        // keyboard hook passes them on while a Paneport screen has the keyboard.
        let hook: Option<HHOOK> = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook), instance, 0) }
            .into_handle()
            .map_err(|e| log!("{title}: the Windows keys won't reach the Mac ({e})"))
            .ok();
        unsafe {
            let _ = SetForegroundWindow(hwnd);
        }
        Ok(Screen { hwnd, hook })
    }

    /// The window handle as an integer, for the renderer.
    pub fn handle(&self) -> isize {
        self.hwnd.0 as isize
    }

    /// Handles waiting window messages (keys, mouse, cursor, painting).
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
        let _ = with_control(|target| target.release());
        unsafe {
            if let Some(hook) = self.hook.take() {
                let _ = UnhookWindowsHookEx(hook);
            }
            let _ = DestroyWindow(self.hwnd);
        }
        self.pump();
        TARGET.with(|target| *target.borrow_mut() = None);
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
    if let Some(result) = control_message(message, wparam, lparam) {
        return result;
    }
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

/// Handles a message as input for the Mac, when the Mac allows control. None leaves the
/// message to the usual handling.
fn control_message(message: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    let handled = with_control(|target| match message {
        WM_MOUSEMOVE => {
            target.mouse_at(lparam);
            true
        }
        WM_LBUTTONDOWN | WM_LBUTTONUP => {
            target.button(Button::Left, message == WM_LBUTTONDOWN, lparam);
            true
        }
        WM_RBUTTONDOWN | WM_RBUTTONUP => {
            target.button(Button::Right, message == WM_RBUTTONDOWN, lparam);
            true
        }
        WM_MBUTTONDOWN | WM_MBUTTONUP => {
            target.button(Button::Middle, message == WM_MBUTTONDOWN, lparam);
            true
        }
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xFFFF) as u16 as i16;
            let (vertical, horizontal) = if message == WM_MOUSEWHEEL { (delta, 0) } else { (0, delta) };
            target.send(input::wheel(vertical, horizontal));
            true
        }
        WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP => {
            let down = message == WM_KEYDOWN || message == WM_SYSKEYDOWN;
            if down && wparam.0 == ESCAPE_KEY && target.held.ctrl_and_alt() {
                target.release();
                leave();
                return true;
            }
            let scan_code = ((lparam.0 >> 16) & 0xFF) as u32;
            let extended = (lparam.0 >> 24) & 1 == 1;
            if let Some(code) = input::key_code(scan_code, extended, wparam.0 as u32) {
                target.key(code, down);
            }
            // Also keeps Alt and F10 from opening the (absent) window menu.
            true
        }
        // Characters are typed on the Mac; don't let Windows beep at Alt+letter.
        WM_CHAR | WM_SYSCHAR => true,
        WM_KILLFOCUS => {
            target.release();
            false
        }
        _ => false,
    })?;
    handled.then_some(LRESULT(0))
}

/// Passes the Windows keys to the Mac while this thread's screen has the keyboard.
unsafe extern "system" fn keyboard_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let info = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        if info.vkCode == LEFT_WINDOWS_KEY || info.vkCode == RIGHT_WINDOWS_KEY {
            let down = matches!(wparam.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
            let name = if info.vkCode == LEFT_WINDOWS_KEY { "MetaLeft" } else { "MetaRight" };
            let swallowed = with_control(|target| {
                if GetForegroundWindow() != target.hwnd {
                    return false;
                }
                target.key(name, down);
                true
            });
            if swallowed == Some(true) {
                return LRESULT(1);
            }
        }
    }
    CallNextHookEx(HHOOK::default(), code, wparam, lparam)
}

/// Asks the window app to stop showing the displays, bringing it back if it's in the tray.
fn leave() {
    LEAVE_REQUESTED.store(true, Ordering::SeqCst);
    crate::tray::show_window();
}

/// Some functions return a `Result` in some versions of the `windows` crate and a bare handle
/// in others; this accepts both.
trait IntoHandle<T> {
    fn into_handle(self) -> windows::core::Result<T>;
}

impl<T> IntoHandle<T> for windows::core::Result<T> {
    fn into_handle(self) -> windows::core::Result<T> {
        self
    }
}

impl IntoHandle<HWND> for HWND {
    fn into_handle(self) -> windows::core::Result<HWND> {
        if self.0.is_null() {
            Err(windows::core::Error::from_win32())
        } else {
            Ok(self)
        }
    }
}

impl IntoHandle<HHOOK> for HHOOK {
    fn into_handle(self) -> windows::core::Result<HHOOK> {
        if self.0.is_null() {
            Err(windows::core::Error::from_win32())
        } else {
            Ok(self)
        }
    }
}
