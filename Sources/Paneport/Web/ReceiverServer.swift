import Foundation
import Network

/// A tiny HTTP server for the PC side. It runs whenever the app does, so devices can pair
/// before streaming starts.
///
///     /                      the viewer page, which the PC saves once (browsers only decode video on local pages)
///     /receiver.js           the current script, which saved pages load each time they open
///     /receiver.sig          its signature for a paired device (?device=&nonce=)
///     /displays.json         the displays being streamed and their ports (empty when stopped)
///     /version               app and protocol versions, and whether a Windows receiver can be downloaded
///     /download/windows      the Windows receiver app, when this build includes it
///     /download/windows.sig  its signature for a paired device (?device=&nonce=)
///     /pair                  pairs a device with the code shown on the Mac (?name=&nonce=&proof=)
final class ReceiverServer {
    struct DisplayEntry: Encodable, Equatable {
        let name: String
        let port: Int
        let width: Int
        let height: Int
    }

    /// The /version response.
    struct VersionInfo: Codable, Equatable {
        struct Download: Codable, Equatable {
            let version: String
            let path: String
        }

        let appVersion: String
        let protocolVersion: Int
        let windowsReceiver: Download?

        enum CodingKeys: String, CodingKey {
            case appVersion = "app"
            case protocolVersion = "protocol"
            case windowsReceiver
        }

        static var current: VersionInfo {
            VersionInfo(
                appVersion: AppInfo.version,
                protocolVersion: WireProtocol.version,
                windowsReceiver: ReceiverAssets.windowsReceiver.map {
                    Download(version: $0.version, path: WindowsReceiverDownload.path)
                })
        }
    }

    let port: Int
    private let devices: DeviceRegistry
    private let queue = DispatchQueue(label: "\(AppInfo.bundleIdentifier).receiver-server")
    private var listener: NWListener?
    private var displaysJSON = Data("[]".utf8)   // confined to `queue`

    init(port: Int, devices: DeviceRegistry) {
        self.port = port
        self.devices = devices
    }

    /// The displays to list at /displays.json; empty while not streaming.
    func setDisplays(_ displays: [DisplayEntry]) {
        let json = (try? JSONEncoder().encode(displays)) ?? Data("[]".utf8)
        queue.async { self.displaysJSON = json }
    }

    func start() throws {
        guard AppSettings.portRange.contains(port), let nwPort = NWEndpoint.Port(rawValue: UInt16(port)) else {
            throw PaneportError.invalidPort(port)
        }
        let parameters = NWParameters.tcp
        parameters.allowLocalEndpointReuse = true
        let listener = try NWListener(using: parameters, on: nwPort)
        listener.newConnectionHandler = { [weak self] connection in self?.serve(connection) }
        listener.start(queue: queue)
        self.listener = listener
    }

    func stop() {
        listener?.cancel()
        listener = nil
    }

    // MARK: - Private

    /// Requests larger than this are answered as they are; ours are a few hundred bytes.
    private static let maxRequestSize = 64 * 1024

    private func serve(_ connection: NWConnection) {
        connection.start(queue: queue)
        receiveRequest(on: connection, received: Data())
    }

    /// Reads until the request head is complete, then answers. A request can arrive in
    /// several packets; answering early and closing while the rest is still unread makes
    /// TCP reset the connection, so the client never gets the response.
    private func receiveRequest(on connection: NWConnection, received: Data) {
        connection.receive(minimumIncompleteLength: 1, maximumLength: Self.maxRequestSize) {
            [weak self] data, _, isComplete, error in
            guard let self else {
                connection.cancel()
                return
            }
            var request = received
            if let data { request.append(data) }
            let keepReading = !Self.isCompleteRequestHead(request) && !isComplete && error == nil
                && request.count < Self.maxRequestSize
            if keepReading {
                self.receiveRequest(on: connection, received: request)
                return
            }
            let response = self.response(for: HTTPRequestHead(request))
            connection.send(content: response, completion: .contentProcessed { _ in connection.cancel() })
        }
    }

    /// Whether `data` holds a whole HTTP request head (it ends with a blank line).
    static func isCompleteRequestHead(_ data: Data) -> Bool {
        data.range(of: Data("\r\n\r\n".utf8)) != nil
    }

    private func response(for request: HTTPRequestHead) -> Data {
        switch request.path {
        case "/displays.json":
            return Self.httpResponse(body: displaysJSON, contentType: "application/json")
        case "/version":
            let body = (try? JSONEncoder().encode(VersionInfo.current)) ?? Data("{}".utf8)
            return Self.httpResponse(body: body, contentType: "application/json")
        case WindowsReceiverDownload.path:
            guard let download = ReceiverAssets.windowsReceiver else {
                return Self.httpResponse(status: "404 Not Found", body: Data("This build has no Windows receiver.".utf8),
                                         contentType: "text/plain; charset=utf-8")
            }
            return Self.httpResponse(
                body: download.data, contentType: "application/octet-stream",
                extraHeaders: ["Content-Disposition: attachment; filename=\"\(WindowsReceiverDownload.fileName)\""])
        case "/download/windows.sig":
            let exe = ReceiverAssets.windowsReceiver?.data ?? Data()
            return Self.signatureResponse(query: request.query, purpose: "paneport update", content: exe,
                                          devices: devices)
        case "/receiver.js":
            return Self.httpResponse(body: Data(ReceiverAssets.script.utf8),
                                     contentType: "text/javascript; charset=utf-8")
        case "/receiver.sig":
            return Self.signatureResponse(query: request.query, purpose: "paneport script",
                                          content: Data(ReceiverAssets.script.utf8), devices: devices)
        case "/pair":
            return Self.pairingResponse(query: request.query, devices: devices)
        default:
            let page = Self.renderPage(
                template: ReceiverAssets.pageTemplate,
                host: Self.pageHost(requestHost: request.host, port: port),
                displaysJSON: displaysJSON,
                script: ReceiverAssets.script)
            return Self.httpResponse(body: Data(page.utf8), contentType: "text/html; charset=utf-8")
        }
    }

