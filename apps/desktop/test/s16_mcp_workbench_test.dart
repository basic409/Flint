import 'dart:async';

import 'package:flint/generated/protocol.dart';
import 'package:flint/ui/primitives.dart';
import 'package:flint/ui/settings.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

const _server = McpServer(
  id: 'docs',
  program: 'docs',
  arguments: [],
  readOnly: false,
);

class _Service {
  final saved = <List<String>>[];
  final disabled = <String>{'archived'};
  var inspections = 0;
  var offline = false;
  Completer<DesktopReply>? inspection;
  Completer<DesktopReply>? pending;

  Future<DesktopReply> command(DesktopCommand command) async {
    switch (command) {
      case DesktopCommandMcpServers():
        return const DesktopReplyMcpServers(servers: [_server]);
      case DesktopCommandInspectMcpServer(:final id):
        inspections++;
        if (inspection case final response?) return response.future;
        if (offline) {
          return DesktopReplyMcpServerHealth(
            health: McpServerHealth(
              id: id,
              status: McpServerStatus.offline,
              lastError: '连接超时，请稍后重试',
            ),
          );
        }
        return DesktopReplyMcpServerHealth(
          health: McpServerHealth(
            id: id,
            status: McpServerStatus.online,
            latencyMs: 16,
            toolCount: 2,
            disabledTools: disabled.toList(),
            tools: [
              McpToolInfo(
                name: 'search',
                description: '查找文档',
                readOnlyHint: true,
                enabled: !disabled.contains('search'),
              ),
              McpToolInfo(
                name: 'edit',
                description: '编辑文档',
                enabled: !disabled.contains('edit'),
              ),
            ],
          ),
        );
      case DesktopCommandSetMcpToolPolicy(
        :final serverId,
        :final disabledTools,
      ):
        if (serverId != _server.id) throw StateError('Unknown server');
        saved.add(disabledTools);
        if (pending case final response?) return response.future;
        disabled
          ..clear()
          ..addAll(disabledTools);
        return const DesktopReplyAccepted();
      default:
        throw StateError('Unexpected command');
    }
  }
}

Future<void> _tap(WidgetTester tester, String label) async {
  await tester.tap(find.text(label));
  await tester.pumpAndSettle();
}

Future<void> _open(
  WidgetTester tester,
  _Service service,
  Brightness brightness,
) async {
  await tester.binding.setSurfaceSize(const Size(940, 760));
  addTearDown(() => tester.binding.setSurfaceSize(null));
  await tester.pumpWidget(
    MaterialApp(
      theme: buildFlintTheme(brightness),
      home: Scaffold(
        body: FlintSettings(
          settings: const DesktopSettings(
            providers: [],
            models: [],
            routing: RoleRouting(),
            leftWidth: 248,
            rightWidth: 300,
          ),
          dark: brightness == Brightness.dark,
          onToggleTheme: () {},
          onCommand: service.command,
          onSettingsUpdated: (_) {},
          onClose: () {},
        ),
      ),
    ),
  );
  await tester.pumpAndSettle();
  await _tap(tester, 'MCP 服务');
}

Finder _tool(String name) => find.byKey(ValueKey('mcp-docs-$name'));

FlintButton _button(WidgetTester tester, String text) =>
    tester.widget<FlintButton>(
      find.byWidgetPredicate(
        (w) => w is FlintButton && (w.label == text || w.tooltip == text),
      ),
    );

