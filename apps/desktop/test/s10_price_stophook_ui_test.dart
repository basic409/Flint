import 'package:flint/generated/protocol.dart';
import 'package:flint/ui/primitives.dart';
import 'package:flint/ui/settings.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 'visual_matchers.dart';

const _rust = StopHookPresetInfo(
  id: 'rust-test',
  stack: 'rust',
  labelZh: 'Rust 测试',
  labelEn: 'Rust tests',
  descriptionZh: '运行 Rust 测试，可能执行项目的构建脚本。',
  descriptionEn: 'Run Rust tests.',
  program: 'cargo',
  args: ['test'],
  timeoutSecs: 300,
  relativeWorkdir: '.',
);
const _flutter = StopHookPresetInfo(
  id: 'flutter-test@apps/desktop',
  stack: 'flutter',
  labelZh: 'Flutter 测试',
  labelEn: 'Flutter tests',
  descriptionZh: '运行 Flutter 项目的测试代码。',
  descriptionEn: 'Run Flutter tests.',
  program: 'flutter',
  args: ['test'],
  timeoutSecs: 180,
  relativeWorkdir: 'apps/desktop',
);
const _catalog = DesktopReplyPriceCatalog(
  entries: [
    PriceCatalogEntry(
      provider: 'openai',
      modelId: 'gpt-4o-mini',
      inputPrice: '0.15',
      outputPrice: '0.6',
      cacheReadPrice: '0.075',
      catalogVersion: 'text-usd-2026-12',
    ),
  ],
);

Future<void> _open(
  WidgetTester tester,
  String tab,
  Future<DesktopReply> Function(DesktopCommand) command, {
  List<ModelConfig> models = const [],
  int? activeWorkspaceId = 7,
  bool dark = false,
}) async {
  await tester.binding.setSurfaceSize(const Size(1040, 940));
  addTearDown(() => tester.binding.setSurfaceSize(null));
  await tester.pumpWidget(
    MaterialApp(
      theme: buildFlintTheme(dark ? Brightness.dark : Brightness.light),
      home: Scaffold(
        body: FlintSettings(
          settings: DesktopSettings(
            providers: const [
              ProviderConfig(
                id: 'p-local',
                name: 'OpenAI',
                format: ByokFormat.openAiCompatible,
                baseUrl: '',
                enabled: true,
              ),
              ProviderConfig(
                id: 'other',
                name: 'Other',
                format: ByokFormat.openAiCompatible,
                baseUrl: '',
                enabled: true,
              ),
            ],
            models: models,
            routing: const RoleRouting(),
            leftWidth: 248,
            rightWidth: 300,
          ),
          workspaces: const [
            Workspace(workspaceId: 3, name: '服务端', rootPath: 'server'),
            Workspace(workspaceId: 7, name: '客户端', rootPath: 'client'),
          ],
          activeWorkspaceId: activeWorkspaceId,
          dark: dark,
          onToggleTheme: () {},
          onClose: () {},
          onCommand: command,
          onSettingsUpdated: (_) {},
        ),
      ),
    ),
  );
  await tester.pumpAndSettle();
  await _tap(tester, tab);
}

Future<void> _tap(WidgetTester tester, String label) async {
  final target = find.text(label);
  await tester.ensureVisible(target);
  await tester.tap(target);
  await tester.pumpAndSettle();
}

Finder _field(String hint) => find.byWidgetPredicate(
  (widget) => widget is FlintField && widget.hint == hint,
);

String _value(WidgetTester tester, String hint) =>
    tester.widget<FlintField>(_field(hint)).controller.text;

void _expectFlat(WidgetTester tester) {
  final boxes = tester
      .widgetList<DecoratedBox>(
        find.descendant(
          of: find.byType(FlintSettings),
          matching: find.byType(DecoratedBox),
        ),
      )
      .map((box) => box.decoration)
      .whereType<BoxDecoration>();
  expect(boxes, isNotEmpty);
  for (final box in boxes) {
    expect(box.boxShadow, isNull);
    expect(box.gradient, isNull);
    if (box.color case final color?) {
      expect(color, isCoolNeutral);
    }
  }
  for (final button in tester.widgetList<FlintButton>(
    find.byType(FlintButton),
  )) {
    expect(button.danger, isFalse);
  }
}

