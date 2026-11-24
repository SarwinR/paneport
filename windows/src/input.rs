//! Using this PC's keyboard and mouse on the Mac (docs/PROTOCOL.md, "Control"): turning
//! Windows input into the "i:" messages the Mac understands.
//!
//! Standard library only, so it builds and tests anywhere:
//! `rustc --edition 2021 --test src/input.rs && ./input`.

/// Pixels scrolled per wheel notch, as browsers do.
pub const PIXELS_PER_NOTCH: f64 = 100.0;
/// One notch of a Windows mouse wheel.
const WHEEL_DELTA: f64 = 120.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left = 0,
    Right = 1,
    Middle = 2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyState {
    Up = 0,
    Down = 1,
    Repeated = 2,
}

pub fn mouse_move(x: f64, y: f64) -> String {
    format!("i:m,{x:.1},{y:.1}")
}

pub fn mouse_button(button: Button, down: bool) -> String {
    format!("i:b,{},{}", button as u8, down as u8)
}

/// A wheel message from Windows' wheel deltas (120 per notch; positive is away from the
/// user, or right for a horizontal wheel).
pub fn wheel(vertical_delta: i16, horizontal_delta: i16) -> String {
    let dy = -(vertical_delta as f64) / WHEEL_DELTA * PIXELS_PER_NOTCH;
    let dx = horizontal_delta as f64 / WHEEL_DELTA * PIXELS_PER_NOTCH;
    format!("i:w,{dx:.1},{dy:.1}")
}

pub fn key(code: &str, state: KeyState) -> String {
    format!("i:k,{},{code}", state as u8)
}

pub const RELEASE_ALL: &str = "i:r";

/// Where a point in a window `window_width` × `window_height` falls in the stream drawn
/// letterboxed inside it (crate::protocol::fit), in stream pixels. Outside the picture it's
/// None, or with `clamp` (while dragging) the nearest point inside.
pub fn to_stream(
    x: f64,
    y: f64,
    window_width: u32,
    window_height: u32,
    stream_width: u32,
    stream_height: u32,
    clamp: bool,
) -> Option<(f64, f64)> {
    if stream_width == 0 || stream_height == 0 || window_width == 0 || window_height == 0 {
        return None;
    }
    let scale = (window_width as f64 / stream_width as f64).min(window_height as f64 / stream_height as f64);
    let left = (window_width as f64 - stream_width as f64 * scale) / 2.0;
    let top = (window_height as f64 - stream_height as f64 * scale) / 2.0;
    let (sx, sy) = ((x - left) / scale, (y - top) / scale);
    let (max_x, max_y) = (stream_width as f64 - 1.0, stream_height as f64 - 1.0);
    if clamp {
        return Some((sx.clamp(0.0, max_x), sy.clamp(0.0, max_y)));
    }
    let inside = sx >= 0.0 && sy >= 0.0 && sx <= max_x && sy <= max_y;
    inside.then_some((sx, sy))
}

