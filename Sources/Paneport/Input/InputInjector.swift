import AppKit
import CoreGraphics

/// Turns PC input into real keyboard and mouse events on this Mac.
///
/// One for the whole app, since the Mac has one pointer and one keyboard focus; each display's
/// streamer passes its events here. Keys and buttons are tracked per viewer so that one
/// disconnecting releases what it held. Posting events needs the Accessibility permission.
final class InputInjector: @unchecked Sendable {
    /// Off unless the user allowed control in the settings.
    var isEnabled: Bool {
        get { locked { enabled } }
        set { queue.async { self.enabled = newValue; if !newValue { self.releaseEverything() } } }
    }

    var ctrlActsAsCommand: Bool {
        get { locked { swapCtrl } }
        set { queue.async { self.swapCtrl = newValue } }
    }

    static var hasPermission: Bool { CGPreflightPostEventAccess() }

    /// Shows macOS's prompt (the first time), which leads to Privacy & Security > Accessibility.
    static func requestPermission() {
        _ = CGRequestPostEventAccess()
    }

    static func openPermissionSettings() {
        if let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility") {
            NSWorkspace.shared.open(url)
        }
    }

    private let queue = DispatchQueue(label: "\(AppInfo.bundleIdentifier).input", qos: .userInteractive)
    private var enabled = false
    private var swapCtrl = true
    private var source: CGEventSource?

    private var keysHeld: [String: Set<CGKeyCode>] = [:]
    private var buttonsHeld: [String: Set<InputEvent.Button>] = [:]
    private var capsLockOn = false
    private var location = CGPoint.zero
    private var scrollRemainder = CGPoint.zero
    private var clicks = ClickCounter()

    /// Handles one event from `viewer` for the display at `displayBounds` (global points),
    /// whose stream is `streamWidth` pixels wide.
    func handle(_ event: InputEvent, displayBounds: CGRect, streamWidth: Int, viewer: String) {
        queue.async {
            guard self.enabled else { return }
            self.post(event, displayBounds: displayBounds, streamWidth: streamWidth, viewer: viewer)
        }
    }

    /// Releases what `viewer` holds, after it disconnects or loses focus.
    func release(viewer: String) {
        queue.async { self.releaseHeld(by: viewer) }
    }

    // MARK: - Posting (on `queue`)

    private func post(_ event: InputEvent, displayBounds: CGRect, streamWidth: Int, viewer: String) {
        switch event {
        case .move(let x, let y):
            let scale = PointerMath.scale(displayBounds: displayBounds, streamWidth: streamWidth)
            location = InputMath.globalPoint(streamX: x, streamY: y, displayBounds: displayBounds, scale: scale)
            postMouse(type: dragType() ?? .mouseMoved, button: draggingButton() ?? .left)
        case .button(let button, let down):
            var held = buttonsHeld[viewer, default: []]
            if down { held.insert(button) } else { held.remove(button) }
            buttonsHeld[viewer] = held
            let count = down ? clicks.press(button, at: location, time: ProcessInfo.processInfo.systemUptime)
                             : clicks.count
            postMouse(type: Self.mouseType(button, down: down), button: button, clickCount: count)
        case .scroll(let dx, let dy):
            // Pixel scrolling; whole pixels only, so keep the fractions for next time.
            let total = CGPoint(x: scrollRemainder.x - dx, y: scrollRemainder.y - dy)
            let whole = CGPoint(x: total.x.rounded(.towardZero), y: total.y.rounded(.towardZero))
            scrollRemainder = CGPoint(x: total.x - whole.x, y: total.y - whole.y)
            guard whole != .zero else { return }
            let scroll = CGEvent(scrollWheelEvent2Source: eventSource(), units: .pixel, wheelCount: 2,
                                 wheel1: Int32(whole.y), wheel2: Int32(whole.x), wheel3: 0)
            scroll?.flags = modifierFlags()
            scroll?.post(tap: .cghidEventTap)
        case .key(let code, let state):
            guard let keyCode = KeyMap.keyCode(for: code, ctrlActsAsCommand: swapCtrl) else { return }
            var held = keysHeld[viewer, default: []]
            switch state {
            case .down:
                if keyCode == KeyMap.capsLock { capsLockOn.toggle() }
                held.insert(keyCode)
            case .up:
                held.remove(keyCode)
            case .repeated:
                break
            }
            keysHeld[viewer] = held
            postKey(keyCode, down: state != .up, repeated: state == .repeated)
        case .releaseAll:
            releaseHeld(by: viewer)
        }
    }

    private func releaseHeld(by viewer: String) {
        for keyCode in keysHeld.removeValue(forKey: viewer) ?? [] {
            postKey(keyCode, down: false, repeated: false)
        }
        for button in buttonsHeld.removeValue(forKey: viewer) ?? [] {
            postMouse(type: Self.mouseType(button, down: false), button: button)
        }
    }

    private func releaseEverything() {
        for viewer in Array(keysHeld.keys) + Array(buttonsHeld.keys) {
            releaseHeld(by: viewer)
        }
    }

    private func postKey(_ keyCode: CGKeyCode, down: Bool, repeated: Bool) {
        guard let event = CGEvent(keyboardEventSource: eventSource(), virtualKey: keyCode, keyDown: down) else { return }
        event.flags = modifierFlags()
        if repeated { event.setIntegerValueField(.keyboardEventAutorepeat, value: 1) }
        event.post(tap: .cghidEventTap)
    }

    private func postMouse(type: CGEventType, button: InputEvent.Button, clickCount: Int = 1) {
        guard let event = CGEvent(mouseEventSource: eventSource(), mouseType: type,
                                  mouseCursorPosition: location, mouseButton: Self.cgButton(button)) else { return }
        event.flags = modifierFlags()
        event.setIntegerValueField(.mouseEventClickState, value: Int64(clickCount))
        event.post(tap: .cghidEventTap)
    }

    private func eventSource() -> CGEventSource? {
        if source == nil {
            source = CGEventSource(stateID: .hidSystemState)
            // Don't make the Mac's own mouse and keyboard pause after each injected event.
            source?.localEventsSuppressionInterval = 0
        }
        return source
    }

    private func modifierFlags() -> CGEventFlags {
        var flags: CGEventFlags = capsLockOn ? .maskAlphaShift : []
        for keyCode in keysHeld.values.joined() {
            if let flag = KeyMap.modifierFlag(for: keyCode) { flags.insert(flag) }
        }
        return flags
    }

    private func draggingButton() -> InputEvent.Button? {
        let held = buttonsHeld.values.reduce(into: Set<InputEvent.Button>()) { $0.formUnion($1) }
        return [.left, .right, .middle].first { held.contains($0) }
    }

    private func dragType() -> CGEventType? {
        switch draggingButton() {
        case .left: return .leftMouseDragged
        case .right: return .rightMouseDragged
        case .middle: return .otherMouseDragged
        case nil: return nil
        }
    }

    private static func mouseType(_ button: InputEvent.Button, down: Bool) -> CGEventType {
        switch button {
        case .left: return down ? .leftMouseDown : .leftMouseUp
        case .right: return down ? .rightMouseDown : .rightMouseUp
        case .middle: return down ? .otherMouseDown : .otherMouseUp
        }
    }

    private static func cgButton(_ button: InputEvent.Button) -> CGMouseButton {
        switch button {
        case .left: return .left
        case .right: return .right
        case .middle: return .center
        }
    }

    private func locked<T>(_ body: () -> T) -> T {
        queue.sync(execute: body)
    }
}

