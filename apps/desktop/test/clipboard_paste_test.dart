import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/session_feed.dart';
import 'package:flint/ui/composer.dart';
import 'package:flint/ui/shell.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flint/ui/transcript.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

// Transparent 1x1 PNG. No system clipboard, file picker or pipe is used.
final _png = Uint8List.fromList([
  137,
  80,
  78,
  71,
  13,
  10,
  26,
  10,
  0,
  0,
  0,
  13,
  73,
  72,
  68,
  82,
  0,
  0,
  0,
  1,
  0,
  0,
  0,
  1,
  8,
  6,
  0,
  0,
  0,
  31,
  21,
  196,
  137,
  0,
  0,
  0,
  10,
  73,
  68,
  65,
  84,
  120,
  156,
  99,
  0,
  1,
  0,
  0,
  5,
  0,
  1,
  13,
  10,
  45,
  180,
  0,
  0,
  0,
  0,
  73,
  69,
  78,
  68,
  174,
  66,
  96,
  130,
]);

class _ImageFile extends Fake implements File {
  final handle = _ImageHandle();

  @override
  Future<RandomAccessFile> open({FileMode mode = FileMode.read}) async {
    expect(mode, FileMode.read);
    return handle;
  }
}

class _ImageHandle extends Fake implements RandomAccessFile {
  bool closed = false;
  int size = _png.length;
  int reads = 0;

  @override
  Future<int> length() async => size;

  @override
  Future<Uint8List> read(int count) async {
    expect(count, lessThanOrEqualTo(kMaxVisionImageBytes + 1));
    reads++;
    return _png;
  }

  @override
  Future<void> close() async => closed = true;
}

class _Clipboard {
  List<String> picked = const [];
  String? text = '同一剪贴板的文字';
  Object? image = {'bytes': _png, 'mime': 'image/png'};
  int probes = 0;
  int textReads = 0;
  bool failSend = false;
  final commands = <DesktopCommand>[];

  Future<void> mount(
    WidgetTester tester, {
    List<CliEngineProfile> engines = const [],
  }) async {
    const window = MethodChannel('flint/window');
    final messenger = tester.binding.defaultBinaryMessenger;
    messenger.setMockMethodCallHandler(window, (call) async {
      if (call.method == 'pickImages') return picked;
      if (call.method != 'readClipboardImage') return null;
      probes++;
      if (image case final PlatformException error) throw error;
      return image;
    });
    messenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
      if (call.method == 'Clipboard.hasStrings') return {'value': text != null};
      if (call.method == 'Clipboard.getData') {
        textReads++;
        return text == null ? null : {'text': text};
      }
      return null;
    });
    await tester.binding.setSurfaceSize(const Size(1280, 820));
    addTearDown(() {
      messenger.setMockMethodCallHandler(window, null);
      messenger.setMockMethodCallHandler(SystemChannels.platform, null);
      return tester.binding.setSurfaceSize(null);
    });
    await tester.pumpWidget(
      MaterialApp(
        theme: buildFlintTheme(Brightness.light),
        home: FlintShell(
          dark: false,
          onToggleTheme: () {},
          feedFactory: (meta) {
            final feed = SessionFeed(
              '',
              SessionCursor(sessionId: meta.sessionId),
            );
            unawaited(feed.close());
            return feed;
          },
          command: (cmd) async {
            commands.add(cmd);
            return switch (cmd) {
              DesktopCommandSessions() => DesktopReplySessions(
                settings: DesktopSettings(
                  cliEngines: engines,
                  providers: const [],
                  models: const [],
                  routing: const RoleRouting(),
                  leftWidth: 248,
                  rightWidth: 340,
                ),
                sessions: [
                  ChatSession(
                    sessionId: 'a',
                    label: '图片会话',
                    after: WireU64('0'),
                  ),
                  ChatSession(
                    sessionId: 'b',
                    label: '另一会话',
                    after: WireU64('0'),
                  ),
                  ChatSession(
                    sessionId: 'c',
                    label: '命令会话',
                    after: WireU64('0'),
                    cli: true,
                  ),
                ],
              ),
              DesktopCommandUploadImage(:final offset, :final dataBase64) =>
                DesktopReplyImageProgress(
                  nextOffset: offset + base64Decode(dataBase64).length,
                ),
              DesktopCommandSendWithImages() when failSend =>
                throw const FormatException(),
              _ => const DesktopReplyAccepted(),
            };
          },
        ),
      ),
    );
    await tester.pumpAndSettle();
    await _select(tester, '图片会话');
  }
}