void main() {
  for (final brightness in Brightness.values) {
    testWidgets(
      'MCP connection, disclosure and persisted per-tool policy in $brightness',
      (tester) async {
        final service = _Service();
        await _open(tester, service, brightness);
        expect(service.inspections, 0);
        expect(find.text('未探测'), findsOneWidget);
        await _tap(tester, '测试连接');
        expect(service.inspections, 1);
        expect(find.text('在线 · 2 个工具'), findsOneWidget);
        expect(find.text('16 毫秒'), findsOneWidget);
        expect(find.text('search'), findsNothing);
        await _tap(tester, '工具列表');
        expect(
          find.ancestor(
            of: find.text('search'),
            matching: find.byType(FlintAccordion),
          ),
          findsOneWidget,
        );
        expect(find.textContaining('查找文档'), findsOneWidget);
        expect(find.text('编辑文档'), findsOneWidget);

        final row = find.byKey(const ObjectKey(_server));
        final boxes = tester.widgetList<DecoratedBox>(
          find.descendant(of: row, matching: find.byType(DecoratedBox)),
        );
        expect(boxes, isNotEmpty);
        for (final box in boxes) {
          if (box.decoration case final BoxDecoration decoration) {
            expect(decoration.boxShadow ?? [], isEmpty);
            expect(decoration.gradient, isNull);
            if (decoration.color case final color?) {
              expect(color.r, color.g);
              expect(color.g, color.b);
            }
          }
        }
        for (final text in tester.widgetList<Text>(
          find.descendant(of: row, matching: find.byType(Text)),
        )) {
          if (text.style?.color case final color?) {
            expect(color.r, color.g);
            expect(color.g, color.b);
          }
        }

        await tester.tap(_tool('edit'));
        await tester.pumpAndSettle();
        expect(service.saved.single, ['archived', 'edit']);
        expect(tester.widget<FlintSwitch>(_tool('edit')).value, isFalse);
        expect(tester.widget<FlintSwitch>(_tool('search')).value, isTrue);
        await _tap(tester, '工具列表');
        expect(find.text('edit'), findsNothing);

        await tester.pumpWidget(const SizedBox.shrink());
        await _open(tester, service, brightness);
        await _tap(tester, '测试连接');
        await _tap(tester, '工具列表');
        expect(tester.widget<FlintSwitch>(_tool('edit')).value, isFalse);
        await tester.tap(_tool('edit'));
        await tester.pumpAndSettle();
        expect(service.saved.last, ['archived']);
        expect(tester.widget<FlintSwitch>(_tool('edit')).value, isTrue);
      },
    );
  }

  testWidgets('MCP serializes repeated clicks and ignores a mismatched reply', (
    tester,
  ) async {
    final service = _Service();
    await _open(tester, service, Brightness.light);
    await _tap(tester, '测试连接');
    await _tap(tester, '工具列表');
    service.inspection = Completer<DesktopReply>();
    final inspect = _button(tester, '测试连接').onPressed!;
    final openTemplates = _button(tester, '预设模板').onPressed!;
    await tester.tap(find.text('测试连接'));
    inspect();
    openTemplates();
    await tester.pumpAndSettle();
    expect(service.inspections, 2);
    expect(find.text('MCP 预设模板'), findsNothing);
    expect(_button(tester, '预设模板').onPressed, isNull);
    expect(_button(tester, '测试中…').onPressed, isNull);
    expect(_button(tester, '刷新 MCP 列表').onPressed, isNull);
    expect(_button(tester, '解绑 MCP 服务').onPressed, isNull);
    expect(tester.widget<FlintSwitch>(_tool('edit')).onChanged, isNull);
    service.inspection!.complete(
      const DesktopReplyMcpServerHealth(
        health: McpServerHealth(id: 'other', status: McpServerStatus.online),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text('未能获取连接状态，请重试'), findsOneWidget);
    expect(find.byType(FlintSwitch), findsNothing);
    expect(_button(tester, '测试连接').onPressed, isNotNull);
    expect(_button(tester, '刷新 MCP 列表').onPressed, isNotNull);
    expect(_button(tester, '预设模板').onPressed, isNotNull);
    expect(service.saved, isEmpty);
  });

  testWidgets('MCP rolls back a failed save and clears stale tools on timeout', (
    tester,
  ) async {
    final service = _Service()..pending = Completer<DesktopReply>();
    await _open(tester, service, Brightness.light);
    await _tap(tester, '测试连接');
    await _tap(tester, '工具列表');
    final toggle = tester.widget<FlintSwitch>(_tool('search')).onChanged!;
    await tester.tap(_tool('search'));
    toggle();
    await tester.pumpAndSettle();
    expect(service.saved.single, ['archived', 'search']);
    expect(_button(tester, '测试连接').onPressed, isNull);
    expect(_button(tester, '预设模板').onPressed, isNull);
    expect(_button(tester, '刷新 MCP 列表').onPressed, isNull);
    expect(tester.widget<FlintSwitch>(_tool('search')).value, isFalse);
    expect(tester.widget<FlintSwitch>(_tool('edit')).onChanged, isNull);
    service.pending!.completeError(StateError('save failed'));
    await tester.pumpAndSettle();
    expect(find.textContaining('未能保存'), findsOneWidget);
    expect(tester.widget<FlintSwitch>(_tool('search')).value, isTrue);
    expect(tester.widget<FlintSwitch>(_tool('edit')).onChanged, isNull);
    // A lost reply can follow a committed save. Reconcile before another edit.
    service.pending = null;
    service.disabled.add('search');
    await _tap(tester, '测试连接');
    expect(find.textContaining('未能保存'), findsNothing);
    expect(tester.widget<FlintSwitch>(_tool('search')).value, isFalse);
    await tester.tap(_tool('edit'));
    await tester.pumpAndSettle();
    expect(service.saved.last, ['archived', 'edit', 'search']);
    service.offline = true;
    await _tap(tester, '测试连接');
    expect(find.text('离线'), findsOneWidget);
    expect(find.textContaining('连接超时'), findsOneWidget);
    expect(find.text('工具列表'), findsNothing);
    expect(find.byType(FlintSwitch), findsNothing);
  });
}
