import XCTest
@testable import Paneport

final class DiscoveryTests: XCTestCase {
    /// The Windows app (windows/src/discovery.rs) reads exactly this layout.
    func testReplyLayout() {
        let reply = DiscoveryResponder.reply(webPort: 8080, appVersion: "0.4.0", name: "Sarwin's\nMac")
        XCTAssertEqual(String(decoding: reply, as: UTF8.self), "paneport!8080\n0.4.0\nSarwin's Mac")
    }
}
