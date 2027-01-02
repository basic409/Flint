import 'dart:io';

import 'package:flint/generated/protocol.dart';
import 'package:flint/ui/mcp_registration.dart';
import 'package:flint/ui/mcp_templates.dart';
import 'package:flint/ui/primitives.dart';
import 'package:flint/ui/settings.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

// Independent expectations for the category, example target and read-only flag.
const _drafts = {
  'office-review': ('办公文档', 'office-mcp.exe', true),
  'duckdb-summary': ('数据分析', 'analysis-mcp.exe', true),
  'lab-monitor': ('科研仿真', 'http://127.0.0.1:8787/sse', true),
  'media-batch': ('多媒体', 'media-mcp.exe', false),
  'git-search': ('Git 仓库', 'git-mcp.exe', true),
  'sqlite-inspect': ('SQLite', 'sqlite-mcp.exe', true),
  'browser-devtools': ('前端调试', 'http://127.0.0.1:8790/sse', false),
};

class _Review {
  final requests = <McpServer>[];
  final decisions = <DesktopCommandResolveMcp>[];
  final registered = <McpServer>[];
  final commands = <DesktopCommand>[];
  String? rejection;
  DesktopReply? proposalReply;
  DesktopReply? resolutionReply;

  Future<DesktopReply> list(DesktopCommand command) async {
    commands.add(command);
    return DesktopReplyMcpServers(servers: List.of(registered));
  }

  Future<DesktopReply> review(DesktopCommand command) async {
    switch (command) {
      case DesktopCommandRegisterMcp(:final server):
        requests.add(server);
        if (rejection case final reason?) {
          throw BackendErrorRejected(reason: reason);
        }
        return proposalReply ??
            DesktopReplyMcpApproval(
              requestId: 'review-${requests.length}',
              server: server,
              digest: 'a' * 64,
              risk: '核对授权范围',
              expiresAtMs: WireU64('10000'),
            );
      case DesktopCommandResolveMcp():
        decisions.add(command);
        if (resolutionReply case final reply?) return reply;
        if (command.approved) registered.add(requests.last);
        return const DesktopReplyAccepted();
      default:
        throw StateError('Unexpected review command');
    }
  }
}

Future<void> _tap(WidgetTester tester, String label) async {
  final target = find.text(label);
  await tester.ensureVisible(target);
  await tester.tap(target);
  await tester.pumpAndSettle();
}

Future<void> _open(WidgetTester tester, _Review service) async {
  await tester.binding.setSurfaceSize(const Size(1080, 980));
  addTearDown(() => tester.binding.setSurfaceSize(null));
  await tester.pumpWidget(
    MaterialApp(
      theme: buildFlintTheme(Brightness.light),
      home: Scaffold(
        body: FlintSettings(
          settings: const DesktopSettings(
            providers: [],
            models: [],
            routing: RoleRouting(),
            leftWidth: 248,
            rightWidth: 300,
          ),
          dark: false,
          onToggleTheme: () {},
          onClose: () {},
          onSettingsUpdated: (_) {},
          onCommand: service.list,
          reviewCommand: service.review,
        ),
      ),
    ),
  );
  await tester.pumpAndSettle();
  await _tap(tester, '技能与 MCP');
  await _tap(tester, 'MCP 服务');
  await _tap(tester, '预设模板');
}

