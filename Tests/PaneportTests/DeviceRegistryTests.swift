import CryptoKit
import XCTest
@testable import Paneport

final class DeviceRegistryTests: XCTestCase {
    private let now = Date(timeIntervalSince1970: 1_800_000_000)

    /// What a viewer sends to pair: a nonce and the proof that it knows `code`.
    private func request(code: String) -> (nonce: Data, proof: Data) {
        let nonce = PaneportCrypto.randomBytes(16)
        return (nonce, PaneportCrypto.pairProof(key: PaneportCrypto.pairKey(code: code), nonce: nonce))
    }

    func testPairsWithTheRightCodeAndTheViewerCanOpenItsSecret() throws {
        let registry = DeviceRegistry(store: MemorySecretStore())
        let code = registry.startPairing(now: now).code
        let typed = code.lowercased().replacingOccurrences(of: "-", with: " ")
        let (nonce, proof) = request(code: typed)

        let pairing = try registry.pair(name: "  Office PC  ", nonce: nonce, proof: proof, now: now).get()
        XCTAssertEqual(pairing.device.name, "Office PC")
        XCTAssertEqual(registry.all.map(\.id), [pairing.device.id])
        XCTAssertNil(registry.currentCode(now: now), "a code works once")

        // The viewer opens the sealed secret with the key from the code it typed.
        let box = try AES.GCM.SealedBox(nonce: AES.GCM.Nonce(data: pairing.sealNonce),
                                        ciphertext: pairing.sealedSecret.dropLast(16),
                                        tag: pairing.sealedSecret.suffix(16))
        let secret = try AES.GCM.open(box, using: PaneportCrypto.pairKey(code: typed),
                                      authenticating: Data(pairing.device.id.utf8))
        XCTAssertEqual(secret, registry.secret(forDevice: pairing.device.id))
    }

    func testRefusesWrongCodesAndGivesUpAfterTooMany() {
        let registry = DeviceRegistry(store: MemorySecretStore())
        registry.startPairing(now: now)
        for _ in 1..<DeviceRegistry.maxFailedAttempts {
            let (nonce, proof) = request(code: "0000-0000-0000-0000")
            XCTAssertEqual(registry.pair(name: "x", nonce: nonce, proof: proof, now: now).failure, .wrongCode)
        }
        let (nonce, proof) = request(code: "0000-0000-0000-0000")
        XCTAssertEqual(registry.pair(name: "x", nonce: nonce, proof: proof, now: now).failure, .tooManyAttempts)
        XCTAssertNil(registry.currentCode(now: now))
        XCTAssertTrue(registry.all.isEmpty)
    }

    func testCodesExpire() {
        let registry = DeviceRegistry(store: MemorySecretStore())
        let code = registry.startPairing(now: now).code
        let later = now + DeviceRegistry.codeLifetime + 1
        XCTAssertNil(registry.currentCode(now: later))
        let (nonce, proof) = request(code: code)
        XCTAssertEqual(registry.pair(name: "x", nonce: nonce, proof: proof, now: later).failure, .expired)
    }

    func testNoCodeMeansNoPairing() {
        let registry = DeviceRegistry(store: MemorySecretStore())
        let (nonce, proof) = request(code: "anything")
        XCTAssertEqual(registry.pair(name: "x", nonce: nonce, proof: proof, now: now).failure, .noCode)
    }

    func testDevicesPersistAndCanBeRemoved() throws {
        let store = MemorySecretStore()
        let registry = DeviceRegistry(store: store)
        let code = registry.startPairing(now: now).code
        let (nonce, proof) = request(code: code)
        let device = try registry.pair(name: "PC", nonce: nonce, proof: proof, now: now).get().device

        let reloaded = DeviceRegistry(store: store)
        XCTAssertEqual(reloaded.all, [device])
        reloaded.markSeen(device.id, now: now + 60)
        XCTAssertEqual(DeviceRegistry(store: store).all.first?.lastSeen, now + 60)

        reloaded.remove(device.id)
        XCTAssertNil(reloaded.secret(forDevice: device.id))
        XCTAssertTrue(DeviceRegistry(store: store).all.isEmpty)
    }

    func testPairingEndpoint() throws {
        let registry = DeviceRegistry(store: MemorySecretStore())
        let code = registry.startPairing().code
        let (nonce, proof) = request(code: code)
        let response = ReceiverServer.pairingResponse(
            query: ["name": "PC", "nonce": nonce.hexString, "proof": proof.hexString], devices: registry)
        let text = String(decoding: response, as: UTF8.self)
        XCTAssertTrue(text.hasPrefix("HTTP/1.1 200 OK"), text)
        XCTAssertTrue(text.contains("\"device\":\"\(registry.all[0].id)\""))

        let wrong = ReceiverServer.pairingResponse(
            query: ["name": "PC", "nonce": nonce.hexString, "proof": proof.hexString], devices: registry)
        XCTAssertTrue(String(decoding: wrong, as: UTF8.self).hasPrefix("HTTP/1.1 410"), "the code was used up")

        let malformed = ReceiverServer.pairingResponse(query: ["nonce": "zz"], devices: registry)
        XCTAssertTrue(String(decoding: malformed, as: UTF8.self).hasPrefix("HTTP/1.1 400"))
    }

    func testSignatureEndpointOnlyServesPairedDevices() throws {
        let registry = DeviceRegistry(store: MemorySecretStore())
        let code = registry.startPairing().code
        let (nonce, proof) = request(code: code)
        let device = try registry.pair(name: "PC", nonce: nonce, proof: proof).get().device

        let query = ["device": device.id, "nonce": nonce.hexString]
        let signed = ReceiverServer.signatureResponse(query: query, purpose: "paneport script",
                                                      content: Data("run()".utf8), devices: registry)
        let expected = PaneportCrypto.signature(secret: device.secret, purpose: "paneport script", nonce: nonce,
                                                content: Data("run()".utf8))
        XCTAssertTrue(String(decoding: signed, as: UTF8.self).contains(expected.hexString))

        let stranger = ReceiverServer.signatureResponse(query: ["device": "nope", "nonce": nonce.hexString],
                                                        purpose: "paneport script", content: Data(), devices: registry)
        XCTAssertTrue(String(decoding: stranger, as: UTF8.self).hasPrefix("HTTP/1.1 403"))
    }
}

private extension Result {
    var failure: Failure? {
        if case .failure(let error) = self { return error }
        return nil
    }
}
