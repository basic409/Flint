part of 'history_pipe.dart';

final _unsafePath = RegExp(
  r'[\x00-\x1f\x7f-\x9f\u061c\u200e\u200f\u2028-\u202e\u2066-\u206f\ud800-\udfff]',
  unicode: true,
);

void validateUnixEndpoint(String path) => _validateUnixEndpointPath(path);

void _validateUnixEndpointPath(String path) {
  if (path.length > maxUnixEndpointBytes ||
      !path.startsWith('/') ||
      path.contains(r'\') ||
      _unsafePath.hasMatch(path) ||
      path.split('/').skip(1).any(const {'', '.', '..'}.contains) ||
      utf8.encode(path).length > maxUnixEndpointBytes) {
    throw const FormatException('Unix 套接字路径必须是规范的绝对路径，且 UTF-8 编码后少于 100 字节。');
  }
}

String defaultUnixEndpoint() =>
    unixEndpointForHome(Platform.environment['HOME']);

String unixEndpointForHome(String? home) {
  if (home == null ||
      !home.startsWith('/') ||
      home.length > maxUnixEndpointBytes) {
    throw const FormatException('无法确定本机用户目录。');
  }
  final prefix = home.endsWith('/') ? home : '$home/';
  final path = '$prefix.flint/history.sock';
  validateUnixEndpoint(path);
  return path;
}

/// OS calls only. A host is copied to the history isolate, so it must not own
/// open handles. Keep validation, cancellation and framing outside this seam.
class UnixSocketHost {
  const UnixSocketHost();

  String? get home => Platform.environment['HOME'];
  bool get isMacOS => Platform.isMacOS;
  FileSystemEntityType type(String path) =>
      FileSystemEntity.typeSync(path, followLinks: false);
  String resolve(String path) => File(path).resolveSymbolicLinksSync();
  int mode(String path) => FileStat.statSync(path).mode & 0xfff;
  Future<ConnectionTask<Socket>> startConnect(String path) =>
      Socket.startConnect(
        InternetAddress(path, type: InternetAddressType.unix),
        0,
      );
}

/// A single cancellable dial, shared by reachability checks and live handles.
final class UnixSocketConnection {
  UnixSocketConnection([this._host = const UnixSocketHost()]);

  final UnixSocketHost _host;
  ConnectionTask<Socket>? _task;
  final _cancelled = Completer<void>();

  void cancel() {
    if (_cancelled.isCompleted) return;
    _cancelled.complete();
    _task?.cancel();
  }

  Future<Socket> open(String path) =>
      Future.any<Socket>([
        _connect(path),
        _cancelled.future.then<Socket>((_) => throw const PipeDisconnected()),
      ]).timeout(
        ipcIoTimeout,
        onTimeout: () {
          cancel();
          throw const PipeDisconnected();
        },
      );

  Future<Socket> _connect(String path) async {
    validateUnixEndpoint(path);
    try {
      if (_cancelled.isCompleted) throw const PipeDisconnected();
      _checkPermissions(path);
      final task = _task = await _host.startConnect(path);
      if (_cancelled.isCompleted) task.cancel();
      final socket = await task.socket;
      _task = null;
      try {
        if (_cancelled.isCompleted) throw const PipeDisconnected();
        // No request bytes leave the process if the store was redirected
        // while connect was outstanding.
        _checkPermissions(path);
        return socket;
      } catch (_) {
        socket.destroy();
        rethrow;
      }
    } on SocketException catch (error) {
      throw unixConnectError(error.osError?.errorCode, isMacOS: _host.isMacOS);
    } on FileSystemException catch (error) {
      throw _unixFileError(error.osError?.errorCode, isMacOS: _host.isMacOS);
    } finally {
      _task = null;
    }
  }

  void _checkPermissions(String path) {
    const denied = DesktopDaemonPermissionDenied();
    final separator = path.lastIndexOf('/');
    final parent = _checkPrivateDirectory(path.substring(0, separator), _host);
    const socketMode = 0x180; // 0600
    if (_type(path, _host) != FileSystemEntityType.unixDomainSock ||
        _host.mode(path) != socketMode ||
        _host.resolve(path) != '$parent${path.substring(separator)}') {
      throw denied;
    }
  }
}

/// The daemon owns directory creation. Window locks may only use the same
/// canonical, private store as the IPC socket.
String validateUnixPrivateDirectory(String directory) {
  validateUnixEndpoint(directory);
  try {
    return _checkPrivateDirectory(directory, const UnixSocketHost());
  } on FileSystemException catch (error) {
    throw _unixFileError(error.osError?.errorCode);
  }
}

String _checkPrivateDirectory(String parent, UnixSocketHost host) {
  const denied = DesktopDaemonPermissionDenied();
  if (parent.isEmpty) throw denied;
  // Check even ancestors of a missing store. realpath alone would treat
  // a dangling link as first launch and could start a daemon via that link.
  var prefix = '';
  var alias = '';
  for (final part in parent.substring(1).split('/')) {
    prefix = '$prefix/$part';
    final type = _type(prefix, host);
    if (type == FileSystemEntityType.link &&
        host.isMacOS &&
        const {'/tmp', '/var', '/etc'}.contains(prefix) &&
        host.resolve(prefix) == '/private$prefix') {
      alias = '/private';
    } else if (type != FileSystemEntityType.directory) {
      throw denied;
    }
  }
  const directoryMode = 0x1c0; // 0700
  final resolved = host.resolve(parent);
  if (resolved != '$alias$parent' || host.mode(parent) != directoryMode) {
    throw denied;
  }
  return resolved;
}

FileSystemEntityType _type(String path, UnixSocketHost host) {
  final type = host.type(path);
  if (type == FileSystemEntityType.notFound) {
    // typeSync also returns notFound on EACCES. Preserve the actual errno.
    host.resolve(path);
    throw const DesktopDaemonMissing();
  }
  return type;
}

PipeDisconnected unixConnectError(int? errno, {bool? isMacOS}) {
  // Darwin's ECONNREFUSED is ENODATA on Linux. Only a refused connection
  // or a missing file should cause the desktop to launch a daemon.
  final mac = isMacOS ?? Platform.isMacOS;
  final refused = mac ? 61 : 111;
  if (errno == refused) return const DesktopDaemonMissing();
  return _unixFileError(errno, isMacOS: mac);
}

PipeDisconnected _unixFileError(int? errno, {bool? isMacOS}) => switch (errno) {
  1 ||
  13 ||
  20 => const DesktopDaemonPermissionDenied(), // EPERM, EACCES, ENOTDIR
  _ when errno == ((isMacOS ?? Platform.isMacOS) ? 62 : 40) =>
    const DesktopDaemonPermissionDenied(), // ELOOP
  2 => const DesktopDaemonMissing(), // ENOENT
  _ => const PipeDisconnected(),
};
