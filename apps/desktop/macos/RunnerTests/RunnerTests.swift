import Cocoa
import FlutterMacOS
import UniformTypeIdentifiers
import XCTest
@testable import Runner

final class RunnerTests: XCTestCase {
  func testThemeRequiresCodecBoolAndUnsignedARGB() throws {
    let fields: [String: Any] = [
      "dark": true, "captionColor": Int64(0xFF141414),
      "textColor": Int64(0xFFFFFFFF), "borderColor": 0,
    ]
    let theme = try XCTUnwrap(WindowTheme(fields))
    XCTAssertTrue(theme.dark)
    XCTAssertEqual(theme.captionColor, 0xFF141414)
    for key in fields.keys {
      var invalid = fields
      invalid[key] = nil
      XCTAssertNil(WindowTheme(invalid))
    }
    var invalid = fields
    invalid["dark"] = NSNumber(value: 1)
    XCTAssertNil(WindowTheme(invalid))
    let badColors = [NSNumber(value: true), NSNumber(value: -1),
                     NSNumber(value: Int64(0x100000000)), NSNumber(value: 1.0)]
    for value in badColors {
      invalid = fields
      invalid["captionColor"] = value
      XCTAssertNil(WindowTheme(invalid))
    }
  }

  @MainActor
  func testBundledDaemon() throws {
    let executable = try XCTUnwrap(Bundle.main.executableURL)
    let daemon = executable.deletingLastPathComponent().appendingPathComponent("flint-daemon")
    XCTAssertTrue(FileManager.default.isExecutableFile(atPath: daemon.path))
  }

  @MainActor
  func testClipboardFormatsAndLimits() throws {
    func bitmap(width: Int) throws -> NSBitmapImageRep {
      try XCTUnwrap(NSBitmapImageRep(
        bitmapDataPlanes: nil, pixelsWide: width, pixelsHigh: 1,
        bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
        colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0))
    }
    let pixel = try bitmap(width: 1)
    let png = try XCTUnwrap(pixel.representation(using: .png, properties: [:]))
    let tiff = try XCTUnwrap(pixel.tiffRepresentation)
    XCTAssertEqual(try ClipboardPNG.convert(png, from: .png).get(), png)
    let converted = try ClipboardPNG.convert(tiff, from: .tiff).get()
    XCTAssertEqual(try ClipboardPNG.convert(converted, from: .png).get(), converted)
    let image = try XCTUnwrap(pixel.cgImage)
    XCTAssertEqual(ClipboardPNG.encode(image, limit: 1), .failure(.size))
    XCTAssertEqual(ClipboardPNG.convert(tiff, from: .png), .failure(.invalid))
    XCTAssertEqual(ClipboardPNG.convert(Data(png.prefix(16)), from: .png), .failure(.invalid))
    let oversized = Data(count: 10 * 1024 * 1024 + 1)
    XCTAssertEqual(ClipboardPNG.convert(oversized, from: .png), .failure(.size))
    let wide = try bitmap(width: 16385)
    let widePNG = try XCTUnwrap(wide.representation(using: .png, properties: [:]))
    XCTAssertEqual(ClipboardPNG.convert(widePNG, from: .png), .failure(.pixels))

    let board = NSPasteboard.withUniqueName()
    defer { board.releaseGlobally() }
    board.clearContents()
    XCTAssertTrue(board.setData(png, forType: .png))
    let reader = ClipboardImageReader()
    let reply = expectation(description: "PNG payload on the platform thread")
    reader.read(from: board) { value in
      XCTAssertTrue(Thread.isMainThread)
      let payload = value as? [String: Any]
      XCTAssertEqual(payload?["mime"] as? String, "image/png")
      XCTAssertEqual((payload?["bytes"] as? FlutterStandardTypedData)?.data, png)
      reply.fulfill()
    }
    wait(for: [reply], timeout: 6)
  }

  @MainActor
  func testClipboardChangeDuringDecodeAndConcurrentRead() {
    let board = NSPasteboard.withUniqueName()
    defer { board.releaseGlobally() }
    board.clearContents()
    XCTAssertTrue(board.setData(Data([0]), forType: .png))
    let reader = ClipboardImageReader()
    let stale = expectation(description: "Changed clipboard never returns old data")
    let busy = expectation(description: "One decoder at a time")
    reader.read(from: board) { value in
      XCTAssertEqual((value as? FlutterError)?.code, "clipboard_busy")
      stale.fulfill()
    }
    // The worker can finish immediately but its reply must wait for the main queue.
    board.clearContents()
    reader.read(from: board) { value in
      XCTAssertEqual((value as? FlutterError)?.code, "clipboard_busy")
      busy.fulfill()
    }
    wait(for: [busy, stale], timeout: 3, enforceOrder: true)
  }

  @MainActor
  func testTextAndFinderPasteUsePrivatePasteboard() {
    let board = NSPasteboard.withUniqueName()
    defer { board.releaseGlobally() }
    let reader = ClipboardImageReader()
    let text = expectation(description: "Delegate plain text to Flutter")
    board.clearContents()
    XCTAssertTrue(board.setString("hello", forType: .string))
    reader.read(from: board) { result in
      XCTAssertNil(result)
      text.fulfill()
    }
    let files = expectation(description: "Filter and limit Finder items")
    let paths = ["/one.PNG", "/two.jpg", "/three.jpeg", "/four.webp", "/five.png"]
    let urls = ["file://remote/skip.png", "file:///bad%00name.jpg", "file:///skip.txt"]
      + paths.map { URL(fileURLWithPath: $0).absoluteString }
    let items = urls.map { value -> NSPasteboardItem in
      let item = NSPasteboardItem()
      item.setString(value, forType: .fileURL)
      return item
    }
    board.clearContents()
    XCTAssertTrue(board.writeObjects(items))
    reader.read(from: board) { result in
      let payload = result as? [String: Any]
      XCTAssertEqual(payload?["paths"] as? [String], Array(paths.prefix(4)))
      XCTAssertEqual(payload?["truncated"] as? Bool, true)
      files.fulfill()
    }
    wait(for: [text, files], timeout: 2)
  }
}