void main() {
  test('each draft uses an inert program example or an exact loopback URL', () {
    final catalog = kFlintMcpTemplates;
    expect(catalog.map((t) => t.id), unorderedEquals(_drafts.keys));
    expect(() => catalog.clear(), throwsUnsupportedError);
    for (final t in catalog) {
      final (category, target, readOnly) = _drafts[t.id]!;
      expect(t.id, matches(RegExp(r'^[a-z][a-z0-9-]{0,19}$')));
      expect(t.category, category);
      expect(t.suggestedReadOnly, readOnly);
      expect(t.useSse, target.startsWith('http://'));
      expect(() => t.args.add('extra'), throwsUnsupportedError);
      if (t.useSse) {
        expect(t.endpoint, target);
        expect(t.program, isEmpty);
        expect(t.args, isEmpty);
      } else {
        expect(t.endpoint, isEmpty);
        expect(t.program, '<MCP>/$target');
        expect(t.args, ['--transport', 'stdio']);
        expect(t.args.join(' ').split(RegExp(r'\s+')), t.args);
      }
    }
  });

  test('draft hints match service ID, fixed argument and loopback limits', () {
    String? error({
      String id = 'Git-2',
      List<String> args = const [],
      String? url,
    }) => mcpDraftError(
      McpServer(
        id: id,
        program: url == null ? Platform.resolvedExecutable : '',
        arguments: args,
        endpoint: url,
        readOnly: false,
      ),
    );
    expect(error(id: 'a' * 20, args: List.filled(32, 'a' * 256)), isNull);
    for (final id in ['', 'a' * 21, 'git_search', '模板']) {
      expect(error(id: id), contains('服务 ID'));
    }
    for (final args in [
      ['..'],
      ['--Token'],
      ['--db=file'],
      ['a' * 257],
      List.filled(33, 'x'),
    ]) {
      expect(error(args: args), contains('固定参数'));
    }
    for (final url in ['http://[::1]:65535/mcp/sse', 'http://127.0.0.1:1/']) {
      expect(error(url: url), isNull);
    }
    for (final url in [
      'http://127.0.0.2:8790/sse',
      'http://127.0.0.1:0/sse',
      'http://[::1]:65536/sse',
      'http://127.0.0.1/sse',
      'http://127.0.0.1:8790',
      'http://127.0.0.1:8790/../sse',
      'http://127.0.0.1:8790/sse?x',
      'http://127.0.0.1:8790/sse#x',
      'http://@127.0.0.1:8790/sse',
    ]) {
      expect(error(url: url), contains('回环'), reason: url);
    }
  });

  test(
    'review must match the submitted target, scope, arguments and access',
    () {
      McpServer server({
        String? url,
        String? program,
        int? workspaceId = 3,
        bool readOnly = false,
        List<String> args = const [],
      }) => McpServer(
        id: 'review',
        workspaceId: workspaceId,
        program: program ?? (url == null ? Platform.resolvedExecutable : ''),
        arguments: args,
        readOnly: readOnly,
        endpoint: url,
      );
      DesktopReplyMcpApproval review(McpServer value, {String? digest}) =>
          DesktopReplyMcpApproval(
            requestId: 'request',
            server: value,
            digest: digest ?? 'a' * 64,
            risk: '核对授权范围',
            expiresAtMs: WireU64('10000'),
          );

      final draft = server();
      expect(matchesMcpReview(draft, review(draft, digest: 'abc')), isFalse);
      for (final changed in [
        server(workspaceId: null),
        server(program: '${draft.program}.other'),
        server(args: ['--other']),
        server(readOnly: true),
        server(url: 'http://[::1]:80/sse'),
      ]) {
        expect(matchesMcpReview(draft, review(changed)), isFalse);
      }
      final sse = server(url: 'http://[::1]:00080/sse');
      expect(
        matchesMcpReview(sse, review(server(url: 'http://[::1]:80/sse'))),
        isTrue,
      );
      expect(
        matchesMcpReview(sse, review(server(url: 'http://[::1]:81/sse'))),
        isFalse,
      );
      if (Platform.isWindows) {
        expect(
          matchesMcpReview(
            draft,
            review(server(program: r'\\?\' + draft.program)),
          ),
          isTrue,
        );
      }
    },
  );

  testWidgets('invalid drafts stop locally and daemon rejection keeps edits', (
    tester,
  ) async {
    final t = kFlintMcpTemplates.singleWhere((t) => t.id == 'git-search');
    final service = _Review();
    await _open(tester, service);
    await _tap(tester, t.category);
    await _tap(tester, '填充到表单');
    await _tap(tester, '发起审批登记');
    expect(service.requests, isEmpty);
    expect(find.textContaining('替换整行'), findsOneWidget);
    expect(find.text('批准登记'), findsNothing);

    await tester.enterText(
      find.widgetWithText(TextField, t.program),
      Platform.resolvedExecutable,
    );
    await tester.enterText(
      find.widgetWithText(TextField, t.args.join(' ')),
      '--transport   <mode>',
    );
    await _tap(tester, '发起审批登记');
    expect(service.requests, isEmpty);
    expect(find.textContaining('每个固定参数'), findsOneWidget);
    expect(find.text('批准登记'), findsNothing);

    service.rejection = 'MCP 登记无效、过期或目标已变化，请重新审阅';
    await tester.enterText(
      find.widgetWithText(TextField, '--transport   <mode>'),
      '--transport   stdio',
    );
    await _tap(tester, '发起审批登记');
    expect(service.requests.single.arguments, ['--transport', 'stdio']);
    expect(find.text(service.rejection!), findsOneWidget);
    expect(find.text('批准登记'), findsNothing);
    expect(find.text('登记本地 MCP 服务'), findsOneWidget);
    expect(service.decisions, isEmpty);
    expect(service.commands, [
      isA<DesktopCommandListSkills>(),
      isA<DesktopCommandMcpServers>(),
    ]);
  });

  testWidgets('a DevTools draft needs a loopback MCP address and a review', (
    tester,
  ) async {
    final t = kFlintMcpTemplates.singleWhere((t) => t.id == 'browser-devtools');
    final service = _Review();
    await _open(tester, service);
    await _tap(tester, t.category);
    await _tap(tester, '填充到表单');
    await tester.enterText(
      find.widgetWithText(TextField, t.endpoint),
      'http://localhost:8790/sse',
    );
    await _tap(tester, '发起审批登记');
    expect(find.textContaining('须含端口和路径'), findsOneWidget);
    expect(service.requests, isEmpty);
    expect(find.text('批准登记'), findsNothing);

    await tester.enterText(
      find.widgetWithText(TextField, 'http://localhost:8790/sse'),
      'http://[::1]:8790/sse',
    );
    service.proposalReply = const DesktopReplyAccepted();
    await _tap(tester, '发起审批登记');
    expect(service.requests.single.endpoint, 'http://[::1]:8790/sse');
    expect(find.textContaining('未收到与草稿匹配'), findsOneWidget);
    expect(find.text('批准登记'), findsNothing);
    expect(service.decisions, isEmpty);
    expect(service.commands, [
      isA<DesktopCommandListSkills>(),
      isA<DesktopCommandMcpServers>(),
    ]);

    service.proposalReply = null;
    service.resolutionReply = const DesktopReplyMcpServers(servers: []);
    await _tap(tester, '发起审批登记');
    await _tap(tester, '批准登记');
    expect(find.textContaining('未能确认 MCP 审批结果'), findsOneWidget);
    expect(find.text('登记本地 MCP 服务'), findsOneWidget);
    expect(find.text('测试连接'), findsNothing);
    expect(service.commands, [
      isA<DesktopCommandListSkills>(),
      isA<DesktopCommandMcpServers>(),
    ]);
  });

  for (final t in kFlintMcpTemplates) {
    testWidgets('${t.id} stays editable and needs a fresh explicit approval', (
      tester,
    ) async {
      final service = _Review();
      await _open(tester, service);
      await _tap(tester, t.category);
      final example = t.useSse ? t.endpoint : t.program;
      for (final text in [t.title, t.summary, t.prerequisites, t.safetyNote]) {
        expect(text.trim(), isNotEmpty);
        expect(find.text(text), findsOneWidget);
      }
      expect(find.textContaining(example), findsOneWidget);
      expect(find.textContaining('BLAKE3'), findsOneWidget);
      await _tap(tester, '填充到表单');
      expect(find.text(t.id), findsOneWidget);
      expect(find.text(example), findsOneWidget);
      expect(find.text(t.useSse ? '程序路径' : '回环地址'), findsNothing);
      if (!t.useSse) expect(find.text(t.args.join(' ')), findsOneWidget);
      expect(
        tester.widget<FlintSwitch>(find.byType(FlintSwitch)).value,
        t.suggestedReadOnly,
      );
      expect(service.commands, [
        isA<DesktopCommandListSkills>(),
        isA<DesktopCommandMcpServers>(),
      ]);
      expect(service.requests, isEmpty);
      expect(service.decisions, isEmpty);

      final field = find.widgetWithText(TextField, example);
      // Use the test runner's path as editable text only. No program is run.
      final target = t.useSse
          ? 'http://127.0.0.1:8899/sse'
          : Platform.resolvedExecutable;
      await tester.enterText(field, target);
      await tester.pumpAndSettle();
      expect(service.requests, isEmpty);
      await _tap(tester, '发起审批登记');
      final proposal = service.requests.single;
      expect(proposal.id, t.id);
      expect(proposal.program, t.useSse ? '' : target);
      expect(proposal.arguments, t.args);
      expect(proposal.endpoint, t.useSse ? target : isNull);
      expect(proposal.readOnly, t.suggestedReadOnly);
      expect(find.text('待确认登记 · ${t.id}'), findsOneWidget);
      final digestLabel = t.useSse ? '回环地址 BLAKE3 摘要' : '程序 BLAKE3 摘要';
      expect(find.text('$digestLabel：${'a' * 64}'), findsOneWidget);
      expect(
        find.text('作用域：全局（所有项目） · 只读声明：${t.suggestedReadOnly ? '开启' : '关闭'}'),
        findsOneWidget,
      );
      expect(find.text('发起审批登记'), findsNothing);
      expect(find.text('风险提示：核对授权范围'), findsOneWidget);
      expect(service.decisions, isEmpty);
      expect(find.text('测试连接'), findsNothing);

      final staleApprove = tester
          .widget<FlintButton>(find.widgetWithText(FlintButton, '批准登记'))
          .onPressed!;
      await _tap(tester, '拒绝');
      expect(service.decisions.single.requestId, 'review-1');
      expect(service.decisions.single.approved, isFalse);
      expect(find.text('测试连接'), findsNothing);
      expect(find.text(target), findsOneWidget);
      await _tap(tester, '发起审批登记');
      expect(find.text('$digestLabel：${'a' * 64}'), findsOneWidget);
      staleApprove();
      await tester.pumpAndSettle();
      expect(service.decisions, hasLength(1));
      expect(service.commands, [
        isA<DesktopCommandListSkills>(),
        isA<DesktopCommandMcpServers>(),
      ]);
      await _tap(tester, '批准登记');
      expect(service.decisions, hasLength(2));
      expect(service.decisions.last.requestId, 'review-2');
      expect(service.decisions.last.approved, isTrue);
      expect(service.commands, hasLength(3));
      expect(service.commands.last, isA<DesktopCommandMcpServers>());
      expect(find.text('测试连接'), findsOneWidget);
    });
  }
}
