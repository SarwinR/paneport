import Foundation
import Network

/// WebSocket server for the viewers of one display.
///
/// A new viewer only gets plain-text handshake messages until it is `authenticate`d; after
/// that, everything to and from it goes through its own `SecureChannel`, and only then does
/// it receive video and pointer updates.
///
/// Everything, callbacks included, runs on the queue passed to `init`.
final class ViewerServer {
    final class Viewer {
        fileprivate let connection: NWConnection
        /// Frames handed to the network but not yet sent.
        fileprivate var framesInFlight = 0
        /// Delta frames are useless until the viewer has the keyframe they build on.
        fileprivate var waitingForKeyframe = true
        fileprivate var channel: SecureChannel?

        /// Identifies the viewer to the input injector.
        let id = UUID().uuidString
        /// The challenge sent in this viewer's hello.
        var challenge = Data()
        /// The paired device this viewer proved to be; nil until then.
        fileprivate(set) var deviceID: String?

        var isAuthenticated: Bool { channel != nil }

        fileprivate init(_ connection: NWConnection) {
            self.connection = connection
        }
    }

    enum Message {
        /// Plain text from a viewer that hasn't authenticated yet.
        case handshake(String)
        /// A decrypted message from an authenticated viewer.
        case secure(PaneportCrypto.Kind, Data)
    }

    struct BroadcastResult {
        var deliveredToAny = false
        /// A viewer fell behind and skipped ahead; the next frame should be a keyframe.
        var keyframeNeeded = false
    }

    /// A viewer with more frames than this still queued is falling behind. It skips to
    /// the next keyframe instead of building up delay.
    static let maxFramesInFlight = 4

    var onViewerJoined: ((Viewer) -> Void)?
    var onViewerLeft: ((Viewer) -> Void)?
    var onViewerCountChanged: ((Int) -> Void)?
    var onMessage: ((Message, Viewer) -> Void)?

    /// Viewers that have authenticated, which are the ones that receive video.
    var viewerCount: Int { viewers.filter(\.isAuthenticated).count }

    private let port: Int
    private let queue: DispatchQueue
    private var listener: NWListener?
    private var viewers: [Viewer] = []

    init(port: Int, queue: DispatchQueue) {
        self.port = port
        self.queue = queue
    }

    func start() throws {
        guard AppSettings.portRange.contains(port), let nwPort = NWEndpoint.Port(rawValue: UInt16(port)) else {
            throw PaneportError.invalidPort(port)
        }
        let listener = try NWListener(using: Self.parameters(), on: nwPort)
        listener.newConnectionHandler = { [weak self] connection in self?.accept(connection) }
        listener.start(queue: queue)
        self.listener = listener
    }

    func stop() {
        listener?.cancel()
        listener = nil
        for viewer in viewers {
            viewer.connection.stateUpdateHandler = nil
            viewer.connection.cancel()
        }
        viewers.removeAll()
    }

    /// Switches a viewer to its encrypted channel; from now on it receives video and pointer.
    func authenticate(_ viewer: Viewer, deviceID: String, channel: SecureChannel) {
        viewer.deviceID = deviceID
        viewer.channel = channel
        onViewerCountChanged?(viewerCount)
    }

    /// Closes the connections of a device that was unpaired.
    func disconnect(deviceID: String) {
        for viewer in viewers where viewer.deviceID == deviceID {
            close(viewer)
        }
    }

    func close(_ viewer: Viewer) {
        viewer.connection.cancel()
    }

    /// Only for the hello; everything else goes through `send(text:to:)`.
    func sendHandshake(_ text: String, to viewer: Viewer) {
        send(Data(text.utf8), opcode: .text, to: viewer)
    }

    /// Sends a plain-text refusal, then closes the connection once it's out.
    func refuse(_ viewer: Viewer, with text: String) {
        send(Data(text.utf8), opcode: .text, to: viewer) { viewer.connection.cancel() }
    }

    func send(text: String, to viewer: Viewer) {
        sendSecure(.text, Data(text.utf8), to: viewer)
    }

    func broadcast(text: String) {
        for viewer in viewers where viewer.isAuthenticated {
            send(text: text, to: viewer)
        }
    }

