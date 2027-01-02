import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/history_pipe.dart';
import 'package:flint/ipc/session_feed.dart';
import 'package:flint/session_controller.dart';
import 'package:flint/ui/inspector.dart';
import 'package:flint/ui/markdown.dart';
import 'package:flint/ui/primitives.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flint/ui/transcript.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

const _tool = 'run_workspace_command';

SessionController _session(List<BackendControlReply> replies) {
  final controller = SessionController(
    '命令测试',
    SessionFeed(HistoryPipe.desktop, const SessionCursor(sessionId: 's')),
    command: (cmd) async {
      if (cmd is DesktopCommandControl) {
        replies.add(cmd.command as BackendControlReply);
      }
      return const DesktopReplyAccepted();
    },
  );
  addTearDown(controller.dispose);
  controller.synchronize(
    const HistoryPage(
      sessionId: 's',
      turns: [
        HistoryTurn(
          number: 1,
          userText: '运行测试',
          assistantText: '',
          askState: AskState.streaming,
          taskId: 'task',
          turnId: 'turn',
          artifacts: [],
        ),
      ],
    ),
  );
  controller.setCaughtUp(true);
  return controller;
}

void _emit(SessionController controller, int n, Payload payload) {
  controller.accept(
    EventDelta(
      eventId: 'event-$n',
      sessionId: 's',
      taskId: 'task',
      turnId: 'turn',
      sequence: WireU64('$n'),
      timestamp: WireU64('${n * 3000}'),
      payload: payload,
    ),
  );
}

Future<void> _show(
  WidgetTester tester,
  SessionController controller, {
  bool inspector = false,
  bool liveActivity = false,
}) async {
  await tester.binding.setSurfaceSize(const Size(1080, 900));
  addTearDown(() => tester.binding.setSurfaceSize(null));
  await tester.pumpWidget(
    MaterialApp(
      theme: buildFlintTheme(inspector ? Brightness.light : Brightness.dark),
      home: Scaffold(
        body: Row(
          children: [
            Expanded(
              child: FlintTranscript(session: controller, bottomPadding: 0),
            ),
            if (inspector)
              SizedBox(
                width: 300,
                child: FlintInspector(
                  session: controller,
                  tab: 2,
                  visible: true,
                  onTabChanged: (_) {},
                  onClose: () {},
                ),
              ),
          ],
        ),
      ),
    ),
  );
  if (liveActivity) {
    // Allow the approval card to open without waiting on unrelated animations.
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 500));
  } else {
    await tester.pumpAndSettle();
  }
}

void _noShadows(WidgetTester tester, Finder root) {
  final boxes = tester.widgetList<DecoratedBox>(
    find.descendant(of: root, matching: find.byType(DecoratedBox)),
  );
  expect(boxes, isNotEmpty);
  for (final box in boxes) {
    if (box.decoration case BoxDecoration(:final boxShadow)) {
      expect(boxShadow, isNull);
    }
  }
}