/// Pure calculations for injecting input, kept separate so they can be unit-tested.
enum InputMath {
    /// A stream pixel position as a global point on the Mac, kept inside the display.
    static func globalPoint(streamX: Double, streamY: Double, displayBounds: CGRect, scale: CGFloat) -> CGPoint {
        let x = displayBounds.minX + CGFloat(streamX) / scale
        let y = displayBounds.minY + CGFloat(streamY) / scale
        return CGPoint(x: min(max(x, displayBounds.minX), displayBounds.maxX - 1),
                       y: min(max(y, displayBounds.minY), displayBounds.maxY - 1))
    }
}

/// macOS only treats clicks as double (or triple) clicks when the event says so: count
/// presses of the same button that come quickly, close together.
struct ClickCounter {
    private(set) var count = 0
    private var lastButton: InputEvent.Button?
    private var lastTime: TimeInterval = -.infinity
    private var lastLocation = CGPoint.zero

    static let maxDistance: CGFloat = 4

    mutating func press(_ button: InputEvent.Button, at location: CGPoint, time: TimeInterval,
                        interval: TimeInterval = NSEvent.doubleClickInterval) -> Int {
        let close = abs(location.x - lastLocation.x) <= Self.maxDistance
            && abs(location.y - lastLocation.y) <= Self.maxDistance
        count = (button == lastButton && time - lastTime <= interval && close) ? count + 1 : 1
        lastButton = button
        lastTime = time
        lastLocation = location
        return count
    }
}
