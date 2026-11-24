//! This PC's monitors.

use windows::Win32::Foundation::{BOOL, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW};

/// MONITORINFOF_PRIMARY: the monitor with the taskbar and the Start menu.
const PRIMARY: u32 = 1;

#[derive(Debug, Clone, PartialEq)]
pub struct Monitor {
    /// The Windows device name, like \\.\DISPLAY2. Saved to remember choices.
    pub device: String,
    /// Position and size on the desktop, in pixels.
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub primary: bool,
}

impl Monitor {
    /// "Monitor 2 · 2560×1440 (main)"
    pub fn label(&self) -> String {
        let number = self.device.trim_start_matches(r"\\.\DISPLAY");
        let main = if self.primary { " (main)" } else { "" };
        format!("Monitor {number} · {}×{}{main}", self.width, self.height)
    }
}

pub fn list() -> Vec<Monitor> {
    let mut monitors: Vec<Monitor> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            HDC::default(),
            None,
            Some(add_monitor),
            LPARAM(&mut monitors as *mut Vec<Monitor> as isize),
        );
    }
    monitors.sort_by_key(|m| (m.x, m.y));
    monitors
}

unsafe extern "system" fn add_monitor(monitor: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
    let monitors = &mut *(data.0 as *mut Vec<Monitor>);
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    if GetMonitorInfoW(monitor, &mut info as *mut MONITORINFOEXW as *mut MONITORINFO).as_bool() {
        let r = info.monitorInfo.rcMonitor;
        let length = info.szDevice.iter().position(|&c| c == 0).unwrap_or(info.szDevice.len());
        monitors.push(Monitor {
            device: String::from_utf16_lossy(&info.szDevice[..length]),
            x: r.left,
            y: r.top,
            width: r.right - r.left,
            height: r.bottom - r.top,
            primary: info.monitorInfo.dwFlags & PRIMARY != 0,
        });
    }
    BOOL(1) // keep going
}