    // MARK: - Pairing and signatures

    /// Pairs a device whose request proves it knows the code shown on the Mac. The answer
    /// carries the new device's id and its secret, sealed with the code-derived key.
    static func pairingResponse(query: [String: String], devices: DeviceRegistry) -> Data {
        guard let nonce = query["nonce"].flatMap({ Data(hex: $0) }), nonce.count == 16,
              let proof = query["proof"].flatMap({ Data(hex: $0) }), proof.count == 32
        else { return jsonResponse(status: "400 Bad Request", ["error": "bad-request"]) }

        switch devices.pair(name: query["name"] ?? "", nonce: nonce, proof: proof) {
        case .success(let pairing):
            Log.web.info("Paired \(pairing.device.name, privacy: .public)")
            return jsonResponse(["device": pairing.device.id,
                                 "sealNonce": pairing.sealNonce.hexString,
                                 "sealed": pairing.sealedSecret.hexString])
        case .failure(.wrongCode):
            return jsonResponse(status: "403 Forbidden", ["error": "wrong-code"])
        case .failure(.tooManyAttempts):
            return jsonResponse(status: "429 Too Many Requests", ["error": "too-many-attempts"])
        case .failure(.expired), .failure(.noCode):
            return jsonResponse(status: "410 Gone", ["error": "no-code"])
        }
    }

    /// Signs `content` for a paired device, so it can check the content came from this Mac.
    static func signatureResponse(query: [String: String], purpose: String, content: Data,
                                  devices: DeviceRegistry) -> Data {
        guard let device = query["device"], let secret = devices.secret(forDevice: device),
              let nonce = query["nonce"].flatMap({ Data(hex: $0) }), nonce.count == 16
        else { return jsonResponse(status: "403 Forbidden", ["error": "not-paired"]) }
        let signature = PaneportCrypto.signature(secret: secret, purpose: purpose, nonce: nonce, content: content)
        return jsonResponse(["signature": signature.hexString])
    }

    private static func jsonResponse(status: String = "200 OK", _ object: [String: String]) -> Data {
        let body = (try? JSONSerialization.data(withJSONObject: object, options: [.sortedKeys])) ?? Data("{}".utf8)
        return httpResponse(status: status, body: body, contentType: "application/json")
    }

    // MARK: - The page

    /// Fills the page template's placeholders: __HOST__, __DISPLAYS__ and __SCRIPT__.
    static func renderPage(template: String, host: String, displaysJSON: Data, script: String) -> String {
        // The display list goes inside a <script> tag, so "<" must not close it early.
        let displays = String(decoding: displaysJSON, as: UTF8.self)
            .replacingOccurrences(of: "<", with: "\\u003c")
        return template
            .replacingOccurrences(of: "__HOST__", with: host)
            .replacingOccurrences(of: "__DISPLAYS__", with: displays)
            .replacingOccurrences(of: "__SCRIPT__", with: script)
    }

    /// The address the page should talk back to: the host the browser used, with the port.
    /// Only characters valid in a host name survive, since it is placed into the page.
    static func pageHost(requestHost: String?, port: Int) -> String {
        let allowed = Set("abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789.-:[]")
        let host = (requestHost ?? "").filter { allowed.contains($0) }
        return host.contains(":") ? host : "\(host):\(port)"
    }

    static func httpResponse(status: String = "200 OK", body: Data, contentType: String,
                             extraHeaders: [String] = []) -> Data {
        var lines = [
            "HTTP/1.1 \(status)",
            "Content-Type: \(contentType)",
            "Content-Length: \(body.count)",
            "Access-Control-Allow-Origin: *",   // saved pages (file://) fetch from here
            "Cache-Control: no-store",
            "Connection: close",
        ]
        lines += extraHeaders
        return Data((lines.joined(separator: "\r\n") + "\r\n\r\n").utf8) + body
    }
}

/// The parts of an HTTP request the server needs.
struct HTTPRequestHead: Equatable {
    var path = "/"
    var host: String?
    /// The query string's parameters, decoded.
    var query: [String: String] = [:]

    init(_ data: Data?) {
        guard let data, let text = String(data: data, encoding: .utf8) else { return }
        let lines = text.split(whereSeparator: \.isNewline)
        if let requestLine = lines.first {
            let parts = requestLine.split(separator: " ")
            if parts.count > 1 {
                let target = parts[1].split(separator: "?", maxSplits: 1, omittingEmptySubsequences: false)
                path = String(target[0])
                if target.count > 1 { query = Self.parseQuery(target[1]) }
            }
        }
        for line in lines.dropFirst() where line.lowercased().hasPrefix("host:") {
            host = line.dropFirst(5).trimmingCharacters(in: .whitespaces)
        }
    }

    static func parseQuery(_ query: Substring) -> [String: String] {
        var result: [String: String] = [:]
        for pair in query.split(separator: "&") {
            let parts = pair.split(separator: "=", maxSplits: 1, omittingEmptySubsequences: false)
            let decode = { (part: Substring) -> String in
                String(part).replacingOccurrences(of: "+", with: " ").removingPercentEncoding ?? String(part)
            }
            result[decode(parts[0])] = parts.count > 1 ? decode(parts[1]) : ""
        }
        return result
    }
}
