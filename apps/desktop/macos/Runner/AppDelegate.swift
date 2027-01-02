import Cocoa
import FlutterMacOS

@main
class AppDelegate: FlutterAppDelegate {
  override func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
    // Command-Q and Quit in the Dock bypass NSWindowDelegate.
    guard let window = mainFlutterWindow as? MainFlutterWindow else { return .terminateNow }
    return window.requestQuit() ? .terminateNow : .terminateCancel
  }

  override func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
    return true
  }

  override func applicationSupportsSecureRestorableState(_ app: NSApplication) -> Bool {
    return true
  }
}
