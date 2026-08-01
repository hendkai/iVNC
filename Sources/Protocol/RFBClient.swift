import Foundation
@preconcurrency import Network

actor RFBClient {
    private var connection: NWConnection?
    private var framebuffer: Framebuffer?
    private var readBuffer = Data()
    private var closed = false
    private var zrleDecoder: ZlibStreamDecoder?

    var onState: (@Sendable (VNCConnectionState) -> Void)?
    var onFrame: (@Sendable (FrameSnapshot) -> Void)?
    var onClipboard: (@Sendable (String) -> Void)?
    var onCursorShape: (@Sendable (CursorShape?) -> Void)?
    var onCursorPosition: (@Sendable (RemotePoint) -> Void)?

    func configureCallbacks(
        state: @escaping @Sendable (VNCConnectionState) -> Void,
        frame: @escaping @Sendable (FrameSnapshot) -> Void,
        clipboard: @escaping @Sendable (String) -> Void,
        cursorShape: @escaping @Sendable (CursorShape?) -> Void,
        cursorPosition: @escaping @Sendable (RemotePoint) -> Void
    ) {
        onState = state
        onFrame = frame
        onClipboard = clipboard
        onCursorShape = cursorShape
        onCursorPosition = cursorPosition
    }

    func connect(_ profile: ConnectionProfile) async throws -> ServerInfo {
        onState?(.connecting)
        guard let port = NWEndpoint.Port(rawValue: profile.port) else {
            throw RFBError.protocolViolation("Invalid TCP port")
        }
        let conn: NWConnection
        if let serviceName = profile.serviceName {
            let endpoint = NWEndpoint.service(name: serviceName, type: profile.serviceType,
                                              domain: profile.serviceDomain, interface: nil)
            conn = NWConnection(to: endpoint, using: .tcp)
        } else {
            conn = NWConnection(host: NWEndpoint.Host(profile.host), port: port, using: .tcp)
        }
        connection = conn; closed = false
        try await start(conn)

        let banner = try await readExactly(12)
        guard let version = String(data: banner, encoding: .ascii), version.hasPrefix("RFB 003.") else {
            throw RFBError.invalidVersion
        }
        let minor = Int(version.dropFirst(8).prefix(3)) ?? 0
        if minor >= 7 {
            try await send(Data("RFB 003.008\n".utf8))
            onState?(.authenticating)
            let count = Int(try await readExactly(1)[0])
            if count == 0 {
                let length = Int(try await readU32())
                let reason = String(data: try await readExactly(length), encoding: .utf8) ?? "rejected"
                throw RFBError.authenticationFailed(reason)
            }
            let types = try await readExactly(count)
            let selected: UInt8
            if types.contains(2), !profile.password.isEmpty { selected = 2 }
            else if types.contains(1) { selected = 1 }
            else { throw RFBError.unsupportedSecurity }
            try await send(Data([selected]))
            try await authenticate(type: selected, password: profile.password, hasResult: true)
        } else {
            try await send(Data("RFB 003.003\n".utf8))
            let type = try await readU32()
            guard type == 1 || type == 2 else { throw RFBError.unsupportedSecurity }
            try await authenticate(type: UInt8(type), password: profile.password, hasResult: type == 2)
        }

        try await send(Data([1])) // shared desktop
        let width = Int(try await readU16()), height = Int(try await readU16())
        _ = try await readExactly(16) // server pixel format; request our known format below
        let nameLength = Int(try await readU32())
        guard nameLength <= 1_048_576 else { throw RFBError.protocolViolation("Server name too large") }
        let name = String(data: try await readExactly(nameLength), encoding: .utf8) ?? profile.host
        framebuffer = try Framebuffer(width: width, height: height)
        zrleDecoder = try ZlibStreamDecoder()
        try await setPixelFormat(.bgra8888)
        try await setEncodings([16, 5, 1, 0, -239, -232, -223])
        try await requestUpdate(incremental: false, width: width, height: height)
        let info = ServerInfo(width: width, height: height, name: name)
        onState?(.connected(name: name))
        Task { await self.messageLoop(width: width, height: height) }
        return info
    }

    func disconnect() {
        closed = true
        connection?.cancel(); connection = nil; framebuffer = nil; zrleDecoder = nil; readBuffer.removeAll()
        onState?(.disconnected)
    }

    func closeTransport() {
        closed = true
        connection?.cancel(); connection = nil; framebuffer = nil; zrleDecoder = nil; readBuffer.removeAll()
    }

    func sendPointer(x: UInt16, y: UInt16, buttons: UInt8) async throws {
        try await send(pointerMessage(x: x, y: y, buttons: buttons))
    }

    func sendScroll(x: UInt16, y: UInt16, buttons: UInt8,
                    horizontal: Int, vertical: Int) async throws {
        let verticalBit: UInt8 = vertical > 0 ? 8 : 16
        let horizontalBit: UInt8 = horizontal > 0 ? 32 : 64
        for _ in 0..<min(abs(vertical), 12) {
            try await send(pointerMessage(x: x, y: y, buttons: buttons | verticalBit))
            try await send(pointerMessage(x: x, y: y, buttons: buttons))
        }
        for _ in 0..<min(abs(horizontal), 12) {
            try await send(pointerMessage(x: x, y: y, buttons: buttons | horizontalBit))
            try await send(pointerMessage(x: x, y: y, buttons: buttons))
        }
    }

    func sendClick(x: UInt16, y: UInt16, button: UInt8) async throws {
        try await send(pointerMessage(x: x, y: y, buttons: button))
        try await send(pointerMessage(x: x, y: y, buttons: 0))
    }

    func sendKey(_ keysym: UInt32, down: Bool) async throws {
        var d = Data([4, down ? 1 : 0, 0, 0]); d.appendBE(keysym); try await send(d)
    }

    func sendClipboard(_ text: String) async throws {
        guard let payload = text.data(using: .isoLatin1, allowLossyConversion: true) else { return }
        guard payload.count <= 16_777_216 else {
            throw RFBError.protocolViolation("Clipboard content too large")
        }
        var d = Data([6, 0, 0, 0])
        d.appendBE(UInt32(payload.count)); d.append(payload)
        try await send(d)
    }

    private func authenticate(type: UInt8, password: String, hasResult: Bool) async throws {
        if type == 2 {
            let challenge = try await readExactly(16)
            try await send(try VNCAuth.response(challenge: challenge, password: password))
        }
        if hasResult {
            let result = try await readU32()
            guard result == 0 else {
                var reason = "server rejected credentials"
                if result != 0, readBuffer.count >= 4 {
                    let length = Int(try await readU32())
                    reason = String(data: try await readExactly(length), encoding: .utf8) ?? reason
                }
                throw RFBError.authenticationFailed(reason)
            }
        }
    }

    private func messageLoop(width initialWidth: Int, height initialHeight: Int) async {
        var width = initialWidth
        var height = initialHeight
        do {
            while !closed {
                switch try await readExactly(1)[0] {
                case 0:
                    if let resized = try await readFramebufferUpdate() {
                        width = resized.width; height = resized.height
                        try await requestUpdate(incremental: false, width: width, height: height)
                    } else {
                        try await requestUpdate(incremental: true, width: width, height: height)
                    }
                case 2: break // bell has no payload
                case 3:
                    _ = try await readExactly(3)
                    let n = Int(try await readU32())
                    guard n <= 16_777_216 else { throw RFBError.protocolViolation("Clipboard content too large") }
                    let data = try await readExactly(n)
                    if let text = String(data: data, encoding: .isoLatin1) { onClipboard?(text) }
                default: throw RFBError.protocolViolation("Unknown server message")
                }
            }
        } catch {
            if !closed {
                onState?(.failed(error.localizedDescription, retryable: Self.isRetryable(error)))
            }
            connection?.cancel()
        }
    }

    private static func isRetryable(_ error: Error) -> Bool {
        guard let error = error as? RFBError else { return true }
        switch error {
        case .connectionClosed: true
        case .invalidVersion, .unsupportedSecurity, .authenticationFailed,
             .invalidPixelFormat, .truncatedMessage, .protocolViolation: false
        }
    }

    private func readFramebufferUpdate() async throws -> (width: Int, height: Int)? {
        _ = try await readExactly(1)
        let count = Int(try await readU16())
        guard count <= 16_384, var activeFramebuffer = framebuffer else {
            throw RFBError.protocolViolation("Invalid rectangle count")
        }
        var resized: (width: Int, height: Int)?
        for _ in 0..<count {
            let x = Int(try await readU16()), y = Int(try await readU16())
            let w = Int(try await readU16()), h = Int(try await readU16())
            let encoding = try await readI32()
            switch encoding {
            case -239:
                try await readCursorShape(hotspotX: x, hotspotY: y, width: w, height: h)
            case -232:
                guard w == 0, h == 0 else {
                    throw RFBError.protocolViolation("Invalid PointerPos rectangle")
                }
                onCursorPosition?(RemotePoint(x: x, y: y))
            case -223:
                guard x == 0, y == 0 else {
                    throw RFBError.protocolViolation("Invalid DesktopSize rectangle")
                }
                activeFramebuffer = try Framebuffer(width: w, height: h)
                framebuffer = activeFramebuffer
                resized = (w, h)
            case 0:
                let size = w.multipliedReportingOverflow(by: h)
                guard !size.overflow, size.partialValue <= 268_435_456 / 4 else { throw RFBError.protocolViolation("Rectangle too large") }
                try activeFramebuffer.writeBGRA(x: x, y: y, width: w, height: h,
                                          bytes: try await readExactly(size.partialValue * 4))
            case 1:
                let sourceX = Int(try await readU16()), sourceY = Int(try await readU16())
                try activeFramebuffer.copy(sourceX: sourceX, sourceY: sourceY, x: x, y: y, width: w, height: h)
            case 5:
                try await readHextile(x: x, y: y, width: w, height: h, into: activeFramebuffer)
            case 16:
                try await readZRLE(x: x, y: y, width: w, height: h, into: activeFramebuffer)
            default: throw RFBError.protocolViolation("Unrequested encoding \(encoding)")
            }
        }
        onFrame?(activeFramebuffer.snapshot())
        return resized
    }

    private func readZRLE(x: Int, y: Int, width: Int, height: Int,
                          into framebuffer: Framebuffer) async throws {
        let compressedLength = Int(try await readU32())
        guard compressedLength <= 67_108_864 else {
            throw RFBError.protocolViolation("ZRLE payload too large")
        }
        let area = width.multipliedReportingOverflow(by: height)
        guard !area.overflow, area.partialValue <= 67_108_864, let zrleDecoder else {
            throw RFBError.protocolViolation("Unsafe ZRLE rectangle")
        }
        let tileColumns = (width + 63) / 64
        let tileRows = (height + 63) / 64
        let maximumOutput = area.partialValue * 5 + tileColumns * tileRows * 512
        let compressed = try await readExactly(compressedLength)
        let decoded = try zrleDecoder.decode(compressed, maximumOutput: maximumOutput)
        let pixels = try ZRLETileDecoder.decode(decoded, width: width, height: height)
        try framebuffer.writeBGRA(x: x, y: y, width: width, height: height, bytes: pixels)
    }

    private func readCursorShape(hotspotX: Int, hotspotY: Int,
                                 width: Int, height: Int) async throws {
        // A zero-sized cursor is the protocol's way to hide it.
        if width == 0 || height == 0 {
            guard width == 0, height == 0 else {
                throw RFBError.protocolViolation("Invalid cursor dimensions")
            }
            onCursorShape?(nil)
            return
        }
        guard width <= 2_048, height <= 2_048,
              hotspotX >= 0, hotspotY >= 0, hotspotX < width, hotspotY < height else {
            throw RFBError.protocolViolation("Unsafe cursor dimensions or hotspot")
        }
        let pixelCount = width.multipliedReportingOverflow(by: height)
        guard !pixelCount.overflow, pixelCount.partialValue <= 4_194_304 else {
            throw RFBError.protocolViolation("Cursor image too large")
        }
        var pixels = try await readExactly(pixelCount.partialValue * 4)
        let maskStride = (width + 7) / 8
        let mask = try await readExactly(maskStride * height)
        pixels.withUnsafeMutableBytes { pixelBytes in
            guard let base = pixelBytes.baseAddress?.assumingMemoryBound(to: UInt8.self) else { return }
            for row in 0..<height {
                for column in 0..<width {
                    let visible = mask[row * maskStride + column / 8] & (0x80 >> (column & 7)) != 0
                    let offset = (row * width + column) * 4
                    base[offset + 3] = visible ? 255 : 0
                    if !visible {
                        base[offset] = 0; base[offset + 1] = 0; base[offset + 2] = 0
                    }
                }
            }
        }
        onCursorShape?(CursorShape(width: width, height: height,
                                   hotspotX: hotspotX, hotspotY: hotspotY, pixels: pixels))
    }

    /// Decodes RFB Hextile directly into 16x16 tile buffers. Each completed tile
    /// is committed once, keeping lock contention and framebuffer writes bounded.
    private func readHextile(x: Int, y: Int, width: Int, height: Int,
                             into framebuffer: Framebuffer) async throws {
        var background = Data([0, 0, 0, 0])
        var foreground = Data([0, 0, 0, 0])
        var hasBackground = false
        var hasForeground = false

        for tileY in stride(from: 0, to: height, by: 16) {
            for tileX in stride(from: 0, to: width, by: 16) {
                let tileWidth = min(16, width - tileX)
                let tileHeight = min(16, height - tileY)
                let subencoding = try await readExactly(1)[0]
                guard subencoding & 0xE0 == 0 else {
                    throw RFBError.protocolViolation("Invalid Hextile flags")
                }
                if subencoding & 1 != 0 {
                    let raw = try await readExactly(tileWidth * tileHeight * 4)
                    try framebuffer.writeBGRA(x: x + tileX, y: y + tileY,
                                              width: tileWidth, height: tileHeight, bytes: raw)
                    continue
                }
                if subencoding & 2 != 0 {
                    background = try await readExactly(4); hasBackground = true
                }
                guard hasBackground else {
                    throw RFBError.protocolViolation("Hextile tile has no background")
                }
                if subencoding & 4 != 0 {
                    foreground = try await readExactly(4); hasForeground = true
                }

                var tile = Data(count: tileWidth * tileHeight * 4)
                paint(&tile, color: background, x: 0, y: 0,
                      width: tileWidth, height: tileHeight, stride: tileWidth)

                if subencoding & 8 != 0 {
                    let count = Int(try await readExactly(1)[0])
                    let colored = subencoding & 16 != 0
                    if !colored, !hasForeground {
                        throw RFBError.protocolViolation("Hextile tile has no foreground")
                    }
                    for _ in 0..<count {
                        let color = colored ? try await readExactly(4) : foreground
                        let xy = try await readExactly(1)[0]
                        let wh = try await readExactly(1)[0]
                        let sx = Int(xy >> 4), sy = Int(xy & 0x0F)
                        let sw = Int(wh >> 4) + 1, sh = Int(wh & 0x0F) + 1
                        guard sx + sw <= tileWidth, sy + sh <= tileHeight else {
                            throw RFBError.protocolViolation("Hextile subrectangle out of bounds")
                        }
                        paint(&tile, color: color, x: sx, y: sy,
                              width: sw, height: sh, stride: tileWidth)
                    }
                } else if subencoding & 16 != 0 {
                    throw RFBError.protocolViolation("Colored Hextile tile has no subrectangles")
                }
                try framebuffer.writeBGRA(x: x + tileX, y: y + tileY,
                                          width: tileWidth, height: tileHeight, bytes: tile)
            }
        }
    }

    private func paint(_ destination: inout Data, color: Data, x: Int, y: Int,
                       width: Int, height: Int, stride: Int) {
        var scanline = Data()
        scanline.reserveCapacity(width * 4)
        for _ in 0..<width { scanline.append(color) }
        destination.withUnsafeMutableBytes { dst in
            scanline.withUnsafeBytes { source in
                guard let destinationBase = dst.baseAddress, let sourceBase = source.baseAddress else { return }
                for row in y..<(y + height) {
                    memcpy(destinationBase.advanced(by: (row * stride + x) * 4), sourceBase, width * 4)
                }
            }
        }
    }

    private func setPixelFormat(_ format: PixelFormat) async throws {
        var d = Data([0, 0, 0, 0]); d.append(format.wireData); try await send(d)
    }
    private func setEncodings(_ encodings: [Int32]) async throws {
        var d = Data([2, 0]); d.appendBE(UInt16(encodings.count))
        for encoding in encodings { d.appendBE(UInt32(bitPattern: encoding)) }
        try await send(d)
    }
    private func requestUpdate(incremental: Bool, width: Int, height: Int) async throws {
        var d = Data([3, incremental ? 1 : 0]); d.appendBE(UInt16(0)); d.appendBE(UInt16(0))
        d.appendBE(UInt16(clamping: width)); d.appendBE(UInt16(clamping: height)); try await send(d)
    }

    private func start(_ connection: NWConnection) async throws {
        try await withCheckedThrowingContinuation { continuation in
            let lock = NSLock(); var resumed = false
            connection.stateUpdateHandler = { state in
                lock.lock(); defer { lock.unlock() }
                guard !resumed else { return }
                switch state {
                case .ready: resumed = true; continuation.resume()
                case .failed(let error): resumed = true; continuation.resume(throwing: error)
                case .cancelled: resumed = true; continuation.resume(throwing: RFBError.connectionClosed)
                default: break
                }
            }
            connection.start(queue: DispatchQueue(label: "de.ivnc.network", qos: .userInteractive))
        }
    }

    private func send(_ data: Data) async throws {
        guard let connection else { throw RFBError.connectionClosed }
        try await withCheckedThrowingContinuation { continuation in
            connection.send(content: data, completion: .contentProcessed { error in
                if let error { continuation.resume(throwing: error) } else { continuation.resume() }
            })
        }
    }

    private func pointerMessage(x: UInt16, y: UInt16, buttons: UInt8) -> Data {
        var data = Data([5, buttons]); data.appendBE(x); data.appendBE(y)
        return data
    }

    private func readExactly(_ count: Int) async throws -> Data {
        guard count >= 0, count <= 268_435_456 else { throw RFBError.protocolViolation("Unsafe read size") }
        while readBuffer.count < count {
            guard let connection else { throw RFBError.connectionClosed }
            let chunk: Data = try await withCheckedThrowingContinuation { continuation in
                connection.receive(minimumIncompleteLength: 1, maximumLength: 262_144) { data, _, complete, error in
                    if let error { continuation.resume(throwing: error) }
                    else if let data, !data.isEmpty { continuation.resume(returning: data) }
                    else if complete { continuation.resume(throwing: RFBError.connectionClosed) }
                    else { continuation.resume(returning: Data()) }
                }
            }
            readBuffer.append(chunk)
        }
        let result = readBuffer.prefix(count); readBuffer.removeFirst(count); return Data(result)
    }
    private func readU16() async throws -> UInt16 { var c = ByteCursor(data: try await readExactly(2)); return try c.u16() }
    private func readU32() async throws -> UInt32 { var c = ByteCursor(data: try await readExactly(4)); return try c.u32() }
    private func readI32() async throws -> Int32 { Int32(bitPattern: try await readU32()) }
}
