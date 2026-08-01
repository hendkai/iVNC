import Foundation
import CommonCrypto

enum VNCAuth {
    static func response(challenge: Data, password: String) throws -> Data {
        guard challenge.count == 16 else { throw RFBError.protocolViolation("Invalid VNC challenge") }
        var key = Array(password.utf8.prefix(8))
        key += Array(repeating: 0, count: 8 - key.count)
        key = key.map(reverseBits)
        var output = Data(count: 16)
        var moved = 0
        let status = output.withUnsafeMutableBytes { out in
            challenge.withUnsafeBytes { input in
                key.withUnsafeBytes { keyBytes in
                    CCCrypt(CCOperation(kCCEncrypt), CCAlgorithm(kCCAlgorithmDES),
                            CCOptions(kCCOptionECBMode), keyBytes.baseAddress, kCCKeySizeDES,
                            nil, input.baseAddress, 16, out.baseAddress, 16, &moved)
                }
            }
        }
        guard status == kCCSuccess, moved == 16 else {
            throw RFBError.protocolViolation("DES authentication failed locally")
        }
        return output
    }

    private static func reverseBits(_ byte: UInt8) -> UInt8 {
        var x = byte
        x = (x >> 4) | (x << 4)
        x = ((x & 0xCC) >> 2) | ((x & 0x33) << 2)
        return ((x & 0xAA) >> 1) | ((x & 0x55) << 1)
    }
}
