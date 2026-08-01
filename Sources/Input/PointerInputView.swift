import SwiftUI

#if os(macOS)
import AppKit

struct PointerInputView: NSViewRepresentable {
    let remoteSize: CGSize
    let hideLocalCursor: Bool
    let onPointer: (CGPoint, UInt8) -> Void
    let onScroll: (CGPoint, Int, Int) -> Void
    let onClick: (CGPoint, UInt8) -> Void

    func makeNSView(context: Context) -> PointerCaptureNSView {
        let view = PointerCaptureNSView()
        update(view)
        return view
    }
    func updateNSView(_ view: PointerCaptureNSView, context: Context) { update(view) }
    private func update(_ view: PointerCaptureNSView) {
        view.remoteSize = remoteSize
        view.hideLocalCursor = hideLocalCursor
        view.onPointer = onPointer
        view.onScroll = onScroll
        view.onClick = onClick
    }
}

final class PointerCaptureNSView: NSView {
    var remoteSize = CGSize.zero
    var onPointer: ((CGPoint, UInt8) -> Void)?
    var onScroll: ((CGPoint, Int, Int) -> Void)?
    var onClick: ((CGPoint, UInt8) -> Void)?
    var hideLocalCursor = false {
        didSet { if hideLocalCursor, mouseIsInside { hideCursor() } else if !hideLocalCursor { restoreCursor() } }
    }
    private var tracking: NSTrackingArea?
    private var buttons: UInt8 = 0
    private var scrollX: CGFloat = 0
    private var scrollY: CGFloat = 0
    private var cursorIsHidden = false
    private var mouseIsInside = false

    override var isFlipped: Bool { true }
    override var acceptsFirstResponder: Bool { true }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    override func updateTrackingAreas() {
        if let tracking { removeTrackingArea(tracking) }
        let area = NSTrackingArea(rect: bounds,
            options: [.activeInKeyWindow, .inVisibleRect, .mouseEnteredAndExited, .mouseMoved],
            owner: self)
        addTrackingArea(area); tracking = area
        super.updateTrackingAreas()
    }
    override func viewWillMove(toWindow newWindow: NSWindow?) {
        if newWindow == nil { restoreCursor() }
        super.viewWillMove(toWindow: newWindow)
    }
    override func mouseEntered(with event: NSEvent) {
        mouseIsInside = true
        if hideLocalCursor { hideCursor() }
        emit(event)
    }
    override func mouseExited(with event: NSEvent) {
        mouseIsInside = false
        if buttons != 0 { buttons = 0; emit(event) }
        restoreCursor()
    }
    override func mouseMoved(with event: NSEvent) { emit(event) }
    override func mouseDragged(with event: NSEvent) { emit(event) }
    override func rightMouseDragged(with event: NSEvent) { emit(event) }
    override func otherMouseDragged(with event: NSEvent) { emit(event) }

    override func mouseDown(with event: NSEvent) {
        window?.makeFirstResponder(self); buttons |= 1; emit(event)
    }
    override func mouseUp(with event: NSEvent) { buttons &= 0xFE; emit(event) }
    override func rightMouseDown(with event: NSEvent) { buttons |= 4; emit(event) }
    override func rightMouseUp(with event: NSEvent) { buttons &= 0xFB; emit(event) }
    override func otherMouseDown(with event: NSEvent) {
        if event.buttonNumber == 2 { buttons |= 2; emit(event) }
    }
    override func otherMouseUp(with event: NSEvent) {
        if event.buttonNumber == 2 { buttons &= 0xFD; emit(event) }
    }

    override func scrollWheel(with event: NSEvent) {
        let point = remotePoint(event)
        scrollX += event.scrollingDeltaX
        scrollY += event.scrollingDeltaY
        let horizontal = Int(scrollX.rounded(.towardZero))
        let vertical = Int(scrollY.rounded(.towardZero))
        scrollX -= CGFloat(horizontal); scrollY -= CGFloat(vertical)
        if horizontal != 0 || vertical != 0 { onScroll?(point, horizontal, vertical) }
    }

    private func emit(_ event: NSEvent) { onPointer?(remotePoint(event), buttons) }
    private func remotePoint(_ event: NSEvent) -> CGPoint {
        let local = convert(event.locationInWindow, from: nil)
        guard bounds.width > 0, bounds.height > 0 else { return .zero }
        return CGPoint(x: max(0, min(remoteSize.width - 1, local.x / bounds.width * remoteSize.width)),
                       y: max(0, min(remoteSize.height - 1, local.y / bounds.height * remoteSize.height)))
    }
    private func restoreCursor() {
        if cursorIsHidden { NSCursor.unhide(); cursorIsHidden = false }
    }
    private func hideCursor() {
        if !cursorIsHidden { NSCursor.hide(); cursorIsHidden = true }
    }
}

