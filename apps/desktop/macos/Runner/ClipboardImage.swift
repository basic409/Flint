import Cocoa
import FlutterMacOS
import ImageIO
import UniformTypeIdentifiers

// Only the platform thread touches AppKit and replies to Flutter. Keep at most
// one decoder alive, even if the caller has already received a timeout.
@MainActor
final class ClipboardImageReader {
  static let maxFiles = 4
  private var decoding = false
  private var pending: FlutterResult?
  private var timeout: DispatchWorkItem?

  func read(from board: NSPasteboard, result: @escaping FlutterResult) {
    guard !decoding else {
      result(ClipboardFailure.busy.error)
      return
    }
    let change = board.changeCount
    let types = board.types ?? []
    if !types.contains(.png), types.contains(.fileURL) {
      // Finder can also advertise a TIFF preview of the file's icon.
      var paths: [String] = []
      for item in (board.pasteboardItems ?? []).prefix(64) {
        guard let value = item.string(forType: .fileURL),
              value.utf8.count <= 4096, !value.contains("%00"),
              let url = URL(string: value), url.isFileURL,
              (url.host ?? "").isEmpty || url.host?.lowercased() == "localhost",
              url.path.hasPrefix("/"), !url.path.contains("\0"),
              ["png", "jpg", "jpeg", "webp"].contains(url.pathExtension.lowercased())
        else { continue }
        paths.append(url.path)
        if paths.count > Self.maxFiles { break }
      }
      guard board.changeCount == change else {
        result(ClipboardFailure.busy.error)
        return
      }
      if paths.isEmpty {
        result(nil)
      } else {
        var payload: [String: Any] = ["paths": Array(paths.prefix(Self.maxFiles))]
        if paths.count > Self.maxFiles { payload["truncated"] = true }
        result(payload)
      }
      return
    }

    guard let type = board.availableType(from: [.png, .tiff]) else {
      // Only fall through to Flutter's normal text paste for the same clipboard.
      result(board.changeCount == change ? nil : ClipboardFailure.busy.error)
      return
    }
    guard let data = board.data(forType: type) else {
      result(ClipboardFailure.read.error)
      return
    }
    guard board.changeCount == change else {
      result(ClipboardFailure.busy.error)
      return
    }
    decoding = true
    // A screenshot can change while ImageIO is still decoding the previous one.
    pending = { value in
      result(board.changeCount == change ? value : ClipboardFailure.busy.error)
    }
    let timer = DispatchWorkItem { [weak self] in self?.finish(ClipboardFailure.busy.error) }
    timeout = timer
    DispatchQueue.main.asyncAfter(deadline: .now() + 5, execute: timer)
    let format: UTType = type == .png ? .png : .tiff
    DispatchQueue.global(qos: .userInitiated).async {
      let image = autoreleasepool { ClipboardPNG.convert(data, from: format) }
      DispatchQueue.main.async { [weak self] in
        guard let self = self else { return }
        self.decoding = false
        guard self.pending != nil else { return }
        switch image {
        case .success(let png):
          let payload: [String: Any] = ["mime": "image/png", "bytes": FlutterStandardTypedData(bytes: png)]
          self.finish(payload)
        case .failure(let failure):
          self.finish(failure.error)
        }
      }
    }
  }

  func cancel() {
    finish(ClipboardFailure.read.error)
  }

  private func finish(_ value: Any?) {
    timeout?.cancel()
    timeout = nil
    let reply = pending
    pending = nil
    reply?(value)
  }
}

enum ClipboardFailure: String, Error {
  case read = "clipboard_read"
  case invalid = "clipboard_invalid"
  case size = "clipboard_size"
  case pixels = "clipboard_pixels"
  case busy = "clipboard_busy"

  var error: FlutterError {
    FlutterError(code: rawValue, message: "Cannot paste clipboard image", details: nil)
  }
}

enum ClipboardPNG {
  static let maxBytes = 10 * 1024 * 1024
  static let maxPixels = 16 * 1024 * 1024

  static func convert(_ data: Data, from type: UTType) -> Result<Data, ClipboardFailure> {
    // TIFF screenshots can be uncompressed. Bound both the source and the
    // decoded surface before requesting any pixels from ImageIO.
    guard data.count <= (type == .png ? maxBytes : 4 * maxPixels + 1024 * 1024)
    else { return .failure(.size) }
    guard let source = CGImageSourceCreateWithData(data as CFData, nil),
          CGImageSourceGetType(source) as String? == type.identifier,
          CGImageSourceGetCount(source) == 1,
          let properties = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any],
          let width = properties[kCGImagePropertyPixelWidth] as? Int,
          let height = properties[kCGImagePropertyPixelHeight] as? Int,
          width > 0, height > 0 else { return .failure(.invalid) }
    guard width <= 16384, height <= 16384, width * height <= maxPixels,
          (properties[kCGImagePropertyDepth] as? Int ?? 8) <= 16
    else { return .failure(.pixels) }
    let options = [kCGImageSourceShouldCacheImmediately: true] as CFDictionary
    guard let image = CGImageSourceCreateImageAtIndex(source, 0, options),
          CGImageSourceGetStatusAtIndex(source, 0) == .statusComplete
    else { return .failure(.invalid) }
    if type == .png { return .success(data) }
    return encode(image, limit: maxBytes)
  }

  // Stop growing the buffer as soon as an incompressible TIFF exceeds the
  // wire limit. Checking NSMutableData.length after encoding is too late.
  private final class Output {
    let limit: Int
    var data = Data()
    var overflow = false

    init(limit: Int) { self.limit = limit }
  }

  static func encode(_ image: CGImage, limit: Int) -> Result<Data, ClipboardFailure> {
    let output = Output(limit: limit)
    var callbacks = CGDataConsumerCallbacks(putBytes: { info, bytes, count in
      guard let info = info else { return 0 }
      let buffer = Unmanaged<Output>.fromOpaque(info).takeUnretainedValue()
      guard !buffer.overflow, count <= buffer.limit - buffer.data.count else {
        buffer.overflow = true
        return 0
      }
      buffer.data.append(contentsOf: UnsafeRawBufferPointer(start: bytes, count: count))
      return count
    }, releaseConsumer: { info in
      if let info = info { Unmanaged<Output>.fromOpaque(info).release() }
    })
    let context = Unmanaged.passRetained(output)
    guard let consumer = CGDataConsumer(info: context.toOpaque(), callbacks: &callbacks) else {
      context.release()
      return .failure(.read)
    }
    guard let destination = CGImageDestinationCreateWithDataConsumer(
      consumer, UTType.png.identifier as CFString, 1, nil)
    else { return .failure(.read) }
    CGImageDestinationAddImage(destination, image, nil)
    let complete = CGImageDestinationFinalize(destination)
    guard !output.overflow else { return .failure(.size) }
    guard complete else { return .failure(.read) }
    return .success(output.data)
  }
}
