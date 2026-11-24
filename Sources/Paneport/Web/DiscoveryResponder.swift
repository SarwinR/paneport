import Darwin
import Foundation
import SystemConfiguration

/// Lets the Windows app find this Mac without typing its address: it broadcasts "paneport?"
/// on UDP port 47810, and this answers "paneport!<web port>\n<app version>\n<Mac name>".
///
/// Plain BSD sockets on a background thread, since those reliably receive broadcasts.
final class DiscoveryResponder: @unchecked Sendable {
    static let port: UInt16 = 47810
    static let request = Data("paneport?".utf8)

    private let lock = NSLock()
    private var webPort: Int
    private var stopped = false
    private let name: String

    init(webPort: Int) {
        self.webPort = webPort
        self.name = (SCDynamicStoreCopyComputerName(nil, nil) as String?) ?? "Mac"
    }

    /// The answer to a search, for the web server on `webPort`.
    static func reply(webPort: Int, appVersion: String, name: String) -> Data {
        let oneLine = { (text: String) in text.replacingOccurrences(of: "\n", with: " ") }
        return Data("paneport!\(webPort)\n\(oneLine(appVersion))\n\(oneLine(name))".utf8)
    }

    func setWebPort(_ port: Int) {
        lock.lock()
        webPort = port
        lock.unlock()
    }

    func start() throws {
        let fd = socket(AF_INET, SOCK_DGRAM, IPPROTO_UDP)
        guard fd >= 0 else { throw Failure(message: "no socket (\(errno))") }
        var yes: Int32 = 1
        let size = socklen_t(MemoryLayout<Int32>.size)
        setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &yes, size)
        setsockopt(fd, SOL_SOCKET, SO_REUSEPORT, &yes, size)
        // Wake up every second to notice `stop()`.
        var timeout = timeval(tv_sec: 1, tv_usec: 0)
        setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size))

        var address = sockaddr_in()
        address.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        address.sin_family = sa_family_t(AF_INET)
        address.sin_port = Self.port.bigEndian
        address.sin_addr = in_addr(s_addr: INADDR_ANY)
        let bound = withUnsafePointer(to: &address) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                bind(fd, $0, socklen_t(MemoryLayout<sockaddr_in>.size))
            }
        }
        guard bound == 0 else {
            let code = errno
            close(fd)
            throw Failure(message: "port \(Self.port) is busy (\(code))")
        }

        let thread = Thread { [self] in serve(fd) }
        thread.name = "Paneport discovery"
        thread.start()
    }

    func stop() {
        lock.lock()
        stopped = true
        lock.unlock()
    }

    struct Failure: LocalizedError {
        let message: String
        var errorDescription: String? { message }
    }

    private var isStopped: Bool {
        lock.lock()
        defer { lock.unlock() }
        return stopped
    }

    private var currentWebPort: Int {
        lock.lock()
        defer { lock.unlock() }
        return webPort
    }

    private func serve(_ fd: Int32) {
        defer { close(fd) }
        var buffer = [UInt8](repeating: 0, count: 64)
        while !isStopped {
            var from = sockaddr_storage()
            var fromLength = socklen_t(MemoryLayout<sockaddr_storage>.size)
            let count = buffer.withUnsafeMutableBytes { bytes in
                withUnsafeMutablePointer(to: &from) {
                    $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                        recvfrom(fd, bytes.baseAddress, bytes.count, 0, $0, &fromLength)
                    }
                }
            }
            guard count > 0, Data(buffer[0..<count]) == Self.request else { continue }
            let reply = Self.reply(webPort: currentWebPort, appVersion: AppInfo.version, name: name)
            _ = reply.withUnsafeBytes { bytes in
                withUnsafePointer(to: &from) {
                    $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                        sendto(fd, bytes.baseAddress, bytes.count, 0, $0, fromLength)
                    }
                }
            }
        }
    }
}
