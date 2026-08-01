import Foundation

enum RFBKeySym {
    static let backspace: UInt32 = 0xFF08
    static let tab: UInt32 = 0xFF09
    static let returnKey: UInt32 = 0xFF0D
    static let escape: UInt32 = 0xFF1B
    static let home: UInt32 = 0xFF50
    static let left: UInt32 = 0xFF51
    static let up: UInt32 = 0xFF52
    static let right: UInt32 = 0xFF53
    static let down: UInt32 = 0xFF54
    static let pageUp: UInt32 = 0xFF55
    static let pageDown: UInt32 = 0xFF56
    static let end: UInt32 = 0xFF57
    static let delete: UInt32 = 0xFFFF
    static let shiftLeft: UInt32 = 0xFFE1
    static let shiftRight: UInt32 = 0xFFE2
    static let controlLeft: UInt32 = 0xFFE3
    static let controlRight: UInt32 = 0xFFE4
    static let capsLock: UInt32 = 0xFFE5
    static let metaLeft: UInt32 = 0xFFE7
    static let metaRight: UInt32 = 0xFFE8
    static let altLeft: UInt32 = 0xFFE9
    static let altRight: UInt32 = 0xFFEA

    static func unicode(_ text: String) -> UInt32? {
        guard let scalar = text.unicodeScalars.first else { return nil }
        let value = scalar.value
        // RFB uses Latin-1 keysyms directly and 0x01000000 | UCS for other Unicode.
        return value <= 0xFF ? value : 0x0100_0000 | value
    }

    static func function(_ number: Int) -> UInt32? {
        guard (1...35).contains(number) else { return nil }
        return 0xFFBD + UInt32(number)
    }
}
