import Foundation

struct ByteCursor {
    private(set) var data: Data
    private(set) var offset = 0

    var remaining: Int { data.count - offset }

    mutating func read(_ count: Int) throws -> Data {
        guard count >= 0, remaining >= count else { throw RFBError.truncatedMessage }
        defer { offset += count }
        return data.subdata(in: offset..<(offset + count))
    }

    mutating func u8() throws -> UInt8 { try read(1)[0] }
    mutating func u16() throws -> UInt16 {
        let b = try read(2); return (UInt16(b[0]) << 8) | UInt16(b[1])
    }
    mutating func u32() throws -> UInt32 {
        let b = try read(4)
        return (UInt32(b[0]) << 24) | (UInt32(b[1]) << 16) | (UInt32(b[2]) << 8) | UInt32(b[3])
    }
    mutating func i32() throws -> Int32 { Int32(bitPattern: try u32()) }
}
extension Data {
    mutating func appendBE<T: FixedWidthInteger>(_ value: T) {
        var big = value.bigEndian
        Swift.withUnsafeBytes(of: &big) { append(contentsOf: $0) }
    }
}
