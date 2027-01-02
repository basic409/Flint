import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flint/platform/unix_clipboard.dart';
import 'package:flint/platform/unix_instance.dart';
import 'package:flint/platform/unix_window.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

final _png = base64Decode(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8'
  'AAQUBAScY42YAAAAASUVORK5CYII=',
);

class _Input extends Fake implements IOSink {
  @override
  Future<void> close() async {}
}

class _Child extends Fake implements Process {
  _Child(this.stdout, this.exitCode);
  @override
  final Stream<List<int>> stdout;
  @override
  final Future<int> exitCode;
  @override
  Stream<List<int>> get stderr => const Stream.empty();
  @override
  IOSink get stdin => _Input();
  bool killed = false;
  @override
  bool kill([ProcessSignal signal = ProcessSignal.sigterm]) => killed = true;
}

void main() {
  final binding = TestWidgetsFlutterBinding.ensureInitialized();
  const channel = MethodChannel('flint/window');
  final messenger = binding.defaultBinaryMessenger;
  tearDown(() => messenger.setMockMethodCallHandler(channel, null));

  for (final platform in [TargetPlatform.linux, TargetPlatform.macOS]) {
    testWidgets('$platform workspace and PNG use native results first', (
      tester,
    ) async {
      final window = UnixWindow(
        platform: platform,
        clipboard: UnixClipboard(
          start: (_, _) => fail('Unnecessary clipboard process'),
        ),
      );
      addTearDown(window.dispose);
      Object? result;
      final methods = <String>[];
      messenger.setMockMethodCallHandler(channel, (call) async {
        methods.add(call.method);
        return result;
      });
      for (final invalid in [
        null,
        '',
        'file://host',
        '/tmp//x',
        '/tmp/../x',
        '/tmp/name\x00',
        42,
      ]) {
        result = invalid;
        expect(await window.pickWorkspace(), isNull);
      }
      result = '/用户/Work Space';
      expect(await window.pickWorkspace(), result);
      expect(methods.toSet(), {'pickWorkspace'});
      result = {'bytes': _png};
      expect(await window.readClipboardPng(), _png);
      expect(methods.last, 'readClipboardImage');
      for (final invalid in [
        {
          'paths': ['/tmp/file.png'],
        },
        Uint8List(100),
        _png.sublist(0, _png.length - 1),
        Uint8List(maxClipboardPngBytes + 1),
      ]) {
        result = invalid;
        expect(await window.readClipboardPng(), isNull);
      }
    });

    testWidgets('$platform system theme follows changes and stops on dispose', (
      tester,
    ) async {
      final window = UnixWindow(platform: platform);
      addTearDown(window.dispose);
      final calls = <MethodCall>[];
      messenger.setMockMethodCallHandler(channel, (call) async {
        calls.add(call);
        return null;
      });
      final dispatcher = tester.binding.platformDispatcher;
      addTearDown(dispatcher.clearPlatformBrightnessTestValue);
      dispatcher.platformBrightnessTestValue = Brightness.light;
      final changes = <Brightness>[];
      window.followSystemTheme(onChanged: changes.add);
      window.followSystemTheme(onChanged: changes.add);
      dispatcher.platformBrightnessTestValue = Brightness.dark;
      await tester.pump();
      window.dispose();
      dispatcher.platformBrightnessTestValue = Brightness.light;
      await tester.pump();
      expect(changes, [Brightness.light, Brightness.dark]);
      expect(calls.map((c) => c.method), ['setTheme', 'setTheme']);
      expect(calls.map((c) => c.arguments), [
        {'dark': false},
        {'dark': true},
      ]);
    });

    testWidgets('$platform null tray capability preserves guarded close', (
      tester,
    ) async {
      final window = UnixWindow(platform: platform);
      addTearDown(window.dispose);
      final calls = <MethodCall>[];
      messenger.setMockMethodCallHandler(channel, (call) async {
        calls.add(call);
        return null;
      });
      expect(await window.setHideToTray(true), isFalse);
      await window.restoreWindow();
      const quit = MethodCall('requestQuit');
      final answer = Completer<QuitDecision>();
      final first = window.handleWindowCall(quit, confirm: () => answer.future);
      await window.handleWindowCall(
        quit,
        confirm: () => fail('Duplicate prompt'),
      );
      answer.complete(QuitDecision.cancel);
      await first;
      expect(calls.map((call) => call.method), [
        'setHideToTray',
        'restoreWindow',
      ]);
      expect(calls.first.arguments, true);
      for (final choice in [QuitDecision.windowOnly, QuitDecision.stopDaemon]) {
        await window.handleWindowCall(quit, confirm: () async => choice);
      }
      expect(calls.skip(2).map((c) => c.method), [
        'confirmQuit',
        'confirmQuit',
      ]);
      expect(calls.skip(2).map((c) => c.arguments), [
        {'stopDaemon': false},
        {'stopDaemon': true},
      ]);
      final late = Completer<QuitDecision>();
      final close = window.handleWindowCall(quit, confirm: () => late.future);
      window.dispose();
      late.complete(QuitDecision.stopDaemon);
      await close;
      expect(calls, hasLength(4));
    });
  }

  testWidgets(
    'missing channel, platform errors and headless desktops are safe',
    (tester) async {
      final window = UnixWindow(
        platform: TargetPlatform.linux,
        clipboard: UnixClipboard(
          environment: const {},
          start: (_, _) => fail('No display'),
        ),
      );
      addTearDown(window.dispose);
      for (final missing in [true, false]) {
        messenger.setMockMethodCallHandler(channel, (_) async {
          if (missing) throw MissingPluginException();
          throw PlatformException(code: 'unavailable');
        });
        expect(await window.pickWorkspace(), isNull);
        expect(await window.setHideToTray(true), isFalse);
        expect(await window.readClipboardPng(), isNull);
        await window.restoreWindow();
        await window.handleWindowCall(
          const MethodCall('requestQuit'),
          confirm: () async => QuitDecision.windowOnly,
        );
      }
    },
  );

  test(
    'image-only clipboard fallback is bounded and uses fixed executables',
    () async {
      final programs = <String>[];
      final clipboard = UnixClipboard(
        environment: {'WAYLAND_DISPLAY': 'wayland-0', 'DISPLAY': ':1'},
        start: (executable, args) async {
          programs.add(executable);
          if (executable.endsWith('wl-paste')) {
            throw ProcessException(executable, args);
          }
          if (executable.endsWith('xclip')) expect(args, contains('image/png'));
          if (executable.endsWith('osascript')) {
            expect(args.last, contains('NSPasteboardTypePNG'));
          }
          return _Child(
            Stream.fromIterable([_png.sublist(0, 3), _png.sublist(3)]),
            Future.value(0),
          );
        },
      );
      expect(await clipboard.readPng(TargetPlatform.linux), _png);
      expect(await clipboard.readPng(TargetPlatform.macOS), _png);
      expect(programs, [
        '/usr/bin/wl-paste',
        '/usr/bin/xclip',
        '/usr/bin/osascript',
      ]);
      final oversized = _Child(
        Stream.value(Uint8List(maxClipboardPngBytes + 1)),
        Completer<int>().future,
      );
      final limited = UnixClipboard(start: (_, _) async => oversized);
      expect(await limited.readPng(TargetPlatform.macOS), isNull);
      expect(oversized.killed, isTrue);
    },
  );

  testWidgets('unresponsive optional window methods time out safely', (
    tester,
  ) async {
    final window = UnixWindow(platform: TargetPlatform.linux);
    addTearDown(window.dispose);
    messenger.setMockMethodCallHandler(
      channel,
      (_) => Completer<Object?>().future,
    );
    final tray = window.setHideToTray(true);
    await tester.pump(const Duration(seconds: 2));
    expect(await tray, isFalse);
  });

  testWidgets('hung clipboard helper is killed and paste falls back to text', (
    tester,
  ) async {
    final hung = _Child(const Stream.empty(), Completer<int>().future);
    messenger.setMockMethodCallHandler(channel, (_) async => null);
    final window = UnixWindow(
      platform: TargetPlatform.macOS,
      clipboard: UnixClipboard(start: (_, _) async => hung),
    );
    addTearDown(window.dispose);
    final result = window.readClipboardPng();
    await tester.pump();
    await tester.pump(const Duration(seconds: 2));
    expect(await result, isNull);
    expect(hung.killed, isTrue);
  });

  testWidgets('the clipboard deadline includes startup and owns a late child', (
    tester,
  ) async {
    final starting = Completer<Process>();
    final clipboard = UnixClipboard(start: (_, _) => starting.future);
    final read = clipboard.readPng(TargetPlatform.macOS);
    await tester.pump(const Duration(seconds: 2));
    expect(await read, isNull);
    final lateChild = _Child(const Stream.empty(), Completer<int>().future);
    starting.complete(lateChild);
    await tester.pump();
    expect(lateChild.killed, isTrue);
  });

  testWidgets('timeout releases helper streams even after the process exits', (
    tester,
  ) async {
    final output = StreamController<List<int>>();
    addTearDown(output.close);
    final child = _Child(output.stream, Future.value(0));
    final clipboard = UnixClipboard(start: (_, _) async => child);
    final read = clipboard.readPng(TargetPlatform.macOS);
    await tester.pump();
    expect(output.hasListener, isTrue);
    await tester.pump(const Duration(seconds: 2));
    expect(await read, isNull);
    expect(output.hasListener, isFalse);
    expect(child.killed, isFalse);
  });

  testWidgets('a closed window discards pending workspace and PNG results', (
    tester,
  ) async {
    final window = UnixWindow(platform: TargetPlatform.linux);
    final picker = Completer<String>();
    final clipboard = Completer<Uint8List>();
    messenger.setMockMethodCallHandler(channel, (call) {
      return call.method == 'pickWorkspace' ? picker.future : clipboard.future;
    });
    final path = window.pickWorkspace();
    final png = window.readClipboardPng();
    window.dispose();
    picker.complete('/tmp/project');
    clipboard.complete(_png);
    expect(await path, isNull);
    expect(await png, isNull);
  });

  test('single instance fails open without a trusted private store', () async {
    final instance = UnixDesktopInstance.acquire(
      home: 'relative',
      restoreWindow: () async => fail('No window'),
    );
    expect(instance.role, InstanceRole.unavailable);
    await instance.close();
  });

  test(
    'single instance restores the owner and releases the private lock',
    () async {
      final root = await Directory('/tmp').createTemp('flint-i-');
      addTearDown(() => root.delete(recursive: true));
      final dir = await Directory.fromUri(root.uri.resolve('.flint/')).create();
      expect((await Process.run('/bin/chmod', ['700', dir.path])).exitCode, 0);
      var restores = 0;
      UnixDesktopInstance acquire() => UnixDesktopInstance.acquire(
        home: root.path,
        restoreWindow: () async {
          restores++;
        },
      );
      final first = acquire();
      addTearDown(first.close);
      expect(first.role, InstanceRole.primary);
      final second = acquire();
      expect(second.role, InstanceRole.secondary);
      expect(restores, 1);
      await second.close();
      await first.close();
      final third = acquire();
      expect(third.role, InstanceRole.primary);
      await third.close();
      final lock = File.fromUri(dir.uri.resolve('desktop.lock'));
      await lock.delete();
      await Link(lock.path).create('missing');
      expect(acquire().role, InstanceRole.unavailable);
      expect(await FileSystemEntity.isLink(lock.path), isTrue);
    },
    skip: Platform.isWindows ? 'POSIX advisory locks' : false,
  );
}
