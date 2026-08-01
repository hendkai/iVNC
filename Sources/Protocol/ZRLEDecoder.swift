import Foundation
import Compression

/// RFB ZRLE keeps one zlib stream alive for the lifetime of the connection.
final class ZlibStreamDecoder: @unchecked Sendable {
    private var stream = compression_stream(dst_ptr: nil, dst_size: 0,
                                            src_ptr: nil, src_size: 0, state: nil)
    private var initialized = false

    init() throws {
        guard compression_stream_init(&stream, COMPRESSION_STREAM_DECODE, COMPRESSION_ZLIB)
                != COMPRESSION_STATUS_ERROR else {
            throw RFBError.protocolViolation("Unable to initialize zlib decoder")
        }
        initialized = true
    }

    deinit { if initialized { compression_stream_destroy(&stream) } }

    func decode(_ compressed: Data, maximumOutput: Int) throws -> Data {
        guard maximumOutput >= 0, maximumOutput <= 536_870_912 else {
            throw RFBError.protocolViolation("Unsafe ZRLE output limit")
        }
        var decoded = Data()
        decoded.reserveCapacity(min(maximumOutput, compressed.count * 4))
        var output = [UInt8](repeating: 0, count: 65_536)
        var failure: Error?

        compressed.withUnsafeBytes { source in
            stream.src_ptr = source.baseAddress?.assumingMemoryBound(to: UInt8.self)
            stream.src_size = source.count
            var iterations = 0
            repeat {
                iterations += 1
                if iterations > 1_000_000 {
                    failure = RFBError.protocolViolation("ZRLE decompressor did not make progress")
                    break
                }
                let status: compression_status = output.withUnsafeMutableBytes { destination in
                    stream.dst_ptr = destination.baseAddress?.assumingMemoryBound(to: UInt8.self)
                    stream.dst_size = destination.count
                    return compression_stream_process(&stream, 0)
                }
                if status == COMPRESSION_STATUS_ERROR {
                    failure = RFBError.protocolViolation("Invalid ZRLE zlib stream")
                    break
                }
                let produced = output.count - stream.dst_size
                if decoded.count + produced > maximumOutput {
                    failure = RFBError.protocolViolation("ZRLE output exceeds rectangle limit")
                    break
                }
                decoded.append(contentsOf: output.prefix(produced))
                if stream.src_size == 0, produced < output.count { break }
                if produced == 0, stream.src_size > 0 {
                    failure = RFBError.protocolViolation("Truncated ZRLE zlib stream")
                    break
                }
            } while true
        }
        if let failure { throw failure }
        return decoded
    }
}

enum ZRLETileDecoder {
    /// Decodes ZRLE's 3-byte CPIXEL format into the viewer's BGRA8 surface.
    static func decode(_ data: Data, width: Int, height: Int) throws -> Data {
        guard width > 0, height > 0 else { return Data() }
        var cursor = ByteCursor(data: data)
        var output = [UInt8](repeating: 0, count: width * height * 4)

        for tileY in stride(from: 0, to: height, by: 64) {
            for tileX in stride(from: 0, to: width, by: 64) {
                let tileWidth = min(64, width - tileX)
                let tileHeight = min(64, height - tileY)
                let pixelCount = tileWidth * tileHeight
                let mode = try cursor.u8()

                switch mode {
                case 0:
                    for index in 0..<pixelCount {
                        try put(try color(&cursor), at: index, tileX: tileX, tileY: tileY,
                                tileWidth: tileWidth, surfaceWidth: width, output: &output)
                    }
                case 1:
                    let value = try color(&cursor)
                    for index in 0..<pixelCount {
                        put(value, at: index, tileX: tileX, tileY: tileY,
                            tileWidth: tileWidth, surfaceWidth: width, output: &output)
                    }
                case 2...16:
                    let palette = try readPalette(Int(mode), cursor: &cursor)
                    try decodePacked(palette: palette, cursor: &cursor,
                                     tileX: tileX, tileY: tileY,
                                     tileWidth: tileWidth, tileHeight: tileHeight,
                                     surfaceWidth: width, output: &output)
                case 128:
                    try decodePlainRLE(cursor: &cursor, pixelCount: pixelCount,
                                       tileX: tileX, tileY: tileY, tileWidth: tileWidth,
                                       surfaceWidth: width, output: &output)
                case 130...255:
                    let palette = try readPalette(Int(mode) - 128, cursor: &cursor)
                    try decodePaletteRLE(palette: palette, cursor: &cursor, pixelCount: pixelCount,
                                         tileX: tileX, tileY: tileY, tileWidth: tileWidth,
                                         surfaceWidth: width, output: &output)
                default:
                    throw RFBError.protocolViolation("Unsupported ZRLE tile mode \(mode)")
                }
            }
        }
        guard cursor.remaining == 0 else {
            throw RFBError.protocolViolation("ZRLE rectangle contains trailing data")
        }
        return Data(output)
    }

