import CryptoKit
import XCTest
@testable import Paneport

/// The Mac's security code must reproduce Tests/vectors/crypto.json exactly, like the browser
/// page and the Windows app do, so all three agree on every byte.
final class CryptoVectorTests: XCTestCase {
    private var vectors: [String: Any] = [:]

    override func setUpWithError() throws {
        let url = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent().deletingLastPathComponent()
            .appendingPathComponent("vectors/crypto.json")
        vectors = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
    }

    private func section(_ name: String) throws -> [String: Any] {
        try XCTUnwrap(vectors[name] as? [String: Any])
    }

    private func hex(_ value: Any?) throws -> Data {
        try XCTUnwrap((value as? String).flatMap { Data(hex: $0) })
    }

    func testNormalizesCodesAsTyped() throws {
        let v = try section("pairing")
        XCTAssertEqual(PaneportCrypto.normalizeCode(v["code"] as! String), v["normalizedCode"] as? String)
        XCTAssertEqual(PaneportCrypto.normalizeCode(v["typedCode"] as! String), v["normalizedCode"] as? String)
        XCTAssertEqual(PaneportCrypto.normalizeCode("ilo-0"), "1100")
    }

    func testNewCodesAreWellFormed() {
        let code = PaneportCrypto.newPairingCode()
        XCTAssertEqual(code.count, 19)
        XCTAssertEqual(PaneportCrypto.normalizeCode(code).count, PaneportCrypto.codeLength)
        XCTAssertNotEqual(code, PaneportCrypto.newPairingCode())
    }

    func testPairing() throws {
        let v = try section("pairing")
        let key = PaneportCrypto.pairKey(code: v["typedCode"] as! String)
        XCTAssertEqual(PaneportCrypto.keyData(key), try hex(v["pairKey"]))

        let nonce = try hex(v["nonce"])
        let proof = PaneportCrypto.pairProof(key: key, nonce: nonce)
        XCTAssertEqual(proof, try hex(v["proof"]))
        XCTAssertTrue(PaneportCrypto.isValidPairProof(proof, key: key, nonce: nonce))
        XCTAssertFalse(PaneportCrypto.isValidPairProof(proof, key: PaneportCrypto.pairKey(code: "0000"), nonce: nonce))

        let sealed = try PaneportCrypto.sealSecret(try hex(v["deviceSecret"]), key: key, nonce: try hex(v["sealNonce"]),
                                                   deviceID: v["deviceId"] as! String)
        XCTAssertEqual(sealed, try hex(v["sealed"]))
    }

    func testSessionProofAndKeys() throws {
        let v = try section("session")
        let (secret, challenge, nonce) = (try hex(v["deviceSecret"]), try hex(v["challenge"]), try hex(v["nonce"]))
        let proof = PaneportCrypto.authProof(secret: secret, challenge: challenge, nonce: nonce)
        XCTAssertEqual(proof, try hex(v["proof"]))
        XCTAssertTrue(PaneportCrypto.isValidAuthProof(proof, secret: secret, challenge: challenge, nonce: nonce))
        XCTAssertFalse(PaneportCrypto.isValidAuthProof(proof, secret: secret, challenge: nonce, nonce: challenge))

        let keys = PaneportCrypto.sessionKeys(secret: secret, challenge: challenge, nonce: nonce)
        XCTAssertEqual(PaneportCrypto.keyData(keys.macToViewer), try hex(v["macToViewerKey"]))
        XCTAssertEqual(PaneportCrypto.keyData(keys.viewerToMac), try hex(v["viewerToMacKey"]))
    }

    private func macChannel() throws -> SecureChannel {
        let v = try section("session")
        let keys = PaneportCrypto.sessionKeys(secret: try hex(v["deviceSecret"]), challenge: try hex(v["challenge"]),
                                              nonce: try hex(v["nonce"]))
        return SecureChannel.mac(keys: keys)
    }

    func testMessagesMatchTheSharedData() throws {
        let messages = try XCTUnwrap(vectors["messages"] as? [[String: Any]])
        let mac = try macChannel()
        for message in messages {
            let kind = try XCTUnwrap(PaneportCrypto.Kind(rawValue: UInt8(message["kind"] as! Int)))
            if message["direction"] as? String == "macToViewer" {
                XCTAssertEqual(try mac.seal(kind: kind, payload: try hex(message["payload"])), try hex(message["sealed"]),
                               message["description"] as? String ?? "")
            } else {
                let opened = try mac.open(try hex(message["sealed"]))
                XCTAssertEqual(opened.kind, kind)
                XCTAssertEqual(opened.payload, try hex(message["payload"]))
            }
        }
    }

    func testRejectsTamperedAndReplayedMessages() throws {
        let messages = try XCTUnwrap(vectors["messages"] as? [[String: Any]])
        let fromViewer = try XCTUnwrap(messages.first { $0["direction"] as? String == "viewerToMac" })
        let sealed = try hex(fromViewer["sealed"])

        var tampered = sealed
        tampered[tampered.count - 1] ^= 1
        XCTAssertThrowsError(try macChannel().open(tampered))

        let channel = try macChannel()
        _ = try channel.open(sealed)
        XCTAssertThrowsError(try channel.open(sealed)) { error in
            XCTAssertEqual(error as? SecureChannel.Failure, .outOfOrder)
        }
    }

    func testSignatures() throws {
        let v = try section("signatures")
        let (secret, nonce, content) = (try hex(v["deviceSecret"]), try hex(v["nonce"]), try hex(v["content"]))
        XCTAssertEqual(PaneportCrypto.signature(secret: secret, purpose: "paneport script", nonce: nonce, content: content),
                       try hex(v["script"]))
        XCTAssertEqual(PaneportCrypto.signature(secret: secret, purpose: "paneport update", nonce: nonce, content: content),
                       try hex(v["update"]))
    }

    func testHexRoundTrip() {
        XCTAssertEqual(Data([0, 1, 0xab, 0xff]).hexString, "0001abff")
        XCTAssertEqual(Data(hex: "0001ABff"), Data([0, 1, 0xab, 0xff]))
        XCTAssertNil(Data(hex: "abc"))
        XCTAssertNil(Data(hex: "zz"))
    }
}
