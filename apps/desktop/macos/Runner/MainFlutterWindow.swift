import Cocoa
import FlutterMacOS
import UniformTypeIdentifiers

// NSNumber also bridges the integers 0 and 1 to Bool. Only accept codec booleans.
private func isBoolean(_ value: Any?) -> Bool {
  guard let number = value as? NSNumber else { return false }
  return CFGetTypeID(number) == CFBooleanGetTypeID()
}

struct WindowTheme {
  let dark: Bool
  let captionColor: UInt32

  init?(_ fields: [String: Any]?) {
    func color(_ value: Any?) -> UInt32? {
      guard let number = value as? NSNumber, !isBoolean(number),
            !CFNumberIsFloatType(number as CFNumber) else { return nil }
      return number as? UInt32
    }
    guard let fields = fields, let dark = fields["dark"] as? Bool, isBoolean(fields["dark"]),
          let caption = color(fields["captionColor"]),
          color(fields["textColor"]) != nil, color(fields["borderColor"]) != nil
    else { return nil }
    self.dark = dark
    captionColor = caption
  }
}

class MainFlutterWindow: NSWindow, NSWindowDelegate {
  private var channel: FlutterMethodChannel?
  private var confirmed = false
  private var minimizeOnClose = false
  private var daemon: Process?
  private let clipboard = ClipboardImageReader()

  override func awakeFromNib() {
    // Mirror std::env::home_dir before either Dart or the child reads HOME.
    if getenv("HOME") == nil, let user = getpwuid(getuid()) {
      setenv("HOME", user.pointee.pw_dir, 0)
    }

    let project = FlutterDartProject()
    let arguments = CommandLine.arguments.dropFirst()
    if arguments.first == "--history" || arguments.first == "--trace-history" {
      project.dartEntrypointArguments = Array(arguments)
    }
    let controller = FlutterViewController(project: project)
    applyTheme(dark: false, color: 0xFFF5F5F5)
    contentViewController = controller
    contentMinSize = NSSize(width: 960, height: 640)
    setContentSize(NSSize(width: 1280, height: 840))
    center()
    delegate = self

    RegisterGeneratedPlugins(registry: controller)
    let channel = FlutterMethodChannel(
      name: "flint/window", binaryMessenger: controller.engine.binaryMessenger)
    channel.setMethodCallHandler { [weak self] call, result in
      guard let self = self else {
        result(FlutterMethodNotImplemented)
        return
      }
      self.handle(call, result: result)
    }
    self.channel = channel
    super.awakeFromNib()
  }

  func windowShouldClose(_ sender: NSWindow) -> Bool {
    // The Dock is the macOS restore surface. Command-Q always asks Dart.
    if minimizeOnClose && !confirmed {
      miniaturize(nil)
      return false
    }
    return requestQuit()
  }

  func requestQuit() -> Bool {
    if confirmed { return true }
    channel?.invokeMethod("requestQuit", arguments: nil)
    // Returning from the method call is not consent. Dart may show a warning.
    return false
  }

  private func handle(_ call: FlutterMethodCall, result: @escaping FlutterResult) {
    let args = call.arguments as? [String: Any]
    switch call.method {
    case "startDaemon":
      do {
        try startDaemon()
      } catch {
        result(FlutterError(code: "daemon", message: "Cannot start flint-daemon", details: nil))
        return
      }
    case "pickWorkspace", "pickImages":
      pickFiles(images: call.method == "pickImages", result: result)
      return
    case "restoreWindow":
      NSApp.activate(ignoringOtherApps: true)
      if isMiniaturized { deminiaturize(nil) }
      makeKeyAndOrderFront(nil)
    case "confirmQuit":
      guard let stopDaemon = args?["stopDaemon"] as? Bool,
            isBoolean(args?["stopDaemon"]) else {
        result(FlutterError(code: "invalid_args", message: "Expected stopDaemon", details: nil))
        return
      }
      result(nil)
      if confirmed { return }
      confirmed = true
      clipboard.cancel()
      if stopDaemon, let child = daemon, child.isRunning {
        child.interrupt()
      }
      DispatchQueue.main.async { NSApp.terminate(nil) }
      return
    case "setTheme":
      guard let theme = WindowTheme(args) else {
        result(FlutterError(code: "invalid_args", message: "Expected dark and ARGB colors", details: nil))
        return
      }
      applyTheme(dark: theme.dark, color: theme.captionColor)
    case "setHideToTray":
      guard let value = call.arguments as? Bool, isBoolean(call.arguments) else {
        result(FlutterError(code: "invalid_args", message: "Expected bool", details: nil))
        return
      }
      minimizeOnClose = value
    case "readClipboardImage":
      clipboard.read(from: NSPasteboard.general, result: result)
      return
    default:
      result(FlutterMethodNotImplemented)
      return
    }
    result(nil)
  }

  private func applyTheme(dark: Bool, color: UInt32) {
    // AppKit derives the native title text and border from the appearance.
    appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
    titlebarAppearsTransparent = true
    backgroundColor = NSColor(
      srgbRed: CGFloat((color >> 16) & 0xff) / 255,
      green: CGFloat((color >> 8) & 0xff) / 255,
      blue: CGFloat(color & 0xff) / 255, alpha: 1)
  }

  private func startDaemon() throws {
    if daemon?.isRunning == true { return }
    guard let executable = Bundle.main.executableURL else {
      throw CocoaError(.fileNoSuchFile)
    }
    let url = executable.deletingLastPathComponent().appendingPathComponent("flint-daemon")
    let attributes = try url.resourceValues(forKeys: [.isRegularFileKey, .isSymbolicLinkKey])
    guard attributes.isRegularFile == true, attributes.isSymbolicLink == false else {
      throw CocoaError(.fileReadNoPermission)
    }
    let child = Process()
    child.executableURL = url
    child.arguments = ["desktop-serve"]
    child.standardInput = FileHandle.nullDevice
    try child.run()
    daemon = child
  }

  private func pickFiles(images: Bool, result: @escaping FlutterResult) {
    let panel = NSOpenPanel()
    panel.canChooseDirectories = !images
    panel.canChooseFiles = images
    panel.allowsMultipleSelection = images
    panel.canCreateDirectories = false
    if images { panel.allowedContentTypes = [.png, .jpeg, .webP] }
    panel.beginSheetModal(for: self) { response in
      if images {
        let limit = ClipboardImageReader.maxFiles
        result(response == .OK ? panel.urls.prefix(limit).filter(\.isFileURL).map(\.path) : [])
      } else if response != .OK {
        result(nil)
      } else if let url = panel.url, url.isFileURL {
        result(url.path)
      } else {
        result(FlutterError(code: "picker", message: "Cannot select folder", details: nil))
      }
    }
  }
}
