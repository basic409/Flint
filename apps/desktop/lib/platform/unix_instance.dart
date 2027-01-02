import 'dart:async';
import 'dart:io';

import '../ipc/history_pipe.dart';

enum InstanceRole { primary, secondary, unavailable }

/// Acquire after daemon bootstrap. Only a confirmed secondary should skip
/// opening a window. Missing private storage or file watching is non-fatal.
final class UnixDesktopInstance {
  UnixDesktopInstance._(this.role, [this._lock, this._restore]);

  final InstanceRole role;
  final RandomAccessFile? _lock;
  final Future<void> Function()? _restore;
  StreamSubscription<FileSystemEvent>? _watch;
  bool _closed = false;

  // POSIX locks belong to the process. A second open/close on the same inode
  // from this isolate could inadvertently release our first lock.
  static final _owners = <String, UnixDesktopInstance>{};

  static UnixDesktopInstance acquire({
    required Future<void> Function() restoreWindow,
    String? home,
  }) {
    UnixDesktopInstance unavailable() =>
        UnixDesktopInstance._(InstanceRole.unavailable);
    if (!(Platform.isLinux || Platform.isMacOS)) return unavailable();

    RandomAccessFile? handle;
    try {
      final socket = unixEndpointForHome(home ?? Platform.environment['HOME']);
      final store = File(socket).parent;
      final canonical = Directory(validateUnixPrivateDirectory(store.path));
      final file = File.fromUri(canonical.uri.resolve('desktop.lock'));
      final owner = _owners[file.path];
      if (owner != null) {
        unawaited(owner._activate());
        return UnixDesktopInstance._(InstanceRole.secondary);
      }
      final type = FileSystemEntity.typeSync(file.path, followLinks: false);
      if (type != FileSystemEntityType.file &&
          type != FileSystemEntityType.notFound) {
        return unavailable();
      }
      handle = file.openSync(mode: FileMode.append);
      try {
        handle.lockSync(FileLock.exclusive);
      } on FileSystemException catch (error) {
        // EAGAIN on Linux and Darwin. Other errors do not establish that
        // another window exists.
        if (error.osError?.errorCode != (Platform.isMacOS ? 35 : 11)) rethrow;
        file.setLastModifiedSync(DateTime.now());
        return UnixDesktopInstance._(InstanceRole.secondary);
      }
      final instance = UnixDesktopInstance._(
        InstanceRole.primary,
        handle,
        restoreWindow,
      );
      _owners[file.path] = instance;
      handle = null;
      instance._listen(file);
      return instance;
    } on Exception {
      return unavailable();
    } finally {
      _release(handle);
    }
  }

  void _listen(File file) {
    try {
      _watch = file.parent
          .watch(events: FileSystemEvent.modify)
          .listen(
            (event) {
              if (event.path == file.path) unawaited(_activate());
            },
            onError: (Object _) {},
            cancelOnError: true,
          );
    } on FileSystemException {
      // The lock remains authoritative on filesystems without watches.
    } on UnsupportedError {
      // Showing a minimized window is optional.
    }
  }

  Future<void> _activate() async {
    if (_closed) return;
    try {
      await _restore?.call();
    } on Exception {
      // The window channel can disappear during shutdown.
    }
  }

  static void _release(RandomAccessFile? handle) {
    try {
      handle?.closeSync();
    } on FileSystemException {
      // The kernel releases any remaining advisory lock on process exit.
    }
  }

  Future<void> close() async {
    if (_closed) return;
    _closed = true;
    final lock = _lock;
    if (lock == null) return;
    _owners.remove(lock.path);
    // Never unlink the file. Competing processes must lock the same inode.
    _release(lock);
    await _watch?.cancel();
  }
}