/// The web `KeyboardEvent.code` name of a key, from a Windows key message: its scan code,
/// whether it's an extended key, and its virtual-key code (for the keys whose scan codes are
/// ambiguous).
pub fn key_code(scan_code: u32, extended: bool, virtual_key: u32) -> Option<&'static str> {
    // Pause and Num Lock share scan code 0x45; the virtual key tells them apart.
    match virtual_key {
        0x13 => return Some("Pause"),
        0x90 => return Some("NumLock"),
        _ => {}
    }
    let code = if extended {
        match scan_code {
            0x1C => "NumpadEnter",
            0x1D => "ControlRight",
            0x20 => "AudioVolumeMute",
            0x2E => "AudioVolumeDown",
            0x30 => "AudioVolumeUp",
            0x35 => "NumpadDivide",
            0x37 => "PrintScreen",
            0x38 => "AltRight",
            0x47 => "Home",
            0x48 => "ArrowUp",
            0x49 => "PageUp",
            0x4B => "ArrowLeft",
            0x4D => "ArrowRight",
            0x4F => "End",
            0x50 => "ArrowDown",
            0x51 => "PageDown",
            0x52 => "Insert",
            0x53 => "Delete",
            0x5B => "MetaLeft",
            0x5C => "MetaRight",
            0x5D => "ContextMenu",
            _ => return None,
        }
    } else {
        match scan_code {
            0x01 => "Escape",
            0x02 => "Digit1",
            0x03 => "Digit2",
            0x04 => "Digit3",
            0x05 => "Digit4",
            0x06 => "Digit5",
            0x07 => "Digit6",
            0x08 => "Digit7",
            0x09 => "Digit8",
            0x0A => "Digit9",
            0x0B => "Digit0",
            0x0C => "Minus",
            0x0D => "Equal",
            0x0E => "Backspace",
            0x0F => "Tab",
            0x10 => "KeyQ",
            0x11 => "KeyW",
            0x12 => "KeyE",
            0x13 => "KeyR",
            0x14 => "KeyT",
            0x15 => "KeyY",
            0x16 => "KeyU",
            0x17 => "KeyI",
            0x18 => "KeyO",
            0x19 => "KeyP",
            0x1A => "BracketLeft",
            0x1B => "BracketRight",
            0x1C => "Enter",
            0x1D => "ControlLeft",
            0x1E => "KeyA",
            0x1F => "KeyS",
            0x20 => "KeyD",
            0x21 => "KeyF",
            0x22 => "KeyG",
            0x23 => "KeyH",
            0x24 => "KeyJ",
            0x25 => "KeyK",
            0x26 => "KeyL",
            0x27 => "Semicolon",
            0x28 => "Quote",
            0x29 => "Backquote",
            0x2A => "ShiftLeft",
            0x2B => "Backslash",
            0x2C => "KeyZ",
            0x2D => "KeyX",
            0x2E => "KeyC",
            0x2F => "KeyV",
            0x30 => "KeyB",
            0x31 => "KeyN",
            0x32 => "KeyM",
            0x33 => "Comma",
            0x34 => "Period",
            0x35 => "Slash",
            0x36 => "ShiftRight",
            0x37 => "NumpadMultiply",
            0x38 => "AltLeft",
            0x39 => "Space",
            0x3A => "CapsLock",
            0x3B => "F1",
            0x3C => "F2",
            0x3D => "F3",
            0x3E => "F4",
            0x3F => "F5",
            0x40 => "F6",
            0x41 => "F7",
            0x42 => "F8",
            0x43 => "F9",
            0x44 => "F10",
            0x46 => "ScrollLock",
            0x47 => "Numpad7",
            0x48 => "Numpad8",
            0x49 => "Numpad9",
            0x4A => "NumpadSubtract",
            0x4B => "Numpad4",
            0x4C => "Numpad5",
            0x4D => "Numpad6",
            0x4E => "NumpadAdd",
            0x4F => "Numpad1",
            0x50 => "Numpad2",
            0x51 => "Numpad3",
            0x52 => "Numpad0",
            0x53 => "NumpadDecimal",
            0x56 => "IntlBackslash",
            0x57 => "F11",
            0x58 => "F12",
            0x59 => "NumpadEqual",
            0x64 => "F13",
            0x65 => "F14",
            0x66 => "F15",
            0x67 => "F16",
            0x68 => "F17",
            0x69 => "F18",
            0x6A => "F19",
            0x6B => "F20",
            0x73 => "IntlRo",
            0x7D => "IntlYen",
            0x7E => "NumpadComma",
            _ => return None,
        }
    };
    Some(code)
}

/// The keys held down on a Paneport screen, so they can be released when it loses focus
/// and so the leave shortcut (Ctrl+Alt+Esc) can be recognised.
#[derive(Debug, Default)]
pub struct HeldKeys {
    keys: Vec<&'static str>,
}

impl HeldKeys {
    /// Records a key event; returns its state (a held key pressed again is a repeat).
    pub fn press(&mut self, code: &'static str, down: bool) -> KeyState {
        let held = self.keys.contains(&code);
        if !down {
            self.keys.retain(|k| *k != code);
            KeyState::Up
        } else if held {
            KeyState::Repeated
        } else {
            self.keys.push(code);
            KeyState::Down
        }
    }

