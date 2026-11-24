import Foundation

/// Keyboard and mouse input from a PC, sent as "i:" text messages inside the encrypted
/// channel (docs/PROTOCOL.md, "Control"). Positions are in the display's stream pixels.
enum InputEvent: Equatable {
    enum Button: Int {
        case left = 0
        case right = 1
        case middle = 2
    }

    enum KeyState: Int {
        case up = 0
        case down = 1
        /// The key is held and the PC's keyboard repeats it.
        case repeated = 2
    }

    /// "i:m,<x>,<y>"
    case move(x: Double, y: Double)
    /// "i:b,<button>,<1 down | 0 up>"
    case button(Button, down: Bool)
    /// "i:w,<dx>,<dy>": pixels, positive dy scrolls down, like a browser's wheel event.
    case scroll(dx: Double, dy: Double)
    /// "i:k,<state>,<code>": `code` names the physical key, as in the web's `KeyboardEvent.code`.
    case key(code: String, state: KeyState)
    /// "i:r": let go of every key and button (the PC window lost focus).
    case releaseAll

    /// The largest scroll accepted in one message, so a bad value can't fling a page.
    static let maxScroll = 2000.0

    static func parse(_ text: String) -> InputEvent? {
        guard text.hasPrefix("i:") else { return nil }
        let parts = text.dropFirst(2).split(separator: ",", omittingEmptySubsequences: false).map(String.init)
        let number = { (index: Int) -> Double? in
            guard index < parts.count, let value = Double(parts[index]), value.isFinite else { return nil }
            return value
        }
        switch parts.first {
        case "m":
            guard parts.count == 3, let x = number(1), let y = number(2) else { return nil }
            return .move(x: x, y: y)
        case "b":
            guard parts.count == 3, let button = Int(parts[1]).flatMap(Button.init(rawValue:)),
                  parts[2] == "0" || parts[2] == "1" else { return nil }
            return .button(button, down: parts[2] == "1")
        case "w":
            guard parts.count == 3, let dx = number(1), let dy = number(2) else { return nil }
            let clamp = { (v: Double) in min(max(v, -maxScroll), maxScroll) }
            return .scroll(dx: clamp(dx), dy: clamp(dy))
        case "k":
            guard parts.count == 3, let state = Int(parts[1]).flatMap(KeyState.init(rawValue:)),
                  !parts[2].isEmpty, parts[2].count <= 32 else { return nil }
            return .key(code: parts[2], state: state)
        case "r":
            return parts.count == 1 ? .releaseAll : nil
        default:
            return nil
        }
    }
}
