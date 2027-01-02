import 'dart:async';

import 'package:flint/generated/protocol.dart';
import 'package:flint/ui/primitives.dart';
import 'package:flint/ui/settings.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

const _projects = [
  Workspace(workspaceId: 3, name: '服务端', rootPath: 'server'),
  Workspace(workspaceId: 7, name: '客户端', rootPath: 'client'),
];

DesktopReplyPlugins _inventory({bool? enabled, bool global = false}) =>
    DesktopReplyPlugins(
      plugins: [
        PluginInfo(
          dirName: 'style',
          name: global ? '共享样式' : '项目样式',
          scope: global ? PluginScope.global : PluginScope.workspace,
          shadowsGlobal: !global,
          enabled: enabled ?? global,
          enabledOverride: enabled,
          hooks: 1,
          skills: 3,
          rules: 2,
          mcp: 0,
        ),
      ],
      diagnostics: const [
        PluginDiagnostic(
          path: '.flint/plugins/broken/plugin.json',
          reason: 'JSON 格式错误，请检查第 3 行、第 2 列。',
        ),
      ],
    );

Future<void> _open(
  WidgetTester tester,
  Future<DesktopReply> Function(DesktopCommand) command, {
  bool hasWorkspace = true,
  bool narrow = false,
}) async {
  await tester.binding.setSurfaceSize(Size(narrow ? 740 : 1100, 800));
  addTearDown(() => tester.binding.setSurfaceSize(null));
  await _mount(
    tester,
    command,
    activeId: hasWorkspace ? 7 : null,
    narrow: narrow,
  );
  await _tap(tester, '插件');
}

Future<void> _mount(
  WidgetTester tester,
  Future<DesktopReply> Function(DesktopCommand) command, {
  required int? activeId,
  bool narrow = false,
}) async {
  await tester.pumpWidget(
    MaterialApp(
      theme: buildFlintTheme(narrow ? Brightness.dark : Brightness.light),
      home: Scaffold(
        body: FlintSettings(
          settings: const DesktopSettings(
            providers: [],
            models: [],
            routing: RoleRouting(),
            leftWidth: 248,
            rightWidth: 300,
          ),
          workspaces: activeId == null ? const [] : _projects,
          activeWorkspaceId: activeId,
          dark: narrow,
          onToggleTheme: () {},
          onCommand: command,
          onSettingsUpdated: (_) {},
          onClose: () {},
        ),
      ),
    ),
  );
  await tester.pumpAndSettle();
}

Future<void> _tap(WidgetTester tester, String text) async {
  await tester.tap(find.text(text));
  await tester.pumpAndSettle();
}

