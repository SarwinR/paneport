import CryptoKit
import Foundation
import Security

/// A viewer (a PC's Windows app or browser) allowed to connect.
struct PairedDevice: Codable, Identifiable, Equatable {
    let id: String
    var name: String
    /// Shared with the device at pairing; proves its identity and keys its connections.
    let secret: Data
    let pairedAt: Date
    var lastSeen: Date?
}

/// Paired devices and the current pairing code.
///
/// Thread-safe: the web server pairs devices, streamers check connections and the UI lists
/// and removes devices, each on its own queue.
final class DeviceRegistry {
    struct PairingCode: Equatable {
        let code: String
        let expires: Date
    }

    enum PairingError: Error, Equatable {
        /// No code is being shown on the Mac.
        case noCode
        case expired
        case wrongCode
        /// Too many wrong attempts; the code was cancelled.
        case tooManyAttempts
    }

    /// The result of a successful pairing: the new device and what to send back to it.
    struct Pairing {
        let device: PairedDevice
        let sealNonce: Data
        let sealedSecret: Data
    }

    static let codeLifetime: TimeInterval = 10 * 60
    static let maxFailedAttempts = 5

    /// Called after any change, on whichever queue made it.
    var onChange: (() -> Void)?

    private let lock = NSLock()
    private let store: SecretStore
    private var devices: [PairedDevice]
    private var pairingCode: PairingCode?
    private var failedAttempts = 0

    init(store: SecretStore) {
        self.store = store
        self.devices = store.load().flatMap { try? JSONDecoder().decode([PairedDevice].self, from: $0) } ?? []
    }

    var all: [PairedDevice] {
        locked { devices }
    }

    /// The code being shown, unless it has expired.
    func currentCode(now: Date = Date()) -> PairingCode? {
        locked {
            guard let pairingCode, pairingCode.expires > now else { return nil }
            return pairingCode
        }
    }

    /// Shows a new one-time code, replacing any previous one.
    @discardableResult
    func startPairing(now: Date = Date()) -> PairingCode {
        let code = PairingCode(code: PaneportCrypto.newPairingCode(), expires: now + Self.codeLifetime)
        locked {
            pairingCode = code
            failedAttempts = 0
        }
        onChange?()
        return code
    }

    func cancelPairing() {
        locked { pairingCode = nil }
        onChange?()
    }

    /// Checks a viewer's pairing request against the code on screen. On success the code is
    /// used up and a new device is saved; its secret is sealed with the pairing key.
    func pair(name: String, nonce: Data, proof: Data, now: Date = Date()) -> Result<Pairing, PairingError> {
        let result: Result<Pairing, PairingError> = locked {
            guard let code = pairingCode else { return .failure(.noCode) }
            guard code.expires > now else {
                pairingCode = nil
                return .failure(.expired)
            }
            let key = PaneportCrypto.pairKey(code: code.code)
            guard PaneportCrypto.isValidPairProof(proof, key: key, nonce: nonce) else {
                failedAttempts += 1
                if failedAttempts >= Self.maxFailedAttempts {
                    pairingCode = nil
                    return .failure(.tooManyAttempts)
                }
                return .failure(.wrongCode)
            }

            let device = PairedDevice(
                id: PaneportCrypto.randomBytes(16).hexString,
                name: Self.cleanName(name),
                secret: PaneportCrypto.randomBytes(32),
                pairedAt: now,
                lastSeen: nil)
            let sealNonce = PaneportCrypto.randomBytes(12)
            guard let sealed = try? PaneportCrypto.sealSecret(device.secret, key: key, nonce: sealNonce,
                                                               deviceID: device.id) else {
                return .failure(.wrongCode)
            }
            devices.append(device)
            pairingCode = nil
            save()
            return .success(Pairing(device: device, sealNonce: sealNonce, sealedSecret: sealed))
        }
        onChange?()
        return result
    }

    func secret(forDevice id: String) -> Data? {
        locked { devices.first { $0.id == id }?.secret }
    }

    func markSeen(_ id: String, now: Date = Date()) {
        locked {
            guard let index = devices.firstIndex(where: { $0.id == id }) else { return }
            devices[index].lastSeen = now
            save()
        }
        onChange?()
    }

    func remove(_ id: String) {
        locked {
            devices.removeAll { $0.id == id }
            save()
        }
        onChange?()
    }

    /// Runs `body` with the lock held. (NSLock.withLock needs macOS 14.)
    private func locked<T>(_ body: () throws -> T) rethrows -> T {
        lock.lock()
        defer { lock.unlock() }
        return try body()
    }

    /// Call with the lock held.
    private func save() {
        if let data = try? JSONEncoder().encode(devices) {
            store.save(data)
        }
    }

    private static func cleanName(_ name: String) -> String {
        let trimmed = String(name.trimmingCharacters(in: .whitespacesAndNewlines).prefix(60))
        return trimmed.isEmpty ? "Unnamed device" : trimmed
    }
}

/// Where the paired devices (and their secrets) are kept.
protocol SecretStore {
    func load() -> Data?
    func save(_ data: Data)
}

/// The login keychain, readable only by this app on this Mac.
struct KeychainSecretStore: SecretStore {
    var service = AppInfo.bundleIdentifier
    var account = "paired-devices"

    private var query: [String: Any] {
        [kSecClass as String: kSecClassGenericPassword,
         kSecAttrService as String: service,
         kSecAttrAccount as String: account]
    }

    func load() -> Data? {
        var search = query
        search[kSecReturnData as String] = true
        search[kSecMatchLimit as String] = kSecMatchLimitOne
        var result: CFTypeRef?
        guard SecItemCopyMatching(search as CFDictionary, &result) == errSecSuccess else { return nil }
        return result as? Data
    }

    func save(_ data: Data) {
        let status = SecItemUpdate(query as CFDictionary, [kSecValueData as String: data] as CFDictionary)
        guard status == errSecItemNotFound else {
            if status != errSecSuccess { Log.engine.error("Couldn't update paired devices in the keychain: \(status)") }
            return
        }
        var item = query
        item[kSecValueData as String] = data
        item[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        let added = SecItemAdd(item as CFDictionary, nil)
        if added != errSecSuccess { Log.engine.error("Couldn't save paired devices to the keychain: \(added)") }
    }
}

/// In memory only, for tests.
final class MemorySecretStore: SecretStore {
    private var data: Data?

    init(_ data: Data? = nil) {
        self.data = data
    }

    func load() -> Data? { data }
    func save(_ data: Data) { self.data = data }
}
