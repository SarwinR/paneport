//! The notification-area (tray) icon. Closing the window only hides it there, so the
//! displays keep showing; the icon's menu opens the window again, stops the displays, or quits.

use crate::screen::LEAVE_REQUESTED;
use std::sync::atomic::{AtomicIsize, Ordering};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOW};

/// The app window's handle, once known (see `remember_window`).
static WINDOW: AtomicIsize = AtomicIsize::new(0);

/// Keeps the icon in the tray while alive.
pub struct Tray {
    _icon: TrayIcon,
}

/// Puts the icon in the tray. Call on the window's thread, after the window exists.
/// `on_show` runs after the window is shown, so the app can repaint.
pub fn create(on_show: impl Fn() + Send + Sync + 'static) -> Result<Tray, String> {
    let menu = Menu::new();
    let open = MenuItem::new("Open Paneport Receiver", true, None);
    let stop = MenuItem::new("Stop showing displays", true, None);
    let quit = MenuItem::new("Quit", true, None);
    let separator = PredefinedMenuItem::separator();
    for item in [&open as &dyn tray_icon::menu::IsMenuItem, &stop, &separator, &quit] {
        menu.append(item).map_err(|e| e.to_string())?;
    }
    let (open_id, stop_id, quit_id) = (open.id().clone(), stop.id().clone(), quit.id().clone());

    let (width, height, rgba) = icon_pixels(32);
    let icon = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("Paneport Receiver")
        .with_icon(Icon::from_rgba(rgba, width, height).map_err(|e| e.to_string())?)
        .build()
        .map_err(|e| e.to_string())?;

    let on_show = std::sync::Arc::new(on_show);
    let show = on_show.clone();
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        if event.id == quit_id {
            std::process::exit(0);
        } else if event.id == stop_id {
            // Handled like Esc on a screen; the window comes up to show what happened.
            LEAVE_REQUESTED.store(true, Ordering::SeqCst);
            show_window();
            show();
        } else if event.id == open_id {
            show_window();
            show();
        }
    }));
    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
        if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
            show_window();
            on_show();
        }
    }));
    Ok(Tray { _icon: icon })
}

/// Records the app window, so the tray can bring it back while it's hidden (a hidden window
/// gets no updates in which to show itself).
pub fn remember_window(hwnd: isize) {
    WINDOW.store(hwnd, Ordering::SeqCst);
}

/// Shows the app window, also from other threads (Esc on a screen, a stream that ended).
pub fn show_window() {
    let hwnd = WINDOW.load(Ordering::SeqCst);
    if hwnd == 0 {
        return;
    }
    let hwnd = HWND(hwnd as *mut std::ffi::c_void);
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = ShowWindow(hwnd, SW_RESTORE);
        let _ = SetForegroundWindow(hwnd);
    }
}

/// The app's icon, drawn in code: a screen with a stand, white on blue.
pub fn icon_pixels(size: u32) -> (u32, u32, Vec<u8>) {
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    let s = size as f32;
    for y in 0..size {
        for x in 0..size {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            // Rounded square background.
            let r = s * 0.22;
            let (cx, cy) = (fx.clamp(r, s - r), fy.clamp(r, s - r));
            let inside = (fx - cx).powi(2) + (fy - cy).powi(2) <= r * r;
            if !inside {
                continue;
            }
            let mut color = [10u8, 132, 255, 255];
            // Screen outline and stand.
            let (left, right, top, bottom) = (s * 0.2, s * 0.8, s * 0.24, s * 0.66);
            let line = s * 0.08;
            let on_frame = fx >= left
                && fx <= right
                && fy >= top
                && fy <= bottom
                && (fx < left + line || fx > right - line || fy < top + line || fy > bottom - line);
            let on_stand = (fx - s * 0.5).abs() < line * 0.6 && fy > bottom && fy < s * 0.76;
            let on_base = (fx - s * 0.5).abs() < s * 0.17 && fy >= s * 0.76 && fy < s * 0.76 + line;
            if on_frame || on_stand || on_base {
                color = [255, 255, 255, 255];
            }
            let at = ((y * size + x) * 4) as usize;
            rgba[at..at + 4].copy_from_slice(&color);
        }
    }
    (size, size, rgba)
}
