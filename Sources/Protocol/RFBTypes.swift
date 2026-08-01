import Foundation

enum RFBError: LocalizedError, Sendable {
    case invalidVersion, unsupportedSecurity, authenticationFailed(String)
    case invalidPixelFormat, truncatedMessage, protocolViolation(String), connectionClosed

    var errorDescription: String? {
        switch self {
        case .invalidVersion: "The server does not speak a supported RFB version."
        case .unsupportedSecurity: "The server does not offer VNC password or no-auth security."
        case .authenticationFailed(let reason): "Authentication failed: \(reason)"
        case .invalidPixelFormat: "The server returned an unsupported pixel format."
        case .truncatedMessage: "The server sent an incomplete message."
        case .protocolViolation(let text): "VNC protocol error: \(text)"
        case .connectionClosed: "The VNC server closed the connection."
        }
    }
}

struct PixelFormat: Sendable {
    let bitsPerPixel: UInt8
    let depth: UInt8
    let bigEndian: Bool
    let trueColor: Bool
    let redMax, greenMax, blueMax: UInt16
    let redShift, greenShift, blueShift: UInt8

    static let bgra8888 = PixelFormat(bitsPerPixel: 32, depth: 24, bigEndian: false,
        trueColor: true, redMax: 255, greenMax: 255, blueMax: 255,
        redShift: 16, greenShift: 8, blueShift: 0)

    var wireData: Data {
        var d = Data([bitsPerPixel, depth, bigEndian ? 1 : 0, trueColor ? 1 : 0])
        d.appendBE(redMax); d.appendBE(greenMax); d.appendBE(blueMax)
        d.append(contentsOf: [redShift, greenShift, blueShift, 0, 0, 0])
        return d
    }
}

struct ServerInfo: Sendable {
    let width: Int
    let height: Int
    let name: String
}

struct PixelRect: Equatable, Sendable {
    let x: Int
    let y: Int
    let width: Int
    let height: Int

    func union(_ other: PixelRect) -> PixelRect {
        let minX = min(x, other.x), minY = min(y, other.y)
        let maxX = max(x + width, other.x + other.width)
        let maxY = max(y + height, other.y + other.height)
        return PixelRect(x: minX, y: minY, width: maxX - minX, height: maxY - minY)
    }
}

struct FrameSnapshot: @unchecked Sendable {
    let identity: UUID
    let width: Int
    let height: Int
    let generation: UInt64
    let dirtyRegion: PixelRect?
    let surface: Framebuffer

    func merging(_ newer: FrameSnapshot) -> FrameSnapshot {
        guard identity == newer.identity else { return newer }
        let mergedDirty: PixelRect?
        switch (dirtyRegion, newer.dirtyRegion) {
        case let (first?, second?): mergedDirty = first.union(second)
        case let (first?, nil): mergedDirty = first
        case let (nil, second?): mergedDirty = second
        case (nil, nil): mergedDirty = nil
        }
        return FrameSnapshot(identity: identity, width: newer.width, height: newer.height,
                             generation: newer.generation, dirtyRegion: mergedDirty,
                             surface: newer.surface)
    }
}

struct PerformanceSnapshot: Sendable {
    let framesPerSecond: Double
    let megabitsPerSecond: Double
    let megapixelsPerSecond: Double
    let averageDecodeMilliseconds: Double
    let totalBytesReceived: UInt64

    static let zero = PerformanceSnapshot(framesPerSecond: 0, megabitsPerSecond: 0,
        megapixelsPerSecond: 0, averageDecodeMilliseconds: 0, totalBytesReceived: 0)
}

struct CursorShape: Sendable {
    let width: Int
    let height: Int
    let hotspotX: Int
    let hotspotY: Int
    /// BGRA8 pixels with alpha reconstructed from the RFB cursor bitmask.
    let pixels: Data
}

struct RemotePoint: Equatable, Sendable {
    let x: Int
    let y: Int
}
