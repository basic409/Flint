import Cocoa
import XCTest

final class RunnerTests: XCTestCase {
  @MainActor
  func testBundledDaemon() throws {
    let executable = try XCTUnwrap(Bundle.main.executableURL)
    let daemon = executable.deletingLastPathComponent().appendingPathComponent("flint-daemon")
    XCTAssertTrue(FileManager.default.isExecutableFile(atPath: daemon.path))
  }
}
