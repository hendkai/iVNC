import SwiftUI
import MetalKit

#if os(macOS)
struct MetalRemoteView: NSViewRepresentable {
    let frame: FrameSnapshot

    final class Coordinator { var renderer: MetalRenderer? }
    func makeCoordinator() -> Coordinator { Coordinator() }
    func makeNSView(context: Context) -> MTKView {
        makeView(context: context)
    }
    func updateNSView(_ view: MTKView, context: Context) {
        context.coordinator.renderer?.update(frame, view: view)
    }
    private func makeView(context: Context) -> MTKView {
        let view = configuredView()
        let renderer = MetalRenderer(view: view)
        context.coordinator.renderer = renderer
        view.delegate = renderer
        renderer?.update(frame, view: view)
        return view
    }
}
#else
struct MetalRemoteView: UIViewRepresentable {
    let frame: FrameSnapshot

    final class Coordinator { var renderer: MetalRenderer? }
    func makeCoordinator() -> Coordinator { Coordinator() }
    func makeUIView(context: Context) -> MTKView {
        let view = configuredView()
        let renderer = MetalRenderer(view: view)
        context.coordinator.renderer = renderer
        view.delegate = renderer
        renderer?.update(frame, view: view)
        return view
    }
    func updateUIView(_ view: MTKView, context: Context) {
        context.coordinator.renderer?.update(frame, view: view)
    }
}
#endif

private func configuredView() -> MTKView {
    let view = MTKView(frame: .zero, device: MTLCreateSystemDefaultDevice())
    view.colorPixelFormat = .bgra8Unorm
    view.clearColor = MTLClearColorMake(0, 0, 0, 1)
    view.framebufferOnly = true
    view.enableSetNeedsDisplay = true
    view.isPaused = true
    view.preferredFramesPerSecond = 120
    return view
}
