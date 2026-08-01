import Foundation

final class Framebuffer: @unchecked Sendable {
    private let lock = NSLock()
    private var storage: Data
    private let identity = UUID()
    let width: Int
    let height: Int
    private var generation: UInt64 = 0
    private var dirtyRegion: PixelRect?

    init(width: Int, height: Int) throws {
        guard width > 0, height > 0, width <= 16_384, height <= 16_384,
              width.multipliedReportingOverflow(by: height).overflow == false,
              width * height <= 67_108_864 else {
            throw RFBError.protocolViolation("Unsafe framebuffer dimensions")
        }
        self.width = width; self.height = height
        self.storage = Data(count: width * height * 4)
        self.dirtyRegion = PixelRect(x: 0, y: 0, width: width, height: height)
    }

    func writeBGRA(x: Int, y: Int, width w: Int, height h: Int, bytes: Data) throws {
        guard x >= 0, y >= 0, w >= 0, h >= 0, x + w <= width, y + h <= height,
              bytes.count == w * h * 4 else { throw RFBError.protocolViolation("Rectangle out of bounds") }
        lock.lock(); defer { lock.unlock() }
        storage.withUnsafeMutableBytes { dst in
            bytes.withUnsafeBytes { src in
                for row in 0..<h {
                    memcpy(dst.baseAddress!.advanced(by: ((y + row) * width + x) * 4),
                           src.baseAddress!.advanced(by: row * w * 4), w * 4)
                }
            }
        }
        generation &+= 1
        markDirty(PixelRect(x: x, y: y, width: w, height: h))
    }

    func copy(sourceX: Int, sourceY: Int, x: Int, y: Int, width w: Int, height h: Int) throws {
        guard sourceX >= 0, sourceY >= 0, x >= 0, y >= 0,
              sourceX + w <= width, sourceY + h <= height, x + w <= width, y + h <= height else {
            throw RFBError.protocolViolation("CopyRect out of bounds")
        }
        lock.lock(); defer { lock.unlock() }
        let source = storage
        for row in 0..<h {
            let from = ((sourceY + row) * width + sourceX) * 4
            let to = ((y + row) * width + x) * 4
            storage.replaceSubrange(to..<(to + w * 4), with: source[from..<(from + w * 4)])
        }
        generation &+= 1
        markDirty(PixelRect(x: x, y: y, width: w, height: h))
    }

    func snapshot() -> FrameSnapshot {
        lock.lock(); defer { lock.unlock() }
        let dirty = dirtyRegion
        dirtyRegion = nil
        return FrameSnapshot(identity: identity, width: width, height: height,
                             generation: generation, dirtyRegion: dirty, surface: self)
    }

    /// Keeps the backing bytes valid and immutable for the duration of a GPU upload.
    func withPixels(_ body: (UnsafeRawBufferPointer) -> Void) {
        lock.lock(); defer { lock.unlock() }
        storage.withUnsafeBytes(body)
    }

    private func markDirty(_ rectangle: PixelRect) {
        dirtyRegion = dirtyRegion.map { $0.union(rectangle) } ?? rectangle
    }
}
