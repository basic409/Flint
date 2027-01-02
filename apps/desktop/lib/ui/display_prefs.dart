import 'dart:convert';
import 'dart:io';

import 'package:material_ui/material_ui.dart';

import 'tokens.dart';

/// Only conversation content inherits the reading size. Window controls,
/// composer and inspector keep the system text scale and theme typography.
class FlintDisplay extends InheritedNotifier<DisplayPrefs> {
  const FlintDisplay({
    super.key,
    required super.notifier,
    required super.child,
  });

  static double scaleOf(BuildContext context) =>
      context
          .dependOnInheritedWidgetOfExactType<FlintDisplay>()
          ?.notifier
          ?.size
          .scale ??
      1;

  static double lineNumberWidth(
    BuildContext context,
    int digits,
    double size, {
    double digitWidth = 7.5,
  }) {
    // Preserve the original gutters at 100%. When zoomed, measure the actual
    // monospace digits so a fallback font cannot wrap the line numbers.
    if (scaleOf(context) == 1) return digits * digitWidth;
    return TextPainter.computeWidth(
      text: TextSpan(
        text: '0' * digits.clamp(2, 20),
        style: FlintText.code.copyWith(fontSize: size),
      ),
      textDirection: Directionality.of(context),
      textScaler: MediaQuery.textScalerOf(context),
    ).ceilToDouble();
  }
}

enum ReadingSize {
  small(92),
  standard(100),
  large(110);

  const ReadingSize(this.percent);
  final int percent;
  double get scale => percent / 100;
}

/// Owned by the desktop shell. Embedded shells can use in-memory preferences.
class DisplayPrefs extends ChangeNotifier {
  DisplayPrefs({File? file, this.onSaveError}) : _file = file {
    if (file == null) return;
    try {
      // Bound reads before the first frame, including malformed files.
      if (FileSystemEntity.typeSync(file.path, followLinks: false) !=
          FileSystemEntityType.file) {
        return;
      }
      final handle = file.openSync();
      try {
        final bytes = handle.readSync(1025);
        if (bytes.length > 1024) return;
        final data = jsonDecode(utf8.decode(bytes));
        if (data is! Map<String, dynamic>) return;
        _size =
            ReadingSize.values
                .where((s) => s.percent == data['fontPercent'])
                .firstOrNull ??
            _size;
      } finally {
        handle.closeSync();
      }
    } on FormatException {
      // A damaged preference file must never block startup.
    } on FileSystemException {
      // Keep the defaults when the profile is unavailable.
    }
  }

  static File? get localFile {
    final env = Platform.environment;
    final root = env[Platform.isWindows ? 'LOCALAPPDATA' : 'HOME'];
    if (root == null || !Directory(root).isAbsolute) return null;
    final base = Directory(root).uri;
    if (Platform.isWindows) {
      return File.fromUri(base.resolve('Flint/display-prefs.json'));
    }
    // Keep UI preferences outside the daemon's private socket directory.
    if (Platform.isMacOS) {
      return File.fromUri(
        base.resolve('Library/Application Support/Flint/display-prefs.json'),
      );
    }
    final xdg = env['XDG_CONFIG_HOME'];
    final config = xdg != null && Directory(xdg).isAbsolute
        ? Directory(xdg).uri
        : base.resolve('.config/');
    return File.fromUri(config.resolve('flint/display-prefs.json'));
  }

  final File? _file;
  final VoidCallback? onSaveError;
  bool _disposed = false;
  ReadingSize _size = ReadingSize.standard;
  ReadingSize get size => _size;
  Future<void> _pending = Future.value();
  // A quit request may race with another edit while the first rename awaits I/O.
  Future<void> get saved async {
    while (true) {
      final tail = _pending;
      await tail;
      if (identical(tail, _pending)) return;
    }
  }

  @override
  void dispose() {
    // Finish accepted writes, but detach the UI from any late completion.
    _disposed = true;
    super.dispose();
  }

  void stepSize(int delta) => update(
    size: ReadingSize
        .values[(_size.index + delta).clamp(0, ReadingSize.values.length - 1)],
  );

  void update({required ReadingSize size}) {
    if (_disposed || size == _size) return;
    _size = size;
    final file = _file;
    if (file != null) {
      final json = jsonEncode({'fontPercent': _size.percent});
      // Serialize rapid changes so an older write cannot win the rename.
      _pending = _pending.then((_) async {
        try {
          await _replace(file, json);
        } on FileSystemException {
          if (!_disposed) onSaveError?.call();
        }
      });
    }
    notifyListeners();
  }

  static Future<void> _replace(File file, String json) async {
    await file.parent.create(recursive: true);
    final temp = File(
      '${file.path}.$pid.${DateTime.now().microsecondsSinceEpoch}.tmp',
    );
    await temp.create(exclusive: true);
    try {
      await temp.writeAsString(json, flush: true);
      await temp.rename(file.path);
    } on FileSystemException {
      if (await temp.exists()) await temp.delete();
      rethrow;
    }
  }
}
