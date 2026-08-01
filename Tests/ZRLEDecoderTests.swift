import XCTest
@testable import iVNC

final class ZRLEDecoderTests: XCTestCase {
    func testRawTileExpandsCPixelToBGRA() throws {
        let encoded = Data([0, 1, 2, 3, 4, 5, 6])
        XCTAssertEqual(try ZRLETileDecoder.decode(encoded, width: 2, height: 1),
                       Data([1, 2, 3, 255, 4, 5, 6, 255]))
    }

    func testSolidTileFillsEveryPixel() throws {
        let encoded = Data([1, 10, 20, 30])
        XCTAssertEqual(try ZRLETileDecoder.decode(encoded, width: 2, height: 2),
                       Data([10, 20, 30, 255, 10, 20, 30, 255,
                             10, 20, 30, 255, 10, 20, 30, 255]))
    }

    func testPackedPaletteUsesRowPaddedMostSignificantBits() throws {
        // Palette entries A/B followed by indexes A, B, A in the high three bits.
        let encoded = Data([2, 1, 2, 3, 4, 5, 6, 0b0100_0000])
        XCTAssertEqual(try ZRLETileDecoder.decode(encoded, width: 3, height: 1),
                       Data([1, 2, 3, 255, 4, 5, 6, 255, 1, 2, 3, 255]))
    }

    func testPlainRLELengthIsOnePlusExtensionBytes() throws {
        let encoded = Data([128, 7, 8, 9, 3]) // 1 + 3 = four pixels
        XCTAssertEqual(try ZRLETileDecoder.decode(encoded, width: 4, height: 1),
                       Data(Array(repeating: [UInt8](arrayLiteral: 7, 8, 9, 255), count: 4).flatMap { $0 }))
    }

    func testPaletteRLE() throws {
        // Two colors, then palette index 1 with an extended run of four pixels.
        let encoded = Data([130, 1, 2, 3, 7, 8, 9, 0x81, 3])
        XCTAssertEqual(try ZRLETileDecoder.decode(encoded, width: 4, height: 1),
                       Data(Array(repeating: [UInt8](arrayLiteral: 7, 8, 9, 255), count: 4).flatMap { $0 }))
    }

    func testRejectsRunBeyondTile() {
        let encoded = Data([128, 7, 8, 9, 4]) // five pixels into a four-pixel tile
        XCTAssertThrowsError(try ZRLETileDecoder.decode(encoded, width: 4, height: 1))
    }

    func testRejectsTrailingBytes() {
        XCTAssertThrowsError(try ZRLETileDecoder.decode(Data([1, 1, 2, 3, 99]), width: 1, height: 1))
    }
}
