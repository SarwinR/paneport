import Foundation

extension Data {
    /// Lowercase hexadecimal, as used throughout the wire protocol.
    var hexString: String {
        map { String(format: "%02x", $0) }.joined()
    }

    /// Parses hexadecimal text; nil if it isn't valid.
    init?(hex: String) {
        guard hex.count % 2 == 0 else { return nil }
        var bytes = [UInt8]()
        bytes.reserveCapacity(hex.count / 2)
        var index = hex.startIndex
        while index < hex.endIndex {
            let next = hex.index(index, offsetBy: 2)
            guard let byte = UInt8(hex[index..<next], radix: 16) else { return nil }
            bytes.append(byte)
            index = next
        }
        self.init(bytes)
    }
}
