import SwiftUI

struct RemoteView: View {
    @ObservedObject var session: VNCSession
    var body: some View {
        GeometryReader { proxy in
            ZStack {
                Color.black
                KeyInputView(enabled: isConnected) { keysym, down in session.key(keysym, down: down) }
                if let frame = session.frame {
                    let layout = fitted(remote: session.remoteSize, into: proxy.size)
                    MetalRemoteView(frame: frame)
                        .frame(width: layout.size.width, height: layout.size.height)
                        .position(x: layout.midX, y: layout.midY)
                    PointerInputView(remoteSize: session.remoteSize,
                                     hideLocalCursor: session.remoteCursor != nil,
                                     onPointer: { session.pointer(at: $0, buttons: $1) },
                                     onScroll: {
                                         session.scroll(at: $0, horizontal: $1, vertical: $2)
                                     },
                                     onClick: { session.click(at: $0, button: $1) })
                        .frame(width: layout.size.width, height: layout.size.height)
                        .position(x: layout.midX, y: layout.midY)
                    if let cursor = session.remoteCursor, session.remoteSize.width > 0 {
                        let scale = layout.width / session.remoteSize.width
                        Image(decorative: cursor.image, scale: 1)
                            .resizable()
                            .interpolation(.none)
                            .frame(width: CGFloat(cursor.width) * scale,
                                   height: CGFloat(cursor.height) * scale)
                            .position(
                                x: layout.minX
                                    + (session.remoteCursorPosition.x - CGFloat(cursor.hotspotX)) * scale
                                    + CGFloat(cursor.width) * scale / 2,
                                y: layout.minY
                                    + (session.remoteCursorPosition.y - CGFloat(cursor.hotspotY)) * scale
                                    + CGFloat(cursor.height) * scale / 2)
                            .allowsHitTesting(false)
                    }
                } else {
                    ContentUnavailableView("No remote screen", systemImage: "display",
                        description: Text("Connect to a Mac running Screen Sharing."))
                        .foregroundStyle(.secondary)
                }
            }
            .clipped()
        }
        .navigationTitle(session.state.label)
    }

    private var isConnected: Bool {
        if case .connected = session.state { true } else { false }
    }

    private func fitted(remote: CGSize, into available: CGSize) -> CGRect {
        guard remote.width > 0, remote.height > 0 else { return .zero }
        let scale = min(available.width / remote.width, available.height / remote.height)
        let size = CGSize(width: remote.width * scale, height: remote.height * scale)
        return CGRect(x: (available.width - size.width) / 2,
                      y: (available.height - size.height) / 2,
                      width: size.width, height: size.height)
    }

}
