import CoreGraphics
import XCTest
@testable import Paneport

final class InputTests: XCTestCase {
    func testParsesInputMessages() {
        XCTAssertEqual(InputEvent.parse("i:m,120.5,40"), .move(x: 120.5, y: 40))
        XCTAssertEqual(InputEvent.parse("i:b,1,1"), .button(.right, down: true))
        XCTAssertEqual(InputEvent.parse("i:b,0,0"), .button(.left, down: false))
        XCTAssertEqual(InputEvent.parse("i:w,0,-100"), .scroll(dx: 0, dy: -100))
        XCTAssertEqual(InputEvent.parse("i:w,0,99999"), .scroll(dx: 0, dy: InputEvent.maxScroll))
        XCTAssertEqual(InputEvent.parse("i:k,1,KeyA"), .key(code: "KeyA", state: .down))
        XCTAssertEqual(InputEvent.parse("i:k,2,ArrowUp"), .key(code: "ArrowUp", state: .repeated))
        XCTAssertEqual(InputEvent.parse("i:r"), .releaseAll)
        XCTAssertEqual(WireProtocol.parse(viewerMessage: "i:k,0,Enter"), .input(.key(code: "Enter", state: .up)))
    }

    func testRejectsMalformedInput() {
        for text in ["i:", "i:m,1", "i:m,nan,2", "i:m,inf,2", "i:b,3,1", "i:b,0,2", "i:k,1,", "i:k,5,KeyA",
                     "i:x,1,2", "i:r,1", "m:1,2"] {
            XCTAssertNil(InputEvent.parse(text), text)
        }
    }

    func testMapsKeysByPosition() {
        XCTAssertEqual(KeyMap.keyCode(for: "KeyA", ctrlActsAsCommand: false), 0x00)
        XCTAssertEqual(KeyMap.keyCode(for: "Digit1", ctrlActsAsCommand: false), 0x12)
        XCTAssertEqual(KeyMap.keyCode(for: "Enter", ctrlActsAsCommand: false), 0x24)
        XCTAssertEqual(KeyMap.keyCode(for: "ArrowLeft", ctrlActsAsCommand: false), 0x7B)
        XCTAssertNil(KeyMap.keyCode(for: "NotAKey", ctrlActsAsCommand: false))
    }

    func testCtrlCanActAsCommand() {
        XCTAssertEqual(KeyMap.keyCode(for: "ControlLeft", ctrlActsAsCommand: false), 0x3B)
        XCTAssertEqual(KeyMap.keyCode(for: "MetaLeft", ctrlActsAsCommand: false), 0x37)
        XCTAssertEqual(KeyMap.keyCode(for: "ControlLeft", ctrlActsAsCommand: true), 0x37)
        XCTAssertEqual(KeyMap.keyCode(for: "MetaLeft", ctrlActsAsCommand: true), 0x3B)
        XCTAssertEqual(KeyMap.modifierFlag(for: 0x37), .maskCommand)
        XCTAssertEqual(KeyMap.modifierFlag(for: 0x3C), .maskShift)
        XCTAssertNil(KeyMap.modifierFlag(for: 0x00))
    }

    func testStreamPixelsBecomeGlobalPoints() {
        let bounds = CGRect(x: 1920, y: 0, width: 1280, height: 720)   // a Retina display: 2 px per point
        XCTAssertEqual(InputMath.globalPoint(streamX: 200, streamY: 100, displayBounds: bounds, scale: 2),
                       CGPoint(x: 2020, y: 50))
        XCTAssertEqual(InputMath.globalPoint(streamX: 99999, streamY: -5, displayBounds: bounds, scale: 2),
                       CGPoint(x: 3199, y: 0), "kept on the display")
    }

    func testCountsDoubleClicks() {
        var clicks = ClickCounter()
        XCTAssertEqual(clicks.press(.left, at: .zero, time: 0, interval: 0.5), 1)
        XCTAssertEqual(clicks.press(.left, at: CGPoint(x: 2, y: 1), time: 0.3, interval: 0.5), 2)
        XCTAssertEqual(clicks.press(.left, at: CGPoint(x: 2, y: 1), time: 0.6, interval: 0.5), 3)
        XCTAssertEqual(clicks.press(.left, at: CGPoint(x: 2, y: 1), time: 2, interval: 0.5), 1, "too slow")
        XCTAssertEqual(clicks.press(.right, at: CGPoint(x: 2, y: 1), time: 2.1, interval: 0.5), 1, "other button")
        XCTAssertEqual(clicks.press(.right, at: CGPoint(x: 50, y: 1), time: 2.2, interval: 0.5), 1, "moved away")
    }

    func testOptionsMessage() {
        XCTAssertEqual(WireProtocol.options(control: true), "o:{\"control\":true}")
        XCTAssertEqual(WireProtocol.options(control: false), "o:{\"control\":false}")
    }
}