    pub fn is_held(&self, code: &str) -> bool {
        self.keys.iter().any(|k| *k == code)
    }

    /// Whether Ctrl and Alt are both down: with Esc, that leaves the Paneport screens.
    pub fn ctrl_and_alt(&self) -> bool {
        (self.is_held("ControlLeft") || self.is_held("ControlRight"))
            && (self.is_held("AltLeft") || self.is_held("AltRight"))
    }

    pub fn clear(&mut self) {
        self.keys.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages() {
        assert_eq!(mouse_move(12.345, 6.0), "i:m,12.3,6.0");
        assert_eq!(mouse_button(Button::Right, true), "i:b,1,1");
        assert_eq!(mouse_button(Button::Middle, false), "i:b,2,0");
        assert_eq!(wheel(120, 0), "i:w,0.0,-100.0", "wheel away from you scrolls up");
        assert_eq!(wheel(-240, 0), "i:w,0.0,200.0");
        assert_eq!(wheel(0, 60), "i:w,50.0,-0.0");
        assert_eq!(key("KeyA", KeyState::Down), "i:k,1,KeyA");
        assert_eq!(key("Enter", KeyState::Repeated), "i:k,2,Enter");
    }

    #[test]
    fn maps_window_points_into_the_stream() {
        // A 1920×1080 stream on a 1920×1200 monitor: 60-pixel bars above and below.
        assert_eq!(to_stream(960.0, 600.0, 1920, 1200, 1920, 1080, false), Some((960.0, 540.0)));
        assert_eq!(to_stream(0.0, 60.0, 1920, 1200, 1920, 1080, false), Some((0.0, 0.0)));
        assert_eq!(to_stream(10.0, 30.0, 1920, 1200, 1920, 1080, false), None, "in the bar");
        assert_eq!(to_stream(10.0, 30.0, 1920, 1200, 1920, 1080, true), Some((10.0, 0.0)), "dragging");
        assert_eq!(to_stream(-50.0, 5000.0, 1920, 1200, 1920, 1080, true), Some((0.0, 1079.0)));
        // A Retina stream shown at half size.
        assert_eq!(to_stream(100.0, 50.0, 1920, 1080, 3840, 2160, false), Some((200.0, 100.0)));
        assert_eq!(to_stream(1.0, 1.0, 0, 0, 1920, 1080, false), None);
    }

    #[test]
    fn names_keys_by_position() {
        assert_eq!(key_code(0x1E, false, 0x41), Some("KeyA"));
        assert_eq!(key_code(0x1C, false, 0x0D), Some("Enter"));
        assert_eq!(key_code(0x1C, true, 0x0D), Some("NumpadEnter"));
        assert_eq!(key_code(0x1D, true, 0x11), Some("ControlRight"));
        assert_eq!(key_code(0x48, true, 0x26), Some("ArrowUp"));
        assert_eq!(key_code(0x48, false, 0x68), Some("Numpad8"));
        assert_eq!(key_code(0x5B, true, 0x5B), Some("MetaLeft"));
        assert_eq!(key_code(0x45, true, 0x90), Some("NumLock"));
        assert_eq!(key_code(0x45, false, 0x13), Some("Pause"));
        assert_eq!(key_code(0x00, false, 0x00), None);
    }

    #[test]
    fn tracks_held_keys() {
        let mut held = HeldKeys::default();
        assert_eq!(held.press("ControlLeft", true), KeyState::Down);
        assert_eq!(held.press("ControlLeft", true), KeyState::Repeated);
        assert!(!held.ctrl_and_alt());
        held.press("AltRight", true);
        assert!(held.ctrl_and_alt());
        assert_eq!(held.press("ControlLeft", false), KeyState::Up);
        assert!(!held.ctrl_and_alt());
        held.clear();
        assert!(!held.is_held("AltRight"));
    }
}
