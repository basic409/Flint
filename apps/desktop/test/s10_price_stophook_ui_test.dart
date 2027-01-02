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
  if (tab == '项目验证') await _tap(tester, '工作区');
  await _tap(tester, tab);
}

Future<void> _tap(WidgetTester tester, String label) async {
  final target = find.text(label);
  await tester.ensureVisible(target);
  await tester.tap(target);
  await tester.pumpAndSettle();
}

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
    expect(calls, [
      isA<DesktopCommandGetWorkspaceRuntimeEnv>(),
      isA<DesktopCommandGetStopHook>(),
    ]);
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
    expect(calls, hasLength(3));
    _expectFlat(tester);
    final timeout = find.widgetWithText(TextField, '180');
    await tester.enterText(timeout, '0');
    await _tap(tester, '保存验证预设');
    expect(calls, hasLength(3));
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
      expect(calls, hasLength(2));
      previous = invalid;
    }
    await _tap(tester, '检测项目验证预设');
    expect(find.text('保存验证预设'), findsNothing);
    expect(find.textContaining('原预设已不可用'), findsOneWidget);
    expect(find.textContaining('已保存 · Rust'), findsOneWidget);
    _expectFlat(tester);
    await _tap(tester, '关闭已保存的预设');
    expect((calls.last as DesktopCommandClearStopHook).workspaceId, 7);
    expect(calls, hasLength(4));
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

  testWidgets('添加模型不读取参考价，默认使用兼容的空计价字段', (tester) async {
    final calls = <DesktopCommand>[];
    await _open(tester, '模型选择', (command) async {
      calls.add(command);
      return const DesktopReplyAccepted();
    });
    await _tap(tester, '添加模型');
    final id = find.byWidgetPredicate(
      (w) => w is FlintField && (w.hint?.contains('deepseek-chat') ?? false),
    );
    for (final name in ['mini', 'gpt-4o-mini', 'gpt-4o-mini-next']) {
      await tester.enterText(
        find.descendant(of: id, matching: find.byType(TextField)),
        name,
      );
      await tester.pumpAndSettle();
      expect(find.text('自定义单价与倍率'), findsNothing);
      expect(find.text('填入参考价'), findsNothing);
      expect(calls, isEmpty);
    }
    await _tap(tester, '保存模型');
    final model = (calls.single as DesktopCommandSaveModel).model;
    expect(model.providerId, 'p-local');
    expect(model.modelId, 'gpt-4o-mini-next');
    expect(model.inputPrice, isNull);
    expect(model.outputPrice, isNull);
    expect(model.multiplier, '1');
  });

  for (final custom in [null, false, true]) {
    testWidgets('编辑模型保留旧版单价、倍率及阶梯，customPricing=$custom', (tester) async {
      final calls = <DesktopCommand>[];
      final original = ModelConfig(
        providerId: 'p-local',
        modelId: 'gpt-4o-mini',
        displayName: 'Mini',
        customPricing: custom,
        supportsReasoning: true,
        inputPrice: '3.00',
        outputPrice: '0.600',
        cacheReadPrice: '0.075',
        cacheWritePrice: '0.125',
        multiplier: '2.0',
        enabled: true,
        inputTier: const InputPriceTier(
          startsAt: 64000,
          inputPrice: '6.01',
          outputPrice: '1.2',
        ),
      );
      await _open(
        tester,
        '模型选择',
        (cmd) async {
          calls.add(cmd);
          return const DesktopReplyAccepted();
        },
        models: [original],
        dark: custom == true,
      );
      await _tap(tester, '编辑');
      expect(find.text('填入参考价'), findsNothing);
      expect(find.textContaining('定价'), findsNothing);
      expect(calls, isEmpty);
      _expectFlat(tester);
      await _tap(tester, '保存模型');
      final saved = (calls.single as DesktopCommandSaveModel).model;
      expect(saved.toJson(), original.toJson());
    });
  }
}
