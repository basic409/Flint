import Cocoa
import UniformTypeIdentifiers
import XCTest
@testable import Runner

final class RunnerTests: XCTestCase {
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
      XCTAssertNotNil(payload?["bytes"])
      reply.fulfill()
    }
    wait(for: [reply], timeout: 6)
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
    let items = (["/skip.txt"] + paths).map { path -> NSPasteboardItem in
      let item = NSPasteboardItem()
      item.setString(URL(fileURLWithPath: path).absoluteString, forType: .fileURL)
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
