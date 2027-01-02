import 'dart:async';
import 'dart:io';
import 'dart:typed_data';

import 'package:flutter/foundation.dart' show TargetPlatform;

const maxClipboardPngBytes = 10 * 1024 * 1024;

/// Accept only a bounded PNG container. Never open paths supplied by the
/// clipboard. Image decoding is left to the consumer.
Uint8List? clipboardPng(Object? value) {
  final bytes = value is Map ? value['bytes'] : value;
  if (bytes is! Uint8List ||
      bytes.length < 45 ||
      bytes.length > maxClipboardPngBytes) {
    return null;
  }
  final data = ByteData.sublistView(bytes);
  if (data.getUint32(0) != 0x89504e47 ||
      data.getUint32(4) != 0x0d0a1a0a ||
      data.getUint32(8) != 13 ||
      data.getUint32(12) != 0x49484452 ||
      data.getUint32(16) == 0 ||
      data.getUint32(20) == 0) {
    return null;
  }
  var image = false;
  for (var offset = 33; offset <= bytes.length - 12;) {
    final size = data.getUint32(offset);
    final tag = data.getUint32(offset + 4);
    offset += 12 + size;
    if (tag == 0x49444154 && size > 0) image = true; // IDAT
    if (tag == 0x49454e44) {
      // IEND
      return image && size == 0 && offset == bytes.length ? bytes : null;
    }
  }
  return null;
}

// Both current Unix runners return null for readClipboardImage. Ask only
// for image/png and stream binary bytes directly, without shell or temp files.
const _pasteboard = r'''
ObjC.import('AppKit');
(function () {
  const pasteboard = $.NSPasteboard.generalPasteboard;
  const data = pasteboard.dataForType($.NSPasteboardTypePNG);
  if (data && !data.isNil() && data.length <= 10485760) {
    $.NSFileHandle.fileHandleWithStandardOutput.writeData(data);
  }
})();
''';

typedef ClipboardProcess = Future<Process> Function(String, List<String>);

final class UnixClipboard {
  UnixClipboard({ClipboardProcess? start, Map<String, String>? environment})
    : _start = start ?? Process.start,
      _environment = environment ?? Platform.environment;

  final ClipboardProcess _start;
  final Map<String, String> _environment;

  Future<Uint8List?> readPng(TargetPlatform platform) async {
    if (platform == TargetPlatform.macOS) {
      return _read('/usr/bin/osascript', [
        '-l',
        'JavaScript',
        '-e',
        _pasteboard,
      ]);
    }
    if (platform == TargetPlatform.linux) {
      if (_environment['WAYLAND_DISPLAY']?.isNotEmpty == true) {
        final png = await _read('/usr/bin/wl-paste', [
          '--no-newline',
          '--type',
          'image/png',
        ]);
        if (png != null) return png;
      }
      if (_environment['DISPLAY']?.isNotEmpty == true) {
        return _read('/usr/bin/xclip', [
          '-selection',
          'clipboard',
          '-t',
          'image/png',
          '-o',
        ]);
      }
    }
    return null;
  }

  Future<Uint8List?> _read(String executable, List<String> args) async {
    Process? child;
    try {
      final process = child = await _start(executable, args);
      final buffer = BytesBuilder(copy: false);
      await Future.wait<void>([
        process.stdin.close(),
        process.stderr.drain<void>(),
        process.stdout.forEach((chunk) {
          if (chunk.length > maxClipboardPngBytes - buffer.length) {
            throw const FormatException('剪贴板图片超过 10 MiB 上限。');
          }
          buffer.add(chunk);
        }),
        process.exitCode.then((code) {
          child = null;
          if (code != 0) throw ProcessException(executable, args, '', code);
        }),
      ], eagerError: true).timeout(const Duration(seconds: 2));
      return clipboardPng(buffer.takeBytes());
    } on Exception {
      // Missing utility, no graphical session, empty clipboard or timeout.
      return null;
    } on UnsupportedError {
      return null;
    } finally {
      child?.kill(ProcessSignal.sigkill);
    }
  }
}
