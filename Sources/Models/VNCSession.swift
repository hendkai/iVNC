import SwiftUI
import CoreGraphics
#if os(macOS)
import AppKit
#else
import UIKit
#endif

@MainActor
final class VNCSession: ObservableObject {
    @Published private(set) var state: VNCConnectionState = .disconnected
    @Published private(set) var frame: FrameSnapshot?
    @Published private(set) var remoteSize = CGSize.zero
    @Published private(set) var remoteCursor: RemoteCursorDisplay?
    @Published private(set) var remoteCursorPosition = CGPoint.zero
    @Published private(set) var credentialError: String?

    private let client = RFBClient()
    private var viewOnly = false
    private var lastGeneration: UInt64 = 0
    private var lastFramebufferIdentity: UUID?
    private var pendingPointer: (CGPoint, UInt8)?
    private var lastButtons: UInt8 = 0
    private var pointerTask: Task<Void, Never>?
    private var reconnectTask: Task<Void, Never>?
    private var reconnectAttempt = 0
    private var lastProfile: ConnectionProfile?
    private var userDisconnected = true

    func connect(_ requestedProfile: ConnectionProfile) {
        switch state {
        case .connecting, .authenticating, .connected: return
        case .disconnected, .failed: break
        }
        var profile = requestedProfile
        if !profile.rememberPassword {
            CredentialStore.remove(for: profile.credentialIdentifier)
        } else if profile.password.isEmpty,
           let stored = CredentialStore.password(for: profile.credentialIdentifier) {
            profile.password = stored
        }
        userDisconnected = false
        lastProfile = profile
        reconnectAttempt = 0
        reconnectTask?.cancel(); reconnectTask = nil
        startConnection(profile)
    }

    private func startConnection(_ profile: ConnectionProfile) {
        state = .connecting
        viewOnly = profile.viewOnly
        Task {
            await client.configureCallbacks(
                state: { [weak self] state in Task { @MainActor in self?.handleState(state) } },
                frame: { [weak self] frame in Task { @MainActor in self?.publish(frame) } },
                clipboard: { [weak self] text in Task { @MainActor in self?.receiveClipboard(text) } },
                cursorShape: { [weak self] shape in Task { @MainActor in self?.receiveCursor(shape) } },
                cursorPosition: { [weak self] point in
                    Task { @MainActor in self?.remoteCursorPosition = CGPoint(x: point.x, y: point.y) }
                }
            )
            do {
                let info = try await client.connect(profile)
                remoteSize = CGSize(width: info.width, height: info.height)
            } catch {
                await client.closeTransport()
                handleState(.failed(error.localizedDescription,
                                    retryable: Self.isRetryable(error)))
            }
        }
    }

    func disconnect() {
        userDisconnected = true
        reconnectTask?.cancel(); reconnectTask = nil
        pointerTask?.cancel(); pointerTask = nil; pendingPointer = nil
        lastButtons = 0
        Task { await client.disconnect() }
        state = .disconnected; frame = nil; remoteSize = .zero; remoteCursor = nil
        lastProfile = nil; credentialError = nil
    }

    func pointer(at point: CGPoint, buttons: UInt8) {
        guard !viewOnly, remoteSize.width > 0, remoteSize.height > 0 else { return }
        pendingPointer = (point, buttons)
        lastButtons = buttons
        remoteCursorPosition = point
        guard pointerTask == nil else { return }
        pointerTask = Task { [weak self] in
            // 120 Hz is responsive on ProMotion displays without flooding TCP.
            while !Task.isCancelled, let self, let event = self.pendingPointer {
                self.pendingPointer = nil
                let x = UInt16(clamping: Int(event.0.x.rounded()))
                let y = UInt16(clamping: Int(event.0.y.rounded()))
                try? await self.client.sendPointer(x: x, y: y, buttons: event.1)
                try? await Task.sleep(for: .milliseconds(8))
            }
            self?.pointerTask = nil
        }
    }


    func scroll(at point: CGPoint, horizontal: Int, vertical: Int) {
        guard !viewOnly, horizontal != 0 || vertical != 0 else { return }
        remoteCursorPosition = point
        let x = UInt16(clamping: Int(point.x.rounded()))
        let y = UInt16(clamping: Int(point.y.rounded()))
        let buttons = lastButtons
        Task {
            try? await client.sendScroll(x: x, y: y, buttons: buttons,
                                         horizontal: horizontal, vertical: vertical)
        }
    }

    func click(at point: CGPoint, button: UInt8) {
        guard !viewOnly, remoteSize.width > 0, remoteSize.height > 0 else { return }
        remoteCursorPosition = point
        let x = UInt16(clamping: Int(point.x.rounded()))
        let y = UInt16(clamping: Int(point.y.rounded()))
        Task { try? await client.sendClick(x: x, y: y, button: button) }
    }

    func key(_ keysym: UInt32, down: Bool) {
        guard !viewOnly else { return }
        Task { try? await client.sendKey(keysym, down: down) }
    }

    func sendLocalClipboard() {
        guard !viewOnly, let text = localClipboard(), !text.isEmpty else { return }
        Task { try? await client.sendClipboard(text) }
    }

    private func receiveClipboard(_ text: String) {
        #if os(macOS)
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
        #else
        UIPasteboard.general.string = text
        #endif
    }

    private func localClipboard() -> String? {
        #if os(macOS)
        NSPasteboard.general.string(forType: .string)
        #else
        UIPasteboard.general.string
        #endif
    }

    private func receiveCursor(_ shape: CursorShape?) {
        guard let shape else { remoteCursor = nil; return }
        guard let provider = CGDataProvider(data: shape.pixels as CFData),
              let image = CGImage(width: shape.width, height: shape.height,
                  bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: shape.width * 4,
                  space: CGColorSpaceCreateDeviceRGB(),
                  bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.premultipliedFirst.rawValue)
                      .union(.byteOrder32Little),
                  provider: provider, decode: nil, shouldInterpolate: false,
                  intent: .defaultIntent) else { return }
        remoteCursor = RemoteCursorDisplay(image: image, width: shape.width, height: shape.height,
                                           hotspotX: shape.hotspotX, hotspotY: shape.hotspotY)
    }

    private func publish(_ frame: FrameSnapshot) {
        guard frame.identity != lastFramebufferIdentity || frame.generation != lastGeneration else { return }
        lastFramebufferIdentity = frame.identity
        lastGeneration = frame.generation
        remoteSize = CGSize(width: frame.width, height: frame.height)
        self.frame = frame
    }

    private func handleState(_ newState: VNCConnectionState) {
        state = newState
        switch newState {
        case .connected:
            reconnectAttempt = 0
            reconnectTask?.cancel(); reconnectTask = nil
            if let profile = lastProfile, profile.rememberPassword, !profile.password.isEmpty {
                do {
                    try CredentialStore.save(password: profile.password,
                                             for: profile.credentialIdentifier)
                    credentialError = nil
                } catch {
                    credentialError = error.localizedDescription
                }
            }
        case .failed(_, let retryable):
            if retryable { scheduleReconnectIfNeeded() }
        default: break
        }
    }

    private func scheduleReconnectIfNeeded() {
        guard !userDisconnected, reconnectTask == nil,
              let profile = lastProfile, profile.autoReconnect else { return }
        let delay = min(15, 1 << min(reconnectAttempt, 4))
        reconnectAttempt += 1
        reconnectTask = Task { [weak self] in
            try? await Task.sleep(for: .seconds(delay))
            guard !Task.isCancelled, let self, !self.userDisconnected else { return }
            self.reconnectTask = nil
            await self.client.closeTransport()
            self.startConnection(profile)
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
}
