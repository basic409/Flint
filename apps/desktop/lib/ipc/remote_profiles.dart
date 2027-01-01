import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/foundation.dart';

import 'history_pipe.dart';

typedef DaemonProbe = Future<DaemonHealth> Function(DaemonEndpointProfile);

enum DaemonEndpointKind { localDefault, loopbackTcp, unixSocket }

@immutable
final class DaemonEndpointProfile {
  const DaemonEndpointProfile({
    required this.id,
    required this.name,
    required this.kind,
    this.host,
    this.port,
    this.socketPath,
    this.enabled = true,
    this.note = '',
  });

  static const local = DaemonEndpointProfile(
    id: 'local',
    name: '本机内置 Daemon',
    kind: DaemonEndpointKind.localDefault,
  );

  final String id;
  final String name;
  final DaemonEndpointKind kind;
  final String? host;
  final int? port;
  final String? socketPath;
  final bool enabled;
  final String note;

  Map<String, Object> toJson() => {
    'id': id,
    'name': name,
    'kind': kind.name,
    'host': ?host,
    'port': ?port,
    'socketPath': ?socketPath,
    'enabled': enabled,
    'note': note,
  };

  factory DaemonEndpointProfile.fromJson(Map<String, dynamic> json) {
    final profile = DaemonEndpointProfile(
      id: json['id'] as String,
      name: json['name'] as String,
      kind: DaemonEndpointKind.values.byName(json['kind'] as String),
      host: json['host'] as String?,
      port: json['port'] as int?,
      socketPath: json['socketPath'] as String?,
      enabled: json['enabled'] as bool,
      note: json['note'] as String,
    );
    final error = validateDaemonEndpointProfile(profile);
    if (error != null) throw FormatException(error);
    return profile;
  }
}

final _unsafeText = RegExp(
  r'[\x00-\x1f\x7f-\x9f\u2028-\u202e\u2066-\u2069\ud800-\udfff]',
  unicode: true,
);

