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
          reason: 'invalid JSON at line 3, column 2',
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
          workspaces: hasWorkspace ? _projects : const [],
          activeWorkspaceId: hasWorkspace ? 7 : null,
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
  await _tap(tester, '插件');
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
        '工作区',
        '覆盖全局',
        'Hooks 1',
        'Skills 3',
        'Rules 2',
        'MCP 0',
        '.flint/plugins/broken/plugin.json',
        'invalid JSON at line 3, column 2',
      ]) {
        expect(find.text(text), findsOneWidget);
      }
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
      await tester.tap(toggle);
      await tester.pump();
      expect(tester.widget<FlintSwitch>(toggle).onChanged, isNull);
      expect(tester.widget<FlintSwitch>(toggle).value, isFalse);
      pending.complete(const DesktopReplyAccepted());
      await tester.pumpAndSettle();
      expect(tester.widget<FlintSwitch>(toggle).value, isTrue);
      await tester.tap(toggle);
      await tester.pumpAndSettle();
      expect(tester.widget<FlintSwitch>(toggle).value, isFalse);
      await tester.tap(toggle);
      await tester.pumpAndSettle();
      await _tap(tester, '恢复默认');
      expect(changes, [true, false, true, null]);
      expect(reads, 5);
      expect(tester.widget<FlintSwitch>(toggle).value, isFalse);
      expect(find.text('恢复默认'), findsNothing);
    },
  );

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