    func broadcast(frame: Data, isKeyframe: Bool) -> BroadcastResult {
        var result = BroadcastResult()
        for viewer in viewers where viewer.isAuthenticated {
            if viewer.waitingForKeyframe && !isKeyframe { continue }
            if viewer.framesInFlight > Self.maxFramesInFlight {
                viewer.waitingForKeyframe = true
                result.keyframeNeeded = true
                continue
            }
            viewer.waitingForKeyframe = false
            viewer.framesInFlight += 1
            result.deliveredToAny = true
            // Completions run on `queue`, the connection's queue.
            sendSecure(.frame, frame, to: viewer) { viewer.framesInFlight -= 1 }
        }
        return result
    }

    // MARK: - Private

    private func accept(_ connection: NWConnection) {
        let viewer = Viewer(connection)
        connection.stateUpdateHandler = { [weak self] state in
            guard let self else { return }
            switch state {
            case .ready:
                self.viewers.append(viewer)
                self.onViewerJoined?(viewer)
                self.receive(from: viewer)
            case .failed, .cancelled:
                self.remove(viewer)
            default:
                break
            }
        }
        connection.start(queue: queue)
    }

    private func remove(_ viewer: Viewer) {
        viewer.connection.stateUpdateHandler = nil   // breaks the handler → viewer → connection cycle
        guard let index = viewers.firstIndex(where: { $0 === viewer }) else { return }
        viewers.remove(at: index)
        onViewerLeft?(viewer)
        onViewerCountChanged?(viewerCount)
    }

    private func receive(from viewer: Viewer) {
        viewer.connection.receiveMessage { [weak self] data, context, _, error in
            guard let self else { return }
            if error != nil || (data == nil && context == nil) {
                viewer.connection.cancel()
                return
            }
            let opcode = (context?.protocolMetadata(definition: NWProtocolWebSocket.definition)
                as? NWProtocolWebSocket.Metadata)?.opcode
            if opcode == .close {
                viewer.connection.cancel()
                return
            }
            if let data, !self.deliver(data, opcode: opcode, from: viewer) {
                viewer.connection.cancel()
                return
            }
            self.receive(from: viewer)
        }
    }

    /// Returns false when the message breaks the protocol and the connection should close.
    private func deliver(_ data: Data, opcode: NWProtocolWebSocket.Opcode?, from viewer: Viewer) -> Bool {
        guard let channel = viewer.channel else {
            // Before authentication only plain-text handshake messages are allowed.
            guard opcode == .text else { return false }
            onMessage?(.handshake(String(decoding: data, as: UTF8.self)), viewer)
            return true
        }
        guard opcode == .binary, let opened = try? channel.open(data) else { return false }
        onMessage?(.secure(opened.kind, opened.payload), viewer)
        return true
    }

    private func sendSecure(_ kind: PaneportCrypto.Kind, _ payload: Data, to viewer: Viewer,
                            completion: (() -> Void)? = nil) {
        guard let channel = viewer.channel, let sealed = try? channel.seal(kind: kind, payload: payload) else {
            completion?()
            return
        }
        send(sealed, opcode: .binary, to: viewer, completion: completion)
    }

    private func send(_ data: Data, opcode: NWProtocolWebSocket.Opcode, to viewer: Viewer,
                      completion: (() -> Void)? = nil) {
        let metadata = NWProtocolWebSocket.Metadata(opcode: opcode)
        let context = NWConnection.ContentContext(identifier: "message", metadata: [metadata])
        viewer.connection.send(content: data, contentContext: context, isComplete: true,
                               completion: .contentProcessed { _ in completion?() })
    }

    private static func parameters() -> NWParameters {
        let tcp = NWProtocolTCP.Options()
        tcp.noDelay = true   // send small messages (pointer, pings) immediately
        let parameters = NWParameters(tls: nil, tcp: tcp)
        parameters.allowLocalEndpointReuse = true
        let webSocket = NWProtocolWebSocket.Options()
        webSocket.autoReplyPing = true
        webSocket.maximumMessageSize = 16 * 1024 * 1024
        parameters.defaultProtocolStack.applicationProtocols.insert(webSocket, at: 0)
        return parameters
    }
}