#else
import UIKit

struct PointerInputView: UIViewRepresentable {
    let remoteSize: CGSize
    let hideLocalCursor: Bool
    let onPointer: (CGPoint, UInt8) -> Void
    let onScroll: (CGPoint, Int, Int) -> Void
    let onClick: (CGPoint, UInt8) -> Void

    func makeUIView(context: Context) -> PointerCaptureUIView {
        let view = PointerCaptureUIView()
        view.backgroundColor = .clear
        update(view)
        return view
    }
    func updateUIView(_ view: PointerCaptureUIView, context: Context) { update(view) }
    private func update(_ view: PointerCaptureUIView) {
        view.remoteSize = remoteSize
        view.onPointer = onPointer
        view.onScroll = onScroll
        view.onClick = onClick
    }
}

final class PointerCaptureUIView: UIView {
    var remoteSize = CGSize.zero
    var onPointer: ((CGPoint, UInt8) -> Void)?
    var onScroll: ((CGPoint, Int, Int) -> Void)?
    var onClick: ((CGPoint, UInt8) -> Void)?
    private var lastScrollTranslation = CGPoint.zero
    private var scrollRemainder = CGPoint.zero

    override init(frame: CGRect) {
        super.init(frame: frame)
        configureGestures()
    }
    required init?(coder: NSCoder) {
        super.init(coder: coder)
        configureGestures()
    }

    private func configureGestures() {
        let pointer = UIPanGestureRecognizer(target: self, action: #selector(pointerPan(_:)))
        pointer.minimumNumberOfTouches = 1; pointer.maximumNumberOfTouches = 1
        addGestureRecognizer(pointer)

        let scroll = UIPanGestureRecognizer(target: self, action: #selector(scrollPan(_:)))
        scroll.minimumNumberOfTouches = 2; scroll.maximumNumberOfTouches = 2
        addGestureRecognizer(scroll)

        addGestureRecognizer(UIHoverGestureRecognizer(target: self, action: #selector(hover(_:))))
        addGestureRecognizer(UITapGestureRecognizer(target: self, action: #selector(tap(_:))))
        let rightClick = UILongPressGestureRecognizer(target: self, action: #selector(rightClick(_:)))
        rightClick.minimumPressDuration = 0.45
        addGestureRecognizer(rightClick)
    }

    @objc private func pointerPan(_ gesture: UIPanGestureRecognizer) {
        let point = remotePoint(gesture.location(in: self))
        switch gesture.state {
        case .began, .changed: onPointer?(point, 1)
        case .ended, .cancelled, .failed: onPointer?(point, 0)
        default: break
        }
    }
    @objc private func hover(_ gesture: UIHoverGestureRecognizer) {
        if gesture.state == .began || gesture.state == .changed {
            onPointer?(remotePoint(gesture.location(in: self)), 0)
        }
    }
    @objc private func tap(_ gesture: UITapGestureRecognizer) {
        let point = remotePoint(gesture.location(in: self))
        onClick?(point, 1)
    }
    @objc private func rightClick(_ gesture: UILongPressGestureRecognizer) {
        let point = remotePoint(gesture.location(in: self))
        if gesture.state == .began { onPointer?(point, 4) }
        else if gesture.state == .ended || gesture.state == .cancelled || gesture.state == .failed {
            onPointer?(point, 0)
        }
    }
    @objc private func scrollPan(_ gesture: UIPanGestureRecognizer) {
        let translation = gesture.translation(in: self)
        if gesture.state == .began { lastScrollTranslation = translation; return }
        let delta = CGPoint(x: translation.x - lastScrollTranslation.x,
                            y: translation.y - lastScrollTranslation.y)
        lastScrollTranslation = translation
        scrollRemainder.x += delta.x / 8
        scrollRemainder.y += -delta.y / 8
        let horizontal = Int(scrollRemainder.x.rounded(.towardZero))
        let vertical = Int(scrollRemainder.y.rounded(.towardZero))
        scrollRemainder.x -= CGFloat(horizontal); scrollRemainder.y -= CGFloat(vertical)
        if horizontal != 0 || vertical != 0 {
            onScroll?(remotePoint(gesture.location(in: self)), horizontal, vertical)
        }
        if gesture.state == .ended || gesture.state == .cancelled {
            lastScrollTranslation = .zero; scrollRemainder = .zero
        }
    }
    private func remotePoint(_ local: CGPoint) -> CGPoint {
        guard bounds.width > 0, bounds.height > 0 else { return .zero }
        return CGPoint(x: max(0, min(remoteSize.width - 1, local.x / bounds.width * remoteSize.width)),
                       y: max(0, min(remoteSize.height - 1, local.y / bounds.height * remoteSize.height)))
    }
}
#endif