void main() {
  for (final approve in [true, false]) {
    testWidgets('两处命令卡完整展示参数，点击「${approve ? '允许本次' : '拒绝'}」后不能重复提交', (
      tester,
    ) async {
      final replies = <BackendControlReply>[];
      final session = _session(replies);
      _emit(
        session,
        1,
        const PayloadTaskStateChanged(state: TaskState.running),
      );
      _emit(
        session,
        2,
        const PayloadApprovalRequested(
          requestId: 'once',
          callId: 'test',
          operation: _tool,
          target: '/project/app',
          arguments: [
            '/tools/rustup',
            'test',
            '--package',
            'one argument',
            'timeout_ms=15000',
            'max_output_bytes=65536',
            'program=cargo',
          ],
          impact: '在指定工作目录运行本地程序。',
          risk: '程序可能执行项目代码、修改文件或访问网络。仅在信任此项目时允许。',
        ),
      );
      _emit(
        session,
        3,
        const PayloadTaskStateChanged(state: TaskState.awaitingApproval),
      );
      await _show(tester, session, inspector: true);
      for (final field in [
        '命令程序',
        'cargo\n/tools/rustup',
        '参数列表',
        'test',
        '--package',
        'one argument',
        '工作目录',
        '/project/app',
        '最长运行',
        '15 秒',
        '输出上限',
        '65536 字节',
        '风险说明',
        '拒绝',
        '允许本次',
      ]) {
        expect(find.text(field), findsNWidgets(2), reason: field);
      }
      expect(find.textContaining('可能执行项目代码'), findsNWidgets(2));
      for (final card in find.byType(FlintApprovalCard).evaluate()) {
        final texts = tester
            .widgetList<Text>(
              find.descendant(
                of: find.byWidget(card.widget),
                matching: find.byType(Text),
              ),
            )
            .map((text) => text.data);
        expect(
          texts,
          containsAllInOrder(['test', '--package', 'one argument']),
        );
      }
      expect(
        find.textContaining(
          RegExp(r'timeout_ms|max_output_bytes|program=|run_workspace_command'),
        ),
        findsNothing,
      );
      _noShadows(tester, find.byType(FlintApprovalCard));
      await tester.tap(
        approve ? find.text('允许本次').first : find.text('拒绝').last,
      );
      await tester.pumpAndSettle();
      await tester.tap(
        approve ? find.text('拒绝').last : find.text('允许本次').first,
      );
      await tester.pumpAndSettle();
      expect(replies.single.taskId, 'task');
      expect(replies.single.requestId, 'once');
      expect(replies.single.approved, approve);
      _emit(
        session,
        4,
        PayloadApprovalResolved(requestId: 'once', approved: approve),
      );
      await tester.pumpAndSettle();
      expect(find.textContaining('工作区命令 · '), findsOneWidget);
      expect(find.textContaining(_tool), findsNothing);
    });
  }

  testWidgets('旧版文件查询按程序和参数展示，保留原始时间限制', (tester) async {
    final session = _session([]);
    _emit(session, 1, const PayloadTaskStateChanged(state: TaskState.running));
    _emit(
      session,
      2,
      const PayloadApprovalRequested(
        requestId: 'legacy',
        callId: 'query',
        operation: _tool,
        target: '/project',
        arguments: [
          '/tools/where.exe',
          '.:README.md',
          'timeout_ms=800',
          'max_output_bytes=128',
        ],
        impact: 'the operation has high system impact',
        risk: 'high-risk system operation',
      ),
    );
    _emit(
      session,
      3,
      const PayloadTaskStateChanged(state: TaskState.awaitingApproval),
    );
    await _show(tester, session);
    expect(find.text('/tools/where.exe'), findsOneWidget);
    expect(find.text('.:README.md'), findsOneWidget);
    expect(find.text('800 毫秒'), findsOneWidget);
    expect(find.text('128 字节'), findsOneWidget);
    expect(find.textContaining('仅查询指定文件'), findsOneWidget);
    expect(find.textContaining('high-risk'), findsNothing);
    _noShadows(tester, find.byType(FlintApprovalCard));
  });

  testWidgets('命令等待审批时不显示为正在运行，保留不完整的旧版参数', (tester) async {
    final session = _session([]);
    _emit(session, 1, const PayloadTaskStateChanged(state: TaskState.running));
    _emit(
      session,
      2,
      const PayloadToolStarted(callId: 'pending', tool: _tool, detail: 'cargo'),
    );
    _emit(
      session,
      3,
      const PayloadApprovalRequested(
        requestId: 'pending-request',
        callId: 'pending',
        operation: _tool,
        target: '/project',
        arguments: ['/tools/cargo', 'test', 'program=example'],
        impact: '',
        risk: '',
      ),
    );
    _emit(
      session,
      4,
      const PayloadTaskStateChanged(state: TaskState.awaitingApproval),
    );
    await _show(tester, session, liveActivity: true);
    expect(find.text('有命令等待审批'), findsOneWidget);
    final row = find.byKey(const ValueKey('call-pending'));
    expect(
      find.descendant(of: row, matching: find.text('等待审批')),
      findsOneWidget,
    );
    expect(
      find.descendant(of: row, matching: find.byType(FlintSpinner)),
      findsNothing,
    );
    expect(find.text('正在运行'), findsNothing);
    expect(find.textContaining('正在执行…'), findsNothing);
    expect(find.text('正在思考…'), findsNothing);
    expect(find.text('program=example'), findsOneWidget);
    expect(find.text('最长运行'), findsNothing);
    expect(find.text('输出上限'), findsNothing);
    expect(find.textContaining('可能执行项目代码'), findsOneWidget);
  });

  test('仅解析首行状态，兼容两种换行符并保留两路输出', () {
    const header = 'exit_code=-1 elapsed_ms=9\r\nstdout:\r\n';
    const body = 'exit_code=0 elapsed_ms=1\r\nstderr:\r\n[truncated]';
    final result = WorkspaceCommandOutput.parse('$header$body')!;
    expect(result.status, '退出码 -1 · 耗时 9 毫秒');
    expect(result.streams, '标准输出\nexit_code=0 elapsed_ms=1\n错误输出\n〔输出已截断〕');
    expect(WorkspaceCommandOutput.parse('prefix\n$header$body'), isNull);
    expect(WorkspaceCommandOutput.parse('$header\nstderr:\n')!.summary, '无输出');
  });

  testWidgets('拒绝审批不会显示为已运行', (tester) async {
    final session = _session([]);
    _emit(session, 1, const PayloadTaskStateChanged(state: TaskState.running));
    _emit(
      session,
      2,
      const PayloadToolStarted(callId: 'rejected', tool: _tool, detail: 'git'),
    );
    _emit(
      session,
      3,
      PayloadToolCompleted(
        callId: 'rejected',
        success: false,
        output: InlineText('Operation refused: ApprovalRejected'),
      ),
    );
    _emit(
      session,
      4,
      const PayloadTaskStateChanged(state: TaskState.completed),
    );
    await _show(tester, session);
    await tester.tap(find.textContaining('用时'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('1 条命令未运行'));
    await tester.pumpAndSettle();
    expect(find.text('未获本次授权，命令未运行。'), findsOneWidget);
    expect(find.textContaining('已运行'), findsNothing);
    expect(find.textContaining('退出码'), findsNothing);
  });

  testWidgets('命令活动使用实际进程耗时，并显示两路脱敏输出与长输出预览', (tester) async {
    final session = _session([]);
    _emit(session, 1, const PayloadTaskStateChanged(state: TaskState.running));
    _emit(
      session,
      2,
      const PayloadToolStarted(callId: 'short', tool: _tool, detail: 'python'),
    );
    _emit(
      session,
      3,
      PayloadToolCompleted(
        callId: 'short',
        success: false,
        output: InlineText(
          'exit_code=7 elapsed_ms=53\nstdout:\n检查完成\n[redacted sensitive output]\n'
          'stderr:\n未通过\n-before\n+after\n[redacted sensitive output]',
        ),
      ),
    );
    _emit(
      session,
      4,
      const PayloadToolStarted(callId: 'long', tool: _tool, detail: 'cargo'),
    );
    _emit(
      session,
      5,
      PayloadBlobRef(
        callId: 'long',
        blob: BlobRef(
          hash: 'preview',
          bytes: WireU64('6000'),
          mediaType: 'text/plain',
          preview: InlineText('exit_code=0 elapsed_ms=1234\nstdout:\n构建成功\n'),
        ),
      ),
    );
    _emit(
      session,
      6,
      const PayloadToolCompleted(callId: 'long', success: true),
    );
    _emit(
      session,
      7,
      const PayloadTaskStateChanged(state: TaskState.completed),
    );
    await _show(tester, session);
    await tester.tap(find.textContaining('用时'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('已运行 2 条命令'));
    await tester.pumpAndSettle();
    expect(find.text('退出码 7 · 耗时 53 毫秒'), findsOneWidget);
    expect(find.text('退出码 0 · 耗时 1234 毫秒'), findsOneWidget);
    expect(find.text('构建成功'), findsOneWidget);
    expect(find.textContaining('检查完成 · 〔已隐藏敏感内容〕 · 未通过'), findsOneWidget);
    expect(find.textContaining('3000ms'), findsNothing);
    expect(find.text('失败'), findsOneWidget);
    expect(find.byType(DiffDeltaBadges), findsNothing);
    _noShadows(tester, find.byKey(const ValueKey('call-short')));
    await tester.tap(find.text('python'));
    await tester.pumpAndSettle();
    expect(find.byType(FlintDiffView), findsNothing);
    expect(find.textContaining('+after', findRichText: true), findsWidgets);
    expect(find.textContaining('标准输出', findRichText: true), findsWidgets);
    expect(find.textContaining('错误输出', findRichText: true), findsWidgets);
    expect(
      find.textContaining('redacted sensitive output', findRichText: true),
      findsNothing,
    );
    _noShadows(tester, find.byKey(const ValueKey('call-short')));
  });
}
