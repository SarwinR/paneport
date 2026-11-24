import CoreGraphics

/// Physical keys, named as in the web's `KeyboardEvent.code` ("KeyA", "ShiftLeft"), mapped to
/// macOS virtual key codes. Both describe positions on the keyboard, not characters, so the
/// Mac's own keyboard layout decides what each key types, as with a keyboard plugged into it.
enum KeyMap {
    /// The Mac key for a PC key. With `ctrlActsAsCommand`, the PC's Ctrl keys act as ⌘ and its
    /// Windows keys as Control, so shortcuts like Ctrl+C work as PC users expect.
    static func keyCode(for code: String, ctrlActsAsCommand: Bool) -> CGKeyCode? {
        if ctrlActsAsCommand, let swapped = swappedModifiers[code] { return swapped }
        return table[code]
    }

    /// The modifier flag a key sets while held, if it's a modifier.
    static func modifierFlag(for keyCode: CGKeyCode) -> CGEventFlags? {
        switch keyCode {
        case 0x38, 0x3C: return .maskShift
        case 0x3B, 0x3E: return .maskControl
        case 0x3A, 0x3D: return .maskAlternate
        case 0x37, 0x36: return .maskCommand
        case 0x3F: return .maskSecondaryFn
        default: return nil
        }
    }

    static let capsLock: CGKeyCode = 0x39

    private static let swappedModifiers: [String: CGKeyCode] = [
        "ControlLeft": 0x37, "ControlRight": 0x36, "MetaLeft": 0x3B, "MetaRight": 0x3E,
    ]

    static let table: [String: CGKeyCode] = {
        var t: [String: CGKeyCode] = [
            "KeyA": 0x00, "KeyS": 0x01, "KeyD": 0x02, "KeyF": 0x03, "KeyH": 0x04, "KeyG": 0x05,
            "KeyZ": 0x06, "KeyX": 0x07, "KeyC": 0x08, "KeyV": 0x09, "KeyB": 0x0B, "KeyQ": 0x0C,
            "KeyW": 0x0D, "KeyE": 0x0E, "KeyR": 0x0F, "KeyY": 0x10, "KeyT": 0x11, "KeyO": 0x1F,
            "KeyU": 0x20, "KeyI": 0x22, "KeyP": 0x23, "KeyL": 0x25, "KeyJ": 0x26, "KeyK": 0x28,
            "KeyN": 0x2D, "KeyM": 0x2E,
            "Digit1": 0x12, "Digit2": 0x13, "Digit3": 0x14, "Digit4": 0x15, "Digit6": 0x16,
            "Digit5": 0x17, "Digit9": 0x19, "Digit7": 0x1A, "Digit8": 0x1C, "Digit0": 0x1D,
            "Equal": 0x18, "Minus": 0x1B, "BracketRight": 0x1E, "BracketLeft": 0x21, "Quote": 0x27,
            "Semicolon": 0x29, "Backslash": 0x2A, "Comma": 0x2B, "Slash": 0x2C, "Period": 0x2F,
            "Backquote": 0x32, "IntlBackslash": 0x0A, "IntlYen": 0x5D, "IntlRo": 0x5E,
            "Enter": 0x24, "Tab": 0x30, "Space": 0x31, "Backspace": 0x33, "Escape": 0x35,
            "CapsLock": 0x39,
            "ShiftLeft": 0x38, "ShiftRight": 0x3C, "ControlLeft": 0x3B, "ControlRight": 0x3E,
            "AltLeft": 0x3A, "AltRight": 0x3D, "MetaLeft": 0x37, "MetaRight": 0x36,
            "F1": 0x7A, "F2": 0x78, "F3": 0x63, "F4": 0x76, "F5": 0x60, "F6": 0x61, "F7": 0x62,
            "F8": 0x64, "F9": 0x65, "F10": 0x6D, "F11": 0x67, "F12": 0x6F, "F13": 0x69, "F14": 0x6B,
            "F15": 0x71, "F16": 0x6A, "F17": 0x40, "F18": 0x4F, "F19": 0x50, "F20": 0x5A,
            "Insert": 0x72, "Delete": 0x75, "Home": 0x73, "End": 0x77, "PageUp": 0x74, "PageDown": 0x79,
            "ArrowLeft": 0x7B, "ArrowRight": 0x7C, "ArrowDown": 0x7D, "ArrowUp": 0x7E,
            "NumLock": 0x47, "NumpadDivide": 0x4B, "NumpadMultiply": 0x43, "NumpadSubtract": 0x4E,
            "NumpadAdd": 0x45, "NumpadEnter": 0x4C, "NumpadDecimal": 0x41, "NumpadEqual": 0x51,
            "NumpadComma": 0x5F,
            "Numpad0": 0x52, "Numpad1": 0x53, "Numpad2": 0x54, "Numpad3": 0x55, "Numpad4": 0x56,
            "Numpad5": 0x57, "Numpad6": 0x58, "Numpad7": 0x59, "Numpad8": 0x5B, "Numpad9": 0x5C,
            // PC keys a Mac keyboard lacks, on the keys Macs use in their place.
            "PrintScreen": 0x69, "ScrollLock": 0x6B, "Pause": 0x71,
            "AudioVolumeUp": 0x48, "AudioVolumeDown": 0x49, "AudioVolumeMute": 0x4A,
        ]
        // Older names some browsers still send.
        t["VolumeUp"] = 0x48
        t["VolumeDown"] = 0x49
        t["VolumeMute"] = 0x4A
        return t
    }()
}