void main() {
  testWidgets(
    'shows scope, components and diagnostics, including global-only and other projects',
    (tester) async {
      final ids = <int?>[];
      await _open(tester, (command) async {
        final id = (command as DesktopCommandListPlugins).workspaceId;
        ids.add(id);
        return _inventory(global: id == null);
      });
      expect(ids, [7]);
      for (final text in [
        '项目样式',
        'style',
        '覆盖全局',
        'Hooks 1',
        'Skills 3',
        'Rules 2',
        'MCP 0',
        '.flint/plugins/broken/plugin.json',
        'JSON 格式错误，请检查第 3 行、第 2 列。',
      ]) {
        expect(find.text(text), findsOneWidget);
      }
      expect(
        find.descendant(of: find.byType(ListView), matching: find.text('工作区')),
        findsOneWidget,
      );
      expect(find.textContaining('flint plugins init <name>'), findsOneWidget);
      expect(find.textContaining('BLAKE3'), findsOneWidget);
      expect(find.text('恢复默认'), findsNothing);
      await _tap(tester, '客户端');
      await _tap(tester, '仅全局插件');
      expect(find.text('全局'), findsOneWidget);
      expect(find.text('共享样式'), findsOneWidget);
      expect(find.text('覆盖全局'), findsNothing);
      await _tap(tester, '仅全局插件');
      await _tap(tester, '服务端');
      await _tap(tester, '刷新');
      expect(ids, [7, null, 3, 3]);
    },
  );

  testWidgets(
    'writes the directory ID once per click and re-reads the disabled default on reset',
    (tester) async {
      final pending = Completer<DesktopReply>();
      final changes = <bool?>[];
      var reads = 0;
      await _open(tester, (command) async {
        if (command is DesktopCommandSetPluginEnabled) {
          expect(command.dirName, 'style');
          changes.add(command.enabled);
          if (changes.length == 1) return pending.future;
          return const DesktopReplyAccepted();
        }
        reads++;
        return _inventory(enabled: changes.lastOrNull);
      }, narrow: true);

      final toggle = find.byType(FlintSwitch);
      expect(tester.widget<FlintSwitch>(toggle).value, isFalse);
      final refresh = tester.widget<FlintButton>(
        find.ancestor(of: find.text('刷新'), matching: find.byType(FlintButton)),
      );
      await tester.tap(toggle);
      await tester.tap(toggle);
      // The previous frame's controls can fire before disabled buttons rebuild.
      refresh.onPressed!();
      await tester.pump();
      expect(changes, [true]);
      expect(reads, 1);
      expect(tester.widget<FlintSwitch>(toggle).onChanged, isNull);
      expect(tester.widget<FlintSwitch>(toggle).value, isFalse);
      pending.complete(const DesktopReplyAccepted());
      await tester.pumpAndSettle();
      expect(tester.widget<FlintSwitch>(toggle).value, isTrue);
      await tester.tap(toggle);
      await tester.pumpAndSettle();
      expect(tester.widget<FlintSwitch>(toggle).value, isFalse);
      expect(find.text('恢复默认'), findsOneWidget);
      await tester.tap(toggle);
      await tester.pumpAndSettle();
      await _tap(tester, '恢复默认');
      expect(changes, [true, false, true, null]);
      expect(reads, 5);
      expect(tester.widget<FlintSwitch>(toggle).value, isFalse);
      expect(find.text('恢复默认'), findsNothing);
    },
  );

  testWidgets('ignores stale successes and errors after switching projects', (
    tester,
  ) async {
    final requests = <Completer<DesktopReply>>[];
    final ids = <int?>[];
    Future<DesktopReply> command(DesktopCommand cmd) {
      ids.add((cmd as DesktopCommandListPlugins).workspaceId);
      requests.add(Completer<DesktopReply>());
      return requests.last.future;
    }

    await _open(tester, command);
    await _mount(tester, command, activeId: 3);
    await _mount(tester, command, activeId: null);
    expect(ids, [7, 3, null]);
    requests[0].complete(_inventory());
    await tester.pumpAndSettle();
    expect(find.text('正在读取插件…'), findsOneWidget);
    expect(find.byType(FlintSwitch), findsNothing);
    requests[2].complete(_inventory(global: true));
    await tester.pumpAndSettle();
    requests[1].completeError(const BackendErrorRejected(reason: '旧请求失败'));
    await tester.pumpAndSettle();
    expect(find.textContaining('旧请求失败'), findsNothing);
    expect(find.text('共享样式'), findsOneWidget);
    expect(find.text('项目样式'), findsNothing);
  });

  testWidgets(
    'a new project reads shared overrides only after the write settles',
    (tester) async {
      final pending = Completer<DesktopReply>();
      final ids = <int?>[];
      Future<DesktopReply> command(DesktopCommand cmd) async {
        if (cmd is DesktopCommandSetPluginEnabled) return pending.future;
        ids.add((cmd as DesktopCommandListPlugins).workspaceId);
        return _inventory(enabled: pending.isCompleted ? true : null);
      }

      await _open(tester, command);
      await tester.tap(find.byType(FlintSwitch));
      await _mount(tester, command, activeId: 3);
      expect(ids, [7]);
      expect(find.byType(FlintSwitch), findsNothing);
      pending.complete(const DesktopReplyAccepted());
      await tester.pumpAndSettle();
      expect(ids, [7, 3]);
      expect(find.text('服务端'), findsOneWidget);
      expect(
        tester.widget<FlintSwitch>(find.byType(FlintSwitch)).value,
        isTrue,
      );
      expect(find.text('恢复默认'), findsOneWidget);
    },
  );

  testWidgets('a failed reload after saving hides stale controls until retry', (
    tester,
  ) async {
    var reads = 0;
    await _open(tester, (cmd) async {
      if (cmd is DesktopCommandSetPluginEnabled) {
        return const DesktopReplyAccepted();
      }
      if (++reads == 2) throw StateError('internal details');
      return _inventory(enabled: reads == 1 ? null : true);
    });
    await tester.tap(find.byType(FlintSwitch));
    await tester.pumpAndSettle();
    expect(find.textContaining('偏好已保存'), findsOneWidget);
    expect(find.textContaining('internal details'), findsNothing);
    expect(find.byType(FlintSwitch), findsNothing);
    await _tap(tester, '刷新');
    expect(find.text('恢复默认'), findsOneWidget);
  });

  testWidgets(
    'global-only mode recovers from errors without claiming a failed write succeeded',
    (tester) async {
      var reads = 0;
      await _open(tester, (command) async {
        if (command is DesktopCommandSetPluginEnabled) {
          throw const BackendErrorRejected(reason: '无法保存插件偏好');
        }
        expect((command as DesktopCommandListPlugins).workspaceId, isNull);
        return switch (++reads) {
          1 => throw const BackendErrorRejected(reason: '无法读取插件'),
          2 => const DesktopReplyPlugins(plugins: [], diagnostics: []),
          _ => _inventory(global: true),
        };
      }, hasWorkspace: false);
      expect(find.textContaining('无法读取插件'), findsOneWidget);
      await _tap(tester, '刷新');
      expect(find.text('尚未发现插件'), findsOneWidget);
      await _tap(tester, '刷新');
      final toggle = find.byType(FlintSwitch);
      await tester.tap(toggle);
      await tester.pumpAndSettle();
      expect(find.textContaining('无法保存插件偏好'), findsOneWidget);
      expect(tester.widget<FlintSwitch>(toggle).value, isTrue);
      expect(find.text('恢复默认'), findsNothing);
    },
  );
}