/// Returns a user-facing reason on failure. Recheck at both trust boundaries
/// (loading JSON and opening a socket), independently of the settings form.
String? validateDaemonEndpointProfile(DaemonEndpointProfile profile) {
  if (!RegExp(r'^[a-zA-Z0-9_-]{1,64}$').hasMatch(profile.id)) {
    return '连接标识无效。';
  }
  if ([
    profile.name,
    profile.note,
    ?profile.host,
    ?profile.socketPath,
  ].any(_unsafeText.hasMatch)) {
    return '连接信息不能包含控制字符。';
  }
  if (profile.name.trim().isEmpty || profile.name.length > 64) {
    return '请输入连接名称，最多 64 个字符。';
  }
  if (profile.note.length > 256) return '备注最多 256 个字符。';
  const local = DaemonEndpointProfile.local;
  if (profile.kind == DaemonEndpointKind.localDefault) {
    if (profile.id != local.id ||
        profile.name != local.name ||
        !profile.enabled ||
        profile.note.isNotEmpty ||
        profile.host != null ||
        profile.port != null ||
        profile.socketPath != null) {
      return '不能修改本机内置连接。';
    }
    return null;
  }
  if (profile.id == local.id) return '连接标识已由本机内置连接使用。';
  if (profile.kind == DaemonEndpointKind.loopbackTcp) {
    if (!const {'127.0.0.1', 'localhost', '::1'}.contains(profile.host)) {
      return '仅允许本机环回地址 127.0.0.1、localhost 或 ::1。';
    }
    final port = profile.port;
    if (port == null || port < 1 || port > 65535) {
      return '端口必须是 1 到 65535 之间的整数。';
    }
    if (profile.socketPath != null) return '端口转发不能同时指定套接字路径。';
  } else {
    if (profile.host != null || profile.port != null) {
      return 'Unix 套接字不能同时指定地址或端口。';
    }
    final path = profile.socketPath;
    if (path == null ||
        !path.startsWith('/') ||
        path.contains(r'\') ||
        path.split('/').skip(1).any(const {'', '.', '..'}.contains)) {
      return '请填写本机 Unix 套接字的绝对路径，去掉重复的斜杠和相对目录。';
    }
    // Match DomainSocket::validate in the daemon's local transport.
    if (utf8.encode(path).length >= 100) {
      return '套接字路径过长，UTF-8 编码后需少于 100 字节。';
    }
  }
  return null;
}

enum DaemonHealthState {
  untested,
  checking,
  reachable,
  unreachable,
  timedOut,
  disabled,
  invalid,
  unsupported,
}

@immutable
final class DaemonHealth {
  const DaemonHealth(this.state, {this.latencyMs, this.reason});

  final DaemonHealthState state;
  final int? latencyMs;
  final String? reason;
}

Directory? _desktopDirectory() {
  final root =
      Platform.environment[Platform.isWindows ? 'LOCALAPPDATA' : 'HOME'];
  if (root == null || !Directory(root).isAbsolute) return null;
  return Directory.fromUri(
    Directory(root).uri.resolve(Platform.isWindows ? 'Flint/' : '.flint/'),
  );
}

/// Test reachability only. Never send a request or credentials to a forwarded
/// endpoint. "localhost" is pinned to IPv4 without consulting a resolver.
Future<DaemonHealth> probeDaemonProfile(
  DaemonEndpointProfile profile, {
  Duration timeout = const Duration(seconds: 2),
}) async {
  final error = validateDaemonEndpointProfile(profile);
  if (error != null) {
    return DaemonHealth(DaemonHealthState.invalid, reason: error);
  }
  if (!profile.enabled) return const DaemonHealth(DaemonHealthState.disabled);
  const timedOut = DaemonHealth(
    DaemonHealthState.timedOut,
    reason: '连接超时，请检查服务是否正在运行。',
  );
  if (timeout <= Duration.zero) return timedOut;
  final watch = Stopwatch()..start();
  try {
    if (profile.kind == DaemonEndpointKind.localDefault && Platform.isWindows) {
      // Close even if the native pipe finishes connecting after our deadline.
      await HistoryPipe.connect(HistoryPipe.desktop)
          .then((pipe) => pipe.close())
          .timeout(timeout);
    } else {
      final InternetAddress address;
      if (profile.kind == DaemonEndpointKind.loopbackTcp) {
        address = profile.host == '::1'
            ? InternetAddress.loopbackIPv6
            : InternetAddress.loopbackIPv4;
      } else {
        if (Platform.isWindows) throw UnsupportedError('Unix socket');
        final path =
            profile.socketPath ??
            _desktopDirectory()?.uri.resolve('history.sock').toFilePath();
        if (path == null) {
          return const DaemonHealth(
            DaemonHealthState.unreachable,
            reason: '无法确定本机套接字路径。',
          );
        }
        address = InternetAddress(path, type: InternetAddressType.unix);
      }
      final task = await Socket.startConnect(address, profile.port ?? 0);
      final socket = await task.socket.timeout(
        timeout,
        onTimeout: () {
          task.cancel();
          throw TimeoutException('connect');
        },
      );
      socket.destroy();
    }
    return DaemonHealth(
      DaemonHealthState.reachable,
      latencyMs: watch.elapsedMilliseconds,
    );
  } on TimeoutException {
    return timedOut;
  } on UnsupportedError {
    return const DaemonHealth(
      DaemonHealthState.unsupported,
      reason: '当前平台不支持 Unix 套接字，请使用本机端口转发。',
    );
  } on DesktopDaemonMismatch {
    return const DaemonHealth(
      DaemonHealthState.unreachable,
      reason: '本机 Daemon 与当前应用不匹配。',
    );
  } on DesktopDaemonMissing {
    return const DaemonHealth(
      DaemonHealthState.unreachable,
      reason: '未找到本机内置 Daemon。',
    );
  } on Object {
    return DaemonHealth(
      DaemonHealthState.unreachable,
      reason: switch (profile.kind) {
        DaemonEndpointKind.localDefault => '无法连接本机 Daemon，请检查服务是否正在运行。',
        DaemonEndpointKind.loopbackTcp => '无法连接本机端口，请检查端口号和 SSH 端口转发。',
        DaemonEndpointKind.unixSocket => '无法连接套接字，请检查路径和访问权限。',
      },
    );
  }
}

/// One owner per desktop window. Only the selected profile and user-defined
/// endpoints go to disk. Reachability is transient and specific to an edit.
final class DaemonProfileStore extends ChangeNotifier {
  DaemonProfileStore({File? file, this._probe = probeDaemonProfile})
    : _file = file ?? _defaultFile(),
      _memory = false {
    ready = _enqueue(_load);
  }

  DaemonProfileStore.memory({this._probe = probeDaemonProfile})
    : _file = null,
      _memory = true {
    ready = Future.value();
  }

  static File? _defaultFile() {
    final dir = _desktopDirectory();
    return dir == null
        ? null
        : File.fromUri(dir.uri.resolve('daemon-profiles.json'));
  }

  static const _local = DaemonEndpointProfile.local;
  final File? _file;
  final bool _memory;
  final DaemonProbe _probe;
  final _health = <String, DaemonHealth>{};
  bool _disposed = false;
  late final Future<void> ready;
  Future<void> _pending = Future.value();
  List<DaemonEndpointProfile> _profiles = const [_local];
  DaemonEndpointProfile _active = _local;
  String? _warning;

  List<DaemonEndpointProfile> get profiles => _profiles;
  DaemonEndpointProfile get active => _active;
  String? get warning => _warning;

  DaemonHealth healthFor(String id) =>
      _health[id] ?? const DaemonHealth(DaemonHealthState.untested);

  Future<void> probe(String id) async {
    final profile = _profiles.firstWhere((p) => p.id == id);
    if (!profile.enabled || healthFor(id).state == DaemonHealthState.checking) {
      return;
    }
    // Identity distinguishes two checks even if an id is removed and reused.
    final checking = DaemonHealth(DaemonHealthState.checking);
    _health[id] = checking;
    notifyListeners();
    DaemonHealth result;
    try {
      result = await _probe(profile);
    } on Object {
      result = const DaemonHealth(
        DaemonHealthState.unreachable,
        reason: '检测失败，请稍后重试。',
      );
    }
    if (_disposed || !identical(_health[id], checking)) return;
    _health[id] = result;
    notifyListeners();
  }

  // Serialize read-modify-write operations, including changes during startup.
  // A failed save is reported to its caller without poisoning the queue.
  Future<void> _enqueue(Future<void> Function() action) {
    final next = _pending.then((_) => action());
    _pending = next.catchError((Object _) {});
    return next;
  }

  Future<void> _load() async {
    final file = _file;
    try {
      if (file == null) throw const FileSystemException();
      if (!await file.exists()) return;
      final data =
          jsonDecode(await file.readAsString()) as Map<String, dynamic>;
      if (data['version'] != 1) throw const FormatException();
      final ids = {_local.id};
      final profiles = [_local];
      for (final entry in data['profiles'] as List) {
        final profile = DaemonEndpointProfile.fromJson(
          entry as Map<String, dynamic>,
        );
        if (!ids.add(profile.id)) throw const FormatException();
        profiles.add(profile);
      }
      _publish(profiles, data['activeId'] as String);
    } on FileSystemException {
      _warning = '无法读取连接配置，已使用本机内置 Daemon。请检查目录权限。';
    } on Object {
      _warning = '连接配置已损坏，已恢复为本机内置 Daemon。';
    }
    if (!_disposed) notifyListeners();
  }

  void _publish(List<DaemonEndpointProfile> next, String id) {
    _profiles = List.unmodifiable(next);
    _active = next.firstWhere(
      (p) => p.id == id && p.enabled,
      orElse: () => _local,
    );
    for (final profile in next) {
      if (!profile.enabled) {
        _health[profile.id] = const DaemonHealth(DaemonHealthState.disabled);
      }
    }
  }

  Future<void> upsert(DaemonEndpointProfile profile) => _enqueue(() async {
    final error = validateDaemonEndpointProfile(profile);
    if (error != null) throw FormatException(error);
    if (profile.id == _local.id) throw const FormatException('不能修改本机内置连接。');
    final next = [..._profiles];
    final index = next.indexWhere((p) => p.id == profile.id);
    if (index < 0) {
      next.add(profile);
    } else {
      next[index] = profile;
    }
    await _commit(next, _active.id, changed: profile.id);
  });

  Future<void> remove(String id) => _enqueue(() async {
    if (id == _local.id) throw const FormatException('不能删除本机内置连接。');
    final next = _profiles.where((p) => p.id != id).toList();
    if (next.length != _profiles.length) {
      await _commit(next, _active.id, changed: id);
    }
  });

  Future<void> setActive(String id) => _enqueue(() async {
    if (!_profiles.any((p) => p.id == id && p.enabled)) {
      throw const FormatException('连接不存在或已停用。');
    }
    if (id != _active.id) await _commit(_profiles, id);
  });

  Future<void> _commit(
    List<DaemonEndpointProfile> next,
    String id, {
    String? changed,
  }) async {
    if (!next.any((p) => p.id == id && p.enabled)) id = _local.id;
    if (!_memory) {
      final file = _file;
      if (file == null) throw const FileSystemException();
      final content = jsonEncode({
        'version': 1,
        'activeId': id,
        'profiles': next.skip(1).toList(),
      });
      await file.parent.create(recursive: true);
      final temp = File(
        '${file.path}.$pid.${DateTime.now().microsecondsSinceEpoch}.tmp',
      );
      await temp.create(exclusive: true);
      try {
        await temp.writeAsString(content, flush: true);
        await temp.rename(file.path);
      } on Object {
        await temp.delete();
        rethrow;
      }
    }
    _warning = null;
    _health.remove(changed);
    _publish(next, id);
    if (!_disposed) notifyListeners();
  }

  @override
  void dispose() {
    _disposed = true;
    super.dispose();
  }
}