    private static func color(_ cursor: inout ByteCursor) throws -> (UInt8, UInt8, UInt8, UInt8) {
        let bytes = try cursor.read(3)
        return (bytes[0], bytes[1], bytes[2], 255)
    }

    private static func readPalette(_ count: Int, cursor: inout ByteCursor) throws
        -> [(UInt8, UInt8, UInt8, UInt8)] {
        var palette: [(UInt8, UInt8, UInt8, UInt8)] = []
        palette.reserveCapacity(count)
        for _ in 0..<count { palette.append(try color(&cursor)) }
        return palette
    }

    private static func decodePacked(
        palette: [(UInt8, UInt8, UInt8, UInt8)], cursor: inout ByteCursor,
        tileX: Int, tileY: Int, tileWidth: Int, tileHeight: Int,
        surfaceWidth: Int, output: inout [UInt8]
    ) throws {
        let bits = palette.count <= 2 ? 1 : (palette.count <= 4 ? 2 : 4)
        let mask = (1 << bits) - 1
        for row in 0..<tileHeight {
            let byteCount = (tileWidth * bits + 7) / 8
            let packed = try cursor.read(byteCount)
            for column in 0..<tileWidth {
                let bitOffset = column * bits
                let shift = 8 - bits - (bitOffset & 7)
                let index = Int(packed[bitOffset / 8] >> shift) & mask
                guard index < palette.count else {
                    throw RFBError.protocolViolation("ZRLE palette index out of bounds")
                }
                put(palette[index], at: row * tileWidth + column,
                    tileX: tileX, tileY: tileY, tileWidth: tileWidth,
                    surfaceWidth: surfaceWidth, output: &output)
            }
        }
    }

    private static func decodePlainRLE(
        cursor: inout ByteCursor, pixelCount: Int, tileX: Int, tileY: Int,
        tileWidth: Int, surfaceWidth: Int, output: inout [UInt8]
    ) throws {
        var written = 0
        while written < pixelCount {
            let value = try color(&cursor)
            let run = try runLength(&cursor, remaining: pixelCount - written)
            for _ in 0..<run {
                put(value, at: written, tileX: tileX, tileY: tileY,
                    tileWidth: tileWidth, surfaceWidth: surfaceWidth, output: &output)
                written += 1
            }
        }
    }

    private static func decodePaletteRLE(
        palette: [(UInt8, UInt8, UInt8, UInt8)], cursor: inout ByteCursor,
        pixelCount: Int, tileX: Int, tileY: Int, tileWidth: Int,
        surfaceWidth: Int, output: inout [UInt8]
    ) throws {
        var written = 0
        while written < pixelCount {
            let encoded = try cursor.u8()
            let index = Int(encoded & 0x7F)
            guard index < palette.count else {
                throw RFBError.protocolViolation("ZRLE RLE palette index out of bounds")
            }
            let run = encoded & 0x80 == 0
                ? 1 : try runLength(&cursor, remaining: pixelCount - written)
            guard run <= pixelCount - written else {
                throw RFBError.protocolViolation("ZRLE run exceeds tile")
            }
            for _ in 0..<run {
                put(palette[index], at: written, tileX: tileX, tileY: tileY,
                    tileWidth: tileWidth, surfaceWidth: surfaceWidth, output: &output)
                written += 1
            }
        }
    }

    private static func runLength(_ cursor: inout ByteCursor, remaining: Int) throws -> Int {
        var length = 1
        while true {
            let byte = Int(try cursor.u8())
            let sum = length.addingReportingOverflow(byte)
            guard !sum.overflow, sum.partialValue <= remaining else {
                throw RFBError.protocolViolation("ZRLE run exceeds tile")
            }
            length = sum.partialValue
            if byte != 255 { return length }
        }
    }

    private static func put(
        _ color: (UInt8, UInt8, UInt8, UInt8), at tileIndex: Int,
        tileX: Int, tileY: Int, tileWidth: Int, surfaceWidth: Int,
        output: inout [UInt8]
    ) {
        let x = tileIndex % tileWidth
        let y = tileIndex / tileWidth
        let offset = ((tileY + y) * surfaceWidth + tileX + x) * 4
        output[offset] = color.0; output[offset + 1] = color.1
        output[offset + 2] = color.2; output[offset + 3] = color.3
    }
}
