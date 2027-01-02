import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';

import 'unix_clipboard.dart';

enum QuitDecision { cancel, windowOnly, stopDaemon }

/// Adapter for the GTK and AppKit runners. The shell owns the channel's
/// single method handler and can forward requestQuit to [handleWindowCall].
final class UnixWindow with WidgetsBindingObserver {
  UnixWindow({
    this.channel = const MethodChannel('flint/window'),
    TargetPlatform? platform,
    UnixClipboard? clipboard,
  }) : _platform = platform ?? defaultTargetPlatform,
       _clipboard = clipboard ?? UnixClipboard();

  final MethodChannel channel;
  final TargetPlatform _platform;
  final UnixClipboard _clipboard;
  ValueChanged<Brightness>? _onBrightness;
  Brightness? _brightness;
  bool _observing = false;
  bool _quitting = false;
  bool _disposed = false;

  Future<String?> pickWorkspace() async {
    final path = await _optional('pickWorkspace');
    if (_disposed ||
        path is! String ||
        !path.startsWith('/') ||
        path.contains(RegExp(r'[\x00-\x1f\x7f-\x9f]')) ||
        path != '/' &&
            path.split('/').skip(1).any(const {'', '.', '..'}.contains)) {
      return null;
    }
    return path;
  }

  Future<Uint8List?> readClipboardPng() async {
    final result = await _optional('readClipboardImage');
    if (_disposed) return null;
    if (result != null) return clipboardPng(result);
    final png = await _clipboard.readPng(_platform);
    return _disposed ? null : png;
  }

  /// Register with Flutter's existing dispatcher. Do not replace its handler.
  void followSystemTheme({ValueChanged<Brightness>? onChanged}) {
    if (_disposed) return;
    _onBrightness = onChanged;
    if (!_observing) {
      WidgetsBinding.instance.addObserver(this);
      _observing = true;
    }
    didChangePlatformBrightness();
  }

  @override
  void didChangePlatformBrightness() {
    if (!_observing) return;
    final next = WidgetsBinding.instance.platformDispatcher.platformBrightness;
    if (_brightness == next) return;
    _brightness = next;
    unawaited(_optional('setTheme', {'dark': next == Brightness.dark}));
    _onBrightness?.call(next);
  }

  Future<void> restoreWindow() async {
    await _optional('restoreWindow');
  }

  /// Both Unix runners currently acknowledge setHideToTray without installing
  /// a tray. Only a positive capability acknowledgement permits hiding.
  Future<bool> setHideToTray(bool enabled) async =>
      await _optional('setHideToTray', enabled) == true && enabled;

  /// Handling a platform call does not itself authorize a quit. Repeated
  /// window-close and Dock quit events share the same confirmation.
  Future<void> handleWindowCall(
    MethodCall call, {
    required Future<QuitDecision> Function() confirm,
  }) async {
    if (_disposed || call.method != 'requestQuit' || _quitting) return;
    _quitting = true;
    try {
      final decision = await confirm();
      if (_disposed || decision == QuitDecision.cancel) return;
      await _optional('confirmQuit', {
        'stopDaemon': decision == QuitDecision.stopDaemon,
      });
    } finally {
      _quitting = false;
    }
  }

  Future<Object?> _optional(String method, [Object? arguments]) async {
    if (_disposed) return null;
    try {
      final result = channel.invokeMethod<Object?>(method, arguments);
      // A native folder picker can remain open until the user responds.
      if (method == 'pickWorkspace') return await result;
      return await result.timeout(
        const Duration(seconds: 2),
        onTimeout: () => null,
      );
    } on MissingPluginException {
      return null;
    } on PlatformException {
      return null;
    }
  }

  void dispose() {
    _disposed = true;
    if (_observing) WidgetsBinding.instance.removeObserver(this);
    _observing = false;
    _onBrightness = null;
  }
}