void main() {
  testWidgets('检测和填表保持只读，保存才提交当前工作区的预设和超时', (tester) async {
    final calls = <DesktopCommand>[];
    await _open(tester, '项目验证', (command) async {
      calls.add(command);
      return switch (command) {
        DesktopCommandGetStopHook() || DesktopCommandClearStopHook() =>
          const DesktopReplyStopHook(verifierRegistered: false),
        DesktopCommandDetectStopHookPresets() =>
          const DesktopReplyStopHookPresets(presets: [_rust, _flutter]),
        DesktopCommandSaveStopHook(:final timeoutSecs) => DesktopReplyStopHook(
          preset: StopHookPresetInfo.fromJson({
            ..._flutter.toJson(),
            'timeout_secs': timeoutSecs,
          }),
          verifierRegistered: false,
        ),
        _ => throw StateError('Unexpected command'),
      };
    });
    expect(calls.single, isA<DesktopCommandGetStopHook>());
    expect(find.textContaining('预设默认关闭，点击后仅填充到表单，保存后生效'), findsOneWidget);
    await _tap(tester, '检测项目验证预设');
    expect((calls.last as DesktopCommandDetectStopHookPresets).workspaceId, 7);
    expect(find.text('Rust · cargo test'), findsOneWidget);
    expect(find.text('180 秒 · apps/desktop'), findsOneWidget);
    expect(find.text('保存验证预设'), findsNothing);
    await _tap(tester, 'Flutter · flutter test');
    expect(find.text('apps/desktop'), findsOneWidget);
    expect(find.text('flutter'), findsOneWidget);
    expect(find.text('test'), findsOneWidget);
    expect(find.text('180'), findsOneWidget);
    expect(calls, hasLength(2));
    _expectFlat(tester);
    final timeout = find.widgetWithText(TextField, '180');
    await tester.enterText(timeout, '0');
    await _tap(tester, '保存验证预设');
    expect(calls, hasLength(2));
    await tester.enterText(find.widgetWithText(TextField, '0'), '240');
    await _tap(tester, '保存验证预设');
    final save = calls.last as DesktopCommandSaveStopHook;
    expect(save.workspaceId, 7);
    expect(save.presetId, _flutter.id);
    expect(save.timeoutSecs, 240);
    expect(find.text('240'), findsOneWidget);
    expect(find.textContaining('240 秒 · apps/desktop'), findsOneWidget);
    expect(find.textContaining('尚未注册验证程序'), findsOneWidget);
    await _tap(tester, '关闭已保存的预设');
    expect(calls.last, isA<DesktopCommandClearStopHook>());
    expect(find.text('保存验证预设'), findsNothing);
  });

  testWidgets('重新检测移除失效草稿，仍可关闭已保存的预设', (tester) async {
    final calls = <DesktopCommand>[];
    await _open(tester, '项目验证', (command) async {
      calls.add(command);
      return switch (command) {
        DesktopCommandGetStopHook() => const DesktopReplyStopHook(
          preset: _rust,
          verifierRegistered: true,
        ),
        DesktopCommandDetectStopHookPresets() =>
          const DesktopReplyStopHookPresets(presets: []),
        DesktopCommandClearStopHook() => const DesktopReplyStopHook(
          verifierRegistered: true,
        ),
        _ => throw StateError('Unexpected command'),
      };
    }, dark: true);
    expect(find.text('项目根目录'), findsOneWidget);
    var previous = '300';
    for (final invalid in ['3601', '0x10', '1.5']) {
      await tester.enterText(find.widgetWithText(TextField, previous), invalid);
      await _tap(tester, '保存验证预设');
      expect(find.textContaining('超时时间应为'), findsOneWidget);
      expect(calls, hasLength(1));
      previous = invalid;
    }
    await _tap(tester, '检测项目验证预设');
    expect(find.text('保存验证预设'), findsNothing);
    expect(find.textContaining('原预设已不可用'), findsOneWidget);
    expect(find.textContaining('已保存 · Rust'), findsOneWidget);
    _expectFlat(tester);
    await _tap(tester, '关闭已保存的预设');
    expect((calls.last as DesktopCommandClearStopHook).workspaceId, 7);
    expect(calls, hasLength(3));
    expect(find.textContaining('已保存 · Rust'), findsNothing);
  });

  testWidgets('未选工作区时禁用检测，切换项目清空原有表单', (tester) async {
    await _open(
      tester,
      '项目验证',
      (command) async => switch (command) {
        DesktopCommandGetStopHook(workspaceId: 3) => const DesktopReplyStopHook(
          preset: _rust,
          verifierRegistered: true,
        ),
        DesktopCommandGetStopHook() => const DesktopReplyStopHook(
          verifierRegistered: false,
        ),
        DesktopCommandDetectStopHookPresets() =>
          const DesktopReplyStopHookPresets(presets: []),
        _ => throw StateError('Unexpected command'),
      },
      activeWorkspaceId: null,
    );
    expect(
      tester
          .widget<FlintButton>(find.widgetWithText(FlintButton, '检测项目验证预设'))
          .onPressed,
      isNull,
    );
    await _tap(tester, '选择工作区');
    await _tap(tester, '服务端');
    expect(find.text('cargo'), findsOneWidget);
    await _tap(tester, '服务端');
    await _tap(tester, '客户端');
    expect(find.text('cargo'), findsNothing);
    await _tap(tester, '检测项目验证预设');
    expect(find.textContaining('未在项目根目录'), findsOneWidget);
  });

  testWidgets('精确匹配厂商和模型，点击后仅填入目录中的十进制单价', (tester) async {
    final calls = <DesktopCommand>[];
    await _open(tester, '模型与费率', (command) async {
      calls.add(command);
      return _catalog;
    });
    await _tap(tester, '添加模型');
    final toggleRow = find
        .ancestor(of: find.text('自定义单价与倍率'), matching: find.byType(Row))
        .first;
    final toggle = find.descendant(
      of: toggleRow,
      matching: find.byType(FlintSwitch),
    );
    await tester.ensureVisible(toggle);
    await tester.tap(toggle);
    await tester.pumpAndSettle();
    final model = find.descendant(
      of: _field('例如 deepseek-chat / gpt-5.4 / claude-sonnet-4-6'),
      matching: find.byType(TextField),
    );
    for (final id in [
      'gpt-4o-mini-next',
      'other/gpt-4o-mini',
      'unknown',
      'openai /gpt-4o-mini',
      'openai/openai/gpt-4o-mini',
    ]) {
      await tester.enterText(model, id);
      await tester.pumpAndSettle();
      expect(find.text('填入参考价'), findsNothing);
      expect(find.textContaining('内置参考价（'), findsNothing);
      expect(_value(tester, r'输入 $/1M'), isEmpty);
    }
    await tester.enterText(model, 'OpenAI/GPT-4O-MINI');
    await tester.pumpAndSettle();
    expect(find.text(r'内置参考价（2026-12）：输入 $0.15 / 输出 $0.6'), findsOneWidget);
    expect(_value(tester, r'输入 $/1M'), isEmpty);
    await _tap(tester, '填入参考价');
    expect(_value(tester, r'输入 $/1M'), '0.15');
    expect(_value(tester, r'输出 $/1M'), '0.6');
    expect(_value(tester, r'缓存读 $/1M'), '0.075');
    expect(_value(tester, r'缓存写 $/1M'), isEmpty);
    expect(calls.single, isA<DesktopCommandGetPriceCatalog>());
    _expectFlat(tester);
    await tester.enterText(model, 'gpt-4o-mini');
    await tester.pumpAndSettle();
    expect(_value(tester, r'输入 $/1M'), '0.15');
    await tester.enterText(
      find.descendant(of: _field(r'输出 $/1M'), matching: find.byType(TextField)),
      '3.25',
    );
    await tester.tap(find.text('OpenAI').last);
    await tester.pumpAndSettle();
    await _tap(tester, 'Other');
    expect(find.text('填入参考价'), findsNothing);
    expect(_value(tester, r'输入 $/1M'), isEmpty);
    expect(_value(tester, r'输出 $/1M'), '3.25');
    expect(_value(tester, r'缓存读 $/1M'), isEmpty);
  });

  testWidgets('旧版定价可继续编辑，未收录的缓存写入价不会被清空', (tester) async {
    ModelConfig? saved;
    await _open(
      tester,
      '模型与费率',
      (command) async {
        if (command is DesktopCommandSaveModel) {
          saved = command.model;
          return const DesktopReplyAccepted();
        }
        return _catalog;
      },
      models: const [
        ModelConfig(
          providerId: 'p-local',
          modelId: 'gpt-4o-mini',
          displayName: 'Mini',
          cacheWritePrice: '0.125',
          multiplier: '1',
          enabled: true,
        ),
      ],
    );
    await _tap(tester, '编辑');
    await _tap(tester, '填入参考价');
    expect(_value(tester, r'缓存写 $/1M'), '0.125');
    final model = find.descendant(
      of: _field('例如 deepseek-chat / gpt-5.4 / claude-sonnet-4-6'),
      matching: find.byType(TextField),
    );
    await tester.enterText(model, 'gpt-4o-mini-next');
    await tester.pumpAndSettle();
    expect(find.text('填入参考价'), findsNothing);
    expect(_value(tester, r'输入 $/1M'), isEmpty);
    expect(_value(tester, r'输出 $/1M'), isEmpty);
    expect(_value(tester, r'缓存读 $/1M'), isEmpty);
    await _tap(tester, '保存模型');
    expect(saved?.customPricing, isTrue);
    expect(saved?.cacheWritePrice, '0.125');
    expect(saved?.inputPrice, isNull);
    expect(saved?.modelId, 'gpt-4o-mini-next');
  });

  testWidgets('编辑已有模型时保留手填价格和倍率，直到用户选择参考价', (tester) async {
    ModelConfig? saved;
    await _open(
      tester,
      '模型与费率',
      (command) async {
        if (command is DesktopCommandSaveModel) {
          saved = command.model;
          return const DesktopReplyAccepted();
        }
        return _catalog;
      },
      models: const [
        ModelConfig(
          providerId: 'p-local',
          modelId: 'gpt-4o-mini',
          displayName: 'Mini',
          customPricing: true,
          inputPrice: '3',
          multiplier: '2',
          enabled: true,
        ),
      ],
    );
    await _tap(tester, '编辑');
    expect(_value(tester, r'输入 $/1M'), '3');
    await _tap(tester, '填入参考价');
    expect(_value(tester, r'输入 $/1M'), '0.15');
    expect(_value(tester, '倍率 1'), '2');
    expect(saved, isNull);
    await _tap(tester, '保存模型');
    expect(saved?.inputPrice, '0.15');
    expect(saved?.outputPrice, '0.6');
    expect(saved?.cacheReadPrice, '0.075');
    expect(saved?.cacheWritePrice, isNull);
    expect(saved?.multiplier, '2');
  });
}