FlintComposer _composer(WidgetTester tester) =>
    tester.widget<FlintComposer>(find.byType(FlintComposer));

final _field = find.descendant(
  of: find.byType(FlintComposer),
  matching: find.byType(TextField),
);

Future<void> _select(WidgetTester tester, String label) async {
  await tester.tap(find.text(label));
  await tester.pumpAndSettle();
  await tester.tap(_field);
  await tester.pump();
}

Future<void> _ctrl(WidgetTester tester, LogicalKeyboardKey key) async {
  await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
  await tester.sendKeyEvent(key);
  await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
  await tester.pumpAndSettle();
}

Future<void> _menuPaste(WidgetTester tester) async {
  await tester.tap(
    _field,
    buttons: kSecondaryMouseButton,
    kind: PointerDeviceKind.mouse,
  );
  await tester.pumpAndSettle();
  expect(find.text('Paste'), findsOneWidget);
  await tester.tap(find.text('Paste'));
  await tester.pumpAndSettle();
}

void main() {
  final windows = TargetPlatformVariant.only(TargetPlatform.windows);
  testWidgets('切换本地 CLI 后保留图片并阻止遗漏附件的发送', (tester) async {
    final clip = _Clipboard();
    await clip.mount(
      tester,
      engines: const [
        CliEngineProfile(
          id: 'first',
          name: 'Codex',
          program: 'codex',
          kind: CliEngineKind.codex,
          enabled: true,
        ),
      ],
    );
    await tester.enterText(_field, '看图');
    await _ctrl(tester, LogicalKeyboardKey.keyV);
    final image = _composer(tester).attachedImages.single;
    _composer(tester).onSelectEngine!('first');
    await tester.pumpAndSettle();
    expect(_composer(tester).useCli, isTrue);
    _composer(tester).onSend();
    await tester.pumpAndSettle();
    expect(clip.commands.whereType<DesktopCommandSendCli>(), isEmpty);
    expect(_composer(tester).controller.text, '看图');
    expect(
      find.byKey(ValueKey('img-thumb-${image.id}')).hitTestable(),
      findsOneWidget,
    );
    _composer(tester).onRemoveImage!(image.id);
    await tester.pumpAndSettle();
    _composer(tester).onSend();
    await tester.pumpAndSettle();
    expect(
      clip.commands.whereType<DesktopCommandSendCli>().single.prompt,
      '看图',
    );
  }, variant: windows);
  testWidgets('图片按钮复用文件校验，运行中仍可粘贴文字但不能添加图片', (tester) async {
    final clip = _Clipboard()..picked = ['selected.png'];
    await clip.mount(tester);
    final file = _ImageFile();
    await IOOverrides.runZoned(() async {
      await tester.tap(find.byKey(const ValueKey('composer-add-image')));
      await tester.pumpAndSettle();
    }, createFile: (_) => file);
    final composer = _composer(tester);
    expect(composer.attachedImages.single.name, 'selected.png');
    expect(file.handle.closed, isTrue);
    composer.session!.synchronize(
      const HistoryPage(
        sessionId: 'a',
        turns: [
          HistoryTurn(
            number: 1,
            userText: '查看图片',
            assistantText: '',
            taskId: 'task',
            turnId: 'turn',
            artifacts: [],
            askState: AskState.streaming,
          ),
        ],
      ),
    );
    await tester.pump();
    await tester.tap(_field);
    await tester.pump();
    await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
    await tester.sendKeyEvent(LogicalKeyboardKey.keyV);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 260));
    expect(_composer(tester).attachedImages, hasLength(1));
    expect(find.textContaining('本轮完成后可添加图片'), findsOneWidget);
    clip.image = null;
    await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
    await tester.sendKeyEvent(LogicalKeyboardKey.keyV);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
    await tester.pump();
    expect(composer.controller.text, clip.text);
    expect(clip.commands.whereType<DesktopCommandUploadImage>(), isEmpty);
  }, variant: windows);

  testWidgets(
    'Ctrl+V attaches once, preserves selection and sends exactly that PNG',
    (tester) async {
      final clip = _Clipboard();
      await clip.mount(tester);
      final controller = _composer(tester).controller;
      const before = TextEditingValue(
        text: '检查截图',
        selection: TextSelection(baseOffset: 2, extentOffset: 4),
      );
      controller.value = before;
      await tester.pump();
      await _ctrl(tester, LogicalKeyboardKey.keyV);
      expect(clip.probes, 1);
      expect(clip.textReads, 0);
      expect(controller.value, before);
      final image = _composer(tester).attachedImages.single;
      expect(image.bytes, _png);
      expect(image.mimeType, 'image/png');
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.pumpAndSettle();
      final upload = clip.commands
          .whereType<DesktopCommandUploadImage>()
          .single;
      expect(base64Decode(upload.dataBase64), _png);
      final send = clip.commands
          .whereType<DesktopCommandSendWithImages>()
          .single;
      expect(send.imageIds, [image.id]);
      expect(send.prompt, before.text);
    },
    variant: windows,
  );

  testWidgets(
    'Image preview closes on Escape and outside click without dropping the draft',
    (tester) async {
      final clip = _Clipboard();
      await clip.mount(tester);
      await _ctrl(tester, LogicalKeyboardKey.keyV);
      final image = _composer(tester).attachedImages.single;
      final thumb = find.byKey(ValueKey('img-thumb-${image.id}'));
      final preview = find.byKey(const ValueKey('image-preview-dialog'));
      for (final escape in [true, false]) {
        await tester.tap(thumb);
        await tester.pumpAndSettle();
        expect(preview, findsOneWidget);
        expect(tester.widget<Dialog>(preview).elevation, 0);
        if (escape) {
          await tester.sendKeyEvent(LogicalKeyboardKey.escape);
        } else {
          await tester.tapAt(const Offset(8, 8));
        }
        await tester.pumpAndSettle();
        expect(preview, findsNothing);
        expect(_composer(tester).attachedImages.single.id, image.id);
      }
    },
    variant: windows,
  );

  testWidgets('多图预览独占键盘和滚轮，切换重置缩放，移除后恢复选区和焦点', (tester) async {
    final clip = _Clipboard();
    await clip.mount(tester);
    const draft = TextEditingValue(
      text: '保留这段草稿',
      selection: TextSelection(baseOffset: 1, extentOffset: 4),
    );
    final composer = _composer(tester);
    composer.controller.value = draft;
    await tester.pump();
    for (var i = 0; i < 2; i++) {
      await _ctrl(tester, LogicalKeyboardKey.keyV);
    }
    final last = _composer(tester).attachedImages.last;
    final thumb = find.byKey(ValueKey('img-thumb-${last.id}'));
    final remove = find.byKey(ValueKey('img-remove-${last.id}'));
    expect(remove.hitTestable(), findsNothing);
    final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
    await mouse.addPointer(location: Offset.zero);
    addTearDown(mouse.removePointer);
    await mouse.down(tester.getCenter(thumb));
    await mouse.up();
    await tester.pumpAndSettle();
    expect(find.text('2 / 2'), findsOneWidget);
    final viewer = find.byType(InteractiveViewer);
    double scale() => tester
        .widget<InteractiveViewer>(viewer)
        .transformationController!
        .value
        .getMaxScaleOnAxis();
    await tester.sendKeyEvent(LogicalKeyboardKey.equal);
    await tester.pump();
    expect(scale(), closeTo(1.25, .001));
    await tester.sendKeyEvent(LogicalKeyboardKey.minus);
    await tester.pump();
    expect(scale(), 1);
    await tester.sendEventToBinding(
      PointerScrollEvent(
        position: tester.getCenter(viewer),
        scrollDelta: const Offset(0, -100),
      ),
    );
    await tester.pumpAndSettle();
    expect(scale(), greaterThan(1));
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowLeft);
    await tester.pumpAndSettle();
    expect(find.text('1 / 2'), findsOneWidget);
    expect(scale(), 1);
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowRight);
    await tester.pumpAndSettle();
    expect(find.text('2 / 2'), findsOneWidget);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(viewer, findsNothing);
    expect(composer.focusNode.hasFocus, isTrue);
    expect(composer.controller.value, draft);
    await mouse.moveTo(Offset.zero);
    await mouse.moveTo(tester.getCenter(thumb));
    await tester.pumpAndSettle();
    expect(remove.hitTestable(), findsOneWidget);
    await mouse.down(tester.getCenter(remove));
    await mouse.up();
    await tester.pumpAndSettle();
    expect(_composer(tester).attachedImages, hasLength(1));
    expect(composer.controller.value, draft);
    expect(composer.focusNode.hasFocus, isTrue);
    expect(clip.commands.whereType<DesktopCommandSendWithImages>(), isEmpty);
  }, variant: windows);

  testWidgets('已确认发送的图片只在对应会话和轮次可预览，不影响新草稿', (tester) async {
    final clip = _Clipboard();
    await clip.mount(tester);
    await tester.enterText(_field, '检查截图');
    await _ctrl(tester, LogicalKeyboardKey.keyV);
    await _ctrl(tester, LogicalKeyboardKey.keyV);
    final composer = _composer(tester);
    final thumb = find.byKey(
      ValueKey('sent-img-thumb-${composer.attachedImages.last.id}'),
    );
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    final sent = clip.commands.whereType<DesktopCommandSendWithImages>().single;
    void replay(String sessionId) {
      _composer(tester).session!.synchronize(
        HistoryPage(
          sessionId: sessionId,
          turns: [
            HistoryTurn(
              number: 1,
              userText: sent.prompt,
              assistantText: '收到\n\n' * 60,
              turnId: sent.turnId,
              askState: AskState.answered,
              artifacts: const [],
            ),
          ],
        ),
      );
    }

    replay('a');
    await tester.pumpAndSettle();
    await tester.enterText(_field, '接着检查');
    ScrollPosition timeline() => tester
        .widget<ListView>(
          find
              .descendant(
                of: find.byType(FlintTranscript),
                matching: find.byType(ListView),
              )
              .first,
        )
        .controller!
        .position;
    expect(timeline().maxScrollExtent, greaterThan(0));
    timeline().jumpTo(0);
    await tester.pumpAndSettle();
    await tester.tap(thumb, kind: PointerDeviceKind.mouse);
    await tester.pumpAndSettle();
    expect(find.text('2 / 2'), findsOneWidget);
    await tester.sendEventToBinding(
      PointerScrollEvent(
        position: tester.getCenter(find.byType(InteractiveViewer)),
        scrollDelta: const Offset(0, 100),
      ),
    );
    await tester.pumpAndSettle();
    await tester.tapAt(const Offset(12, 12));
    await tester.pumpAndSettle();
    expect(timeline().pixels, 0);
    expect(composer.focusNode.hasFocus, isTrue);
    expect(composer.controller.text, '接着检查');
    await _select(tester, '另一会话');
    replay('b');
    await tester.pumpAndSettle();
    expect(thumb, findsNothing);
    await _select(tester, '图片会话');
    timeline().jumpTo(0);
    await tester.pumpAndSettle();
    expect(thumb, findsOneWidget);
  }, variant: windows);

  testWidgets('发送未确认时保留附件，键盘移除后相同文本的消息不带旧图', (tester) async {
    final clip = _Clipboard()..failSend = true;
    await clip.mount(tester);
    await tester.enterText(_field, '请检查');
    await _ctrl(tester, LogicalKeyboardKey.keyV);
    final composer = _composer(tester);
    final id = composer.attachedImages.single.id;
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(_composer(tester).attachedImages.single.id, id);
    expect(composer.controller.text, '请检查');
    await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
    await tester.pumpAndSettle();
    await tester.sendKeyEvent(LogicalKeyboardKey.delete);
    await tester.pumpAndSettle();
    expect(_composer(tester).attachedImages, isEmpty);
    expect(composer.focusNode.hasFocus, isTrue);
    expect(composer.controller.text, '请检查');
    composer.session!.synchronize(
      const HistoryPage(
        sessionId: 'a',
        turns: [
          HistoryTurn(
            number: 1,
            turnId: 'other',
            userText: '请检查',
            assistantText: '收到',
            artifacts: [],
          ),
        ],
      ),
    );
    await tester.pumpAndSettle();
    expect(find.byKey(ValueKey('sent-img-thumb-$id')), findsNothing);
  }, variant: windows);

  testWidgets(
    'no image delegates once to Flutter selection replacement and undo',
    (tester) async {
      final clip = _Clipboard()
        ..image = null
        ..text = '新';
      await clip.mount(tester);
      await tester.enterText(_field, '原文字');
      final controller = _composer(tester).controller;
      controller.selection = const TextSelection(
        baseOffset: 2,
        extentOffset: 1,
      );
      await tester.pump(const Duration(milliseconds: 600));
      await _ctrl(tester, LogicalKeyboardKey.keyV);
      expect(clip.probes, 1);
      expect(clip.textReads, 1);
      expect(controller.text, '原新字');
      expect(controller.selection, const TextSelection.collapsed(offset: 2));
      await tester.pump(const Duration(milliseconds: 600));
      await _ctrl(tester, LogicalKeyboardKey.keyZ);
      expect(controller.text, '原文字');
      expect(_composer(tester).attachedImages, isEmpty);
    },
    variant: windows,
  );

  testWidgets('Windows menu offers paste even for an image-only clipboard', (
    tester,
  ) async {
    final clip = _Clipboard()..text = null;
    await clip.mount(tester);
    await _menuPaste(tester);
    expect(clip.probes, 1);
    expect(clip.textReads, 0);
    expect(_composer(tester).attachedImages.single.bytes, _png);
  }, variant: windows);

  testWidgets('Windows menu handles mixed data and text-only paste once', (
    tester,
  ) async {
    final clip = _Clipboard();
    await clip.mount(tester);
    await _menuPaste(tester);
    expect(clip.textReads, 0);
    expect(_composer(tester).attachedImages.single.bytes, _png);
    clip.image = null;
    await _menuPaste(tester);
    expect(clip.probes, 2);
    expect(clip.textReads, 1);
    expect(_composer(tester).controller.text, clip.text);
  }, variant: windows);

  testWidgets('file drops only read remaining slots and close each handle', (
    tester,
  ) async {
    final clip = _Clipboard();
    await clip.mount(tester);
    await _ctrl(tester, LogicalKeyboardKey.keyV);
    final opened = <_ImageHandle>[];
    clip.image = {
      'paths': ['a.png', 'b.png', 'c.png', 'd.png'],
    };
    final handled = await IOOverrides.runZoned(
      () => _composer(tester).onPasteImage!(),
      createFile: (path) {
        final file = _ImageFile();
        opened.add(file.handle);
        return file;
      },
    );
    await tester.pumpAndSettle();
    expect(handled, isTrue);
    expect(opened, hasLength(3));
    expect(opened.every((file) => file.closed && file.reads == 1), isTrue);
    expect(_composer(tester).attachedImages.map((i) => i.name), [
      '剪贴板图片.png',
      'a.png',
      'b.png',
      'c.png',
    ]);
    expect(find.textContaining('超出部分已忽略'), findsOneWidget);
  }, variant: windows);

  testWidgets('oversized file drop closes without reading any bytes', (
    tester,
  ) async {
    final clip = _Clipboard()
      ..image = {
        'paths': ['large.png'],
      };
    await clip.mount(tester);
    final file = _ImageFile()..handle.size = kMaxVisionImageBytes + 1;
    final handled = await IOOverrides.runZoned(
      () => _composer(tester).onPasteImage!(),
      createFile: (_) => file,
    );
    await tester.pumpAndSettle();
    expect(handled, isTrue);
    expect(file.handle.closed, isTrue);
    expect(file.handle.reads, 0);
    expect(_composer(tester).attachedImages, isEmpty);
    expect(find.textContaining('10 MiB'), findsOneWidget);
  }, variant: windows);

  testWidgets(
    'limits and native errors never leak companion text into the draft',
    (tester) async {
      final clip = _Clipboard();
      await clip.mount(tester);
      clip.image = {
        'bytes': Uint8List(kMaxVisionImageBytes + 1)..setAll(0, _png),
      };
      await _ctrl(tester, LogicalKeyboardKey.keyV);
      expect(find.textContaining('10 MiB'), findsOneWidget);
      clip.image = PlatformException(code: 'clipboard_read');
      await _ctrl(tester, LogicalKeyboardKey.keyV);
      expect(find.textContaining('读取剪贴板图片失败'), findsOneWidget);
      clip.image = PlatformException(code: 'clipboard_pixels');
      await _ctrl(tester, LogicalKeyboardKey.keyV);
      expect(find.textContaining('分辨率过高'), findsOneWidget);
      clip.image = {'bytes': Uint8List(3)};
      await _ctrl(tester, LogicalKeyboardKey.keyV);
      expect(find.textContaining('图片格式无效'), findsOneWidget);
      expect(_composer(tester).attachedImages, isEmpty);
      clip.image = {'bytes': _png};
      for (var i = 0; i <= kMaxVisionImagesPerTurn; i++) {
        await _ctrl(tester, LogicalKeyboardKey.keyV);
      }
      expect(_composer(tester).attachedImages, hasLength(4));
      expect(find.textContaining('单轮最多携带 4 张图片'), findsOneWidget);
      expect(clip.textReads, 0);
      clip.image = null;
      await _ctrl(tester, LogicalKeyboardKey.keyV);
      expect(_composer(tester).controller.text, clip.text);
      clip.image = {'paths': <String>[]};
      await _ctrl(tester, LogicalKeyboardKey.keyV);
      expect(clip.textReads, 2);
    },
    variant: windows,
  );

  testWidgets('late text fallback never replaces an edited selection', (
    tester,
  ) async {
    final pending = Completer<Object?>();
    final clip = _Clipboard()..image = pending.future;
    await clip.mount(tester);
    await _ctrl(tester, LogicalKeyboardKey.keyV);
    await tester.enterText(_field, '继续输入');
    pending.complete(null);
    await tester.pumpAndSettle();
    expect(clip.probes, 1);
    expect(clip.textReads, 0);
    expect(_composer(tester).controller.text, '继续输入');
  }, variant: windows);

  testWidgets('malformed replies are rejected and the next paste still works', (
    tester,
  ) async {
    final clip = _Clipboard()..image = 1;
    await clip.mount(tester);
    await _ctrl(tester, LogicalKeyboardKey.keyV);
    expect(find.textContaining('图片格式无效'), findsOneWidget);
    clip.image = {
      'paths': [null, ''],
    };
    await _ctrl(tester, LogicalKeyboardKey.keyV);
    expect(find.textContaining('图片路径无效'), findsOneWidget);
    expect(clip.textReads, 0);
    expect(_composer(tester).attachedImages, isEmpty);
    clip.image = {'bytes': _png};
    await _ctrl(tester, LogicalKeyboardKey.keyV);
    expect(_composer(tester).attachedImages.single.bytes, _png);
    expect(find.textContaining('图片路径无效'), findsNothing);
  }, variant: windows);

  testWidgets('IME preedit stays intact and CLI pastes only text', (
    tester,
  ) async {
    final clip = _Clipboard();
    await clip.mount(tester);
    const composing = TextEditingValue(
      text: 'pin',
      selection: TextSelection.collapsed(offset: 3),
      composing: TextRange(start: 0, end: 3),
    );
    tester.testTextInput.updateEditingValue(composing);
    await tester.pump();
    await _ctrl(tester, LogicalKeyboardKey.keyV);
    expect(_composer(tester).controller.value, composing);
    expect(clip.probes, 0);
    await _select(tester, '命令会话');
    await _ctrl(tester, LogicalKeyboardKey.keyV);
    expect(clip.probes, 0);
    expect(clip.textReads, 1);
    expect(_composer(tester).controller.text, clip.text);
    expect(_composer(tester).attachedImages, isEmpty);
  }, variant: windows);

  testWidgets('leaving and returning cancels an old clipboard read', (
    tester,
  ) async {
    final pending = Completer<Object?>();
    final clip = _Clipboard()..image = pending.future;
    await clip.mount(tester);
    await _ctrl(tester, LogicalKeyboardKey.keyV);
    await _select(tester, '另一会话');
    await _select(tester, '图片会话');
    pending.complete({'bytes': _png});
    await tester.pumpAndSettle();
    expect(_composer(tester).attachedImages, isEmpty);
    expect(clip.textReads, 0);
    clip.image = {'bytes': _png};
    await _ctrl(tester, LogicalKeyboardKey.keyV);
    expect(_composer(tester).attachedImages.single.bytes, _png);
  }, variant: windows);

  testWidgets('teardown suppresses a delayed clipboard error', (tester) async {
    final pending = Completer<Object?>();
    final clip = _Clipboard()..image = pending.future;
    await clip.mount(tester);
    await _ctrl(tester, LogicalKeyboardKey.keyV);
    await tester.pumpWidget(const SizedBox.shrink());
    pending.completeError(PlatformException(code: 'clipboard_read'));
    await tester.pumpAndSettle();
    expect(clip.textReads, 0);
    expect(tester.takeException(), isNull);
  }, variant: windows);

  for (final hasImage in [true, false]) {
    testWidgets(
      'in-flight paste is bounded and scoped to its session (image $hasImage)',
      (tester) async {
        final pending = Completer<Object?>();
        final clip = _Clipboard()..image = pending.future;
        await clip.mount(tester);
        await _ctrl(tester, LogicalKeyboardKey.keyV);
        await _ctrl(tester, LogicalKeyboardKey.keyV);
        expect(clip.probes, 1);
        await _select(tester, '另一会话');
        pending.complete(hasImage ? {'bytes': _png} : null);
        await tester.pumpAndSettle();
        expect(_composer(tester).controller.text, isEmpty);
        expect(_composer(tester).attachedImages, isEmpty);
        expect(clip.textReads, 0);
      },
      variant: windows,
    );
  }
}
