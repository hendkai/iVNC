import SwiftUI

#if os(macOS)
import AppKit

struct KeyInputView: NSViewRepresentable {
    let enabled: Bool
    let onKey: (UInt32, Bool) -> Void

    func makeNSView(context: Context) -> KeyCaptureNSView {
        let view = KeyCaptureNSView()
        view.enabled = enabled
        view.onKey = onKey
        return view
    }
    func updateNSView(_ view: KeyCaptureNSView, context: Context) {
        view.enabled = enabled
        view.onKey = onKey
    }
}

final class KeyCaptureNSView: NSView {
    var enabled = false
    var onKey: ((UInt32, Bool) -> Void)?
    private var eventMonitor: Any?
    private var pressedModifiers = Set<UInt16>()
    override var acceptsFirstResponder: Bool { true }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            self.window?.makeFirstResponder(self)
        }
        if eventMonitor == nil {
            eventMonitor = NSEvent.addLocalMonitorForEvents(
                matching: [.keyDown, .keyUp, .flagsChanged]
            ) { [weak self] event in
                guard let self, self.enabled, self.window?.isKeyWindow == true,
                      !(self.window?.firstResponder is NSTextView) else { return event }
                switch event.type {
                case .keyDown:
                    guard self.symbol(for: event) != nil else { return event }
                    self.keyDown(with: event)
                case .keyUp:
                    guard self.symbol(for: event) != nil else { return event }
                    self.keyUp(with: event)
                case .flagsChanged:
                    guard self.modifierSymbol(keyCode: event.keyCode) != nil else { return event }
                    self.flagsChanged(with: event)
                default: return event
                }
                return nil
            }
        }
    }
    override func viewWillMove(toWindow newWindow: NSWindow?) {
        if newWindow == nil, let eventMonitor {
            NSEvent.removeMonitor(eventMonitor)
            self.eventMonitor = nil
            pressedModifiers.removeAll()
        }
        super.viewWillMove(toWindow: newWindow)
    }
    override func mouseDown(with event: NSEvent) {
        window?.makeFirstResponder(self)
        super.mouseDown(with: event)
    }
    override func keyDown(with event: NSEvent) {
        guard !event.isARepeat, let symbol = symbol(for: event) else { return }
        onKey?(symbol, true)
    }
    override func keyUp(with event: NSEvent) {
        guard let symbol = symbol(for: event) else { return }
        onKey?(symbol, false)
    }
    override func flagsChanged(with event: NSEvent) {
        guard let symbol = modifierSymbol(keyCode: event.keyCode) else { return }
        let isDown: Bool
        if pressedModifiers.contains(event.keyCode) {
            pressedModifiers.remove(event.keyCode); isDown = false
        } else {
            pressedModifiers.insert(event.keyCode); isDown = true
        }
        onKey?(symbol, isDown)
    }

    private func symbol(for event: NSEvent) -> UInt32? {
        switch event.keyCode {
        case 51: RFBKeySym.backspace
        case 48: RFBKeySym.tab
        case 36, 76: RFBKeySym.returnKey
        case 53: RFBKeySym.escape
        case 115: RFBKeySym.home
        case 123: RFBKeySym.left
        case 126: RFBKeySym.up
        case 124: RFBKeySym.right
        case 125: RFBKeySym.down
        case 116: RFBKeySym.pageUp
        case 121: RFBKeySym.pageDown
        case 119: RFBKeySym.end
        case 117: RFBKeySym.delete
        case 122: RFBKeySym.function(1)
        case 120: RFBKeySym.function(2)
        case 99: RFBKeySym.function(3)
        case 118: RFBKeySym.function(4)
        case 96: RFBKeySym.function(5)
        case 97: RFBKeySym.function(6)
        case 98: RFBKeySym.function(7)
        case 100: RFBKeySym.function(8)
        case 101: RFBKeySym.function(9)
        case 109: RFBKeySym.function(10)
        case 103: RFBKeySym.function(11)
        case 111: RFBKeySym.function(12)
        default: RFBKeySym.unicode(event.charactersIgnoringModifiers ?? "")
        }
    }
    private func modifierSymbol(keyCode: UInt16) -> UInt32? {
        switch keyCode {
        case 56: RFBKeySym.shiftLeft
        case 60: RFBKeySym.shiftRight
        case 59: RFBKeySym.controlLeft
        case 62: RFBKeySym.controlRight
        case 57: RFBKeySym.capsLock
        case 55: RFBKeySym.metaLeft
        case 54: RFBKeySym.metaRight
        case 58: RFBKeySym.altLeft
        case 61: RFBKeySym.altRight
        default: nil
        }
    }
}

#else
import UIKit

struct KeyInputView: UIViewRepresentable {
    let enabled: Bool
    let onKey: (UInt32, Bool) -> Void
    func makeUIView(context: Context) -> KeyCaptureUIView {
        let view = KeyCaptureUIView()
        view.enabled = enabled
        view.onKey = onKey
        return view
    }
    func updateUIView(_ view: KeyCaptureUIView, context: Context) {
        view.enabled = enabled
        view.onKey = onKey
    }
}

final class KeyCaptureUIView: UIView {
    var enabled = false
    var onKey: ((UInt32, Bool) -> Void)?
    override var canBecomeFirstResponder: Bool { true }
    override func didMoveToWindow() { super.didMoveToWindow(); becomeFirstResponder() }

    override func pressesBegan(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        guard enabled else { return super.pressesBegan(presses, with: event) }
        for press in presses { if let symbol = symbol(for: press) { onKey?(symbol, true) } }
    }
    override func pressesEnded(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        guard enabled else { return super.pressesEnded(presses, with: event) }
        for press in presses { if let symbol = symbol(for: press) { onKey?(symbol, false) } }
    }
    override func pressesCancelled(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        pressesEnded(presses, with: event)
    }

    private func symbol(for press: UIPress) -> UInt32? {
        guard let key = press.key else { return nil }
        switch key.keyCode.rawValue {
        case 0x28, 0x58: RFBKeySym.returnKey
        case 0x29: RFBKeySym.escape
        case 0x2A: RFBKeySym.backspace
        case 0x2B: RFBKeySym.tab
        case 0x3A...0x45: RFBKeySym.function(Int(key.keyCode.rawValue - 0x3A) + 1)
        case 0x4A: RFBKeySym.home
        case 0x4B: RFBKeySym.pageUp
        case 0x4C: RFBKeySym.delete
        case 0x4D: RFBKeySym.end
        case 0x4E: RFBKeySym.pageDown
        case 0x4F: RFBKeySym.right
        case 0x50: RFBKeySym.left
        case 0x51: RFBKeySym.down
        case 0x52: RFBKeySym.up
        case 0xE0: RFBKeySym.controlLeft
        case 0xE1: RFBKeySym.shiftLeft
        case 0xE2: RFBKeySym.altLeft
        case 0xE3: RFBKeySym.metaLeft
        case 0xE4: RFBKeySym.controlRight
        case 0xE5: RFBKeySym.shiftRight
        case 0xE6: RFBKeySym.altRight
        case 0xE7: RFBKeySym.metaRight
        default: RFBKeySym.unicode(key.charactersIgnoringModifiers)
        }
    }
}
#endif
