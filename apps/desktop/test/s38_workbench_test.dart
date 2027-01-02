import 'dart:async';
import 'dart:convert';

import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/session_feed.dart';
import 'package:flint/ui/composer.dart';
import 'package:flint/ui/inspector.dart';
import 'package:flint/ui/primitives.dart';
import 'package:flint/ui/prompt_snippets.dart';
import 'package:flint/ui/shell.dart';
import 'package:flint/ui/shortcuts_overlay.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 'visual_matchers.dart';

final _field = find.descendant(
  of: find.byType(FlintComposer),
  matching: find.byType(TextField),
);
Finder _key(String value) => find.byKey(ValueKey(value));
TextEditingController _input(WidgetTester tester) =>
    tester.widget<TextField>(_field).controller!;

class _Snippets extends PromptSnippetStore {
  final pending = Completer<PromptSnippets>();
  bool delay = false;
  int reads = 0;

  @override
  Future<PromptSnippets> load() async {
    reads++;
    if (delay) return pending.future;
    return PromptSnippets.defaults;
  }
}

class _Workbench {
  final snippets = _Snippets();
  final commands = <DesktopCommand>[];
  bool failGoalOnce = false;
  bool damagedGoal = false;
  List<ShortcutBinding>? shortcuts;
  List<CliEngineProfile> cliEngines = const [];
  final goals = <String, SessionGoal?>{};
  final delayed = Completer<DesktopReply>();
  ChatSession chat(String id) => ChatSession(
    sessionId: id,
    label: '会话$id',
    after: WireU64('0'),
    workspaceId: 1,
  );

  Future<DesktopReply> command(DesktopCommand cmd) async {
    commands.add(cmd);
    switch (cmd) {
      case DesktopCommandSessions():
        return DesktopReplySessions(
          settings: DesktopSettings(
            shortcuts: shortcuts,
            cliEngines: cliEngines,
            providers: [],
            models: [],
            routing: const RoleRouting(),
            leftWidth: 248,
            rightWidth: 320,
          ),
          sessions: [chat('a'), chat('b')],
          workspaces: const [
            Workspace(workspaceId: 1, name: '示例', rootPath: 'project'),
          ],
        );
      case DesktopCommandCreate():
        return DesktopReplyCreated(session: chat('c'));
      case DesktopCommandCompactContext():
        return const DesktopReplyContextCompaction(
          state: CompactionState.completed,
        );
      case DesktopCommandExportSession(:final sessionId):
        final goal = goals[sessionId];
        return DesktopReplyExported(
          through: 0,
          content: jsonEncode({
            'session_id': sessionId,
            'title': chat(sessionId).label,
            if (goal != null)
              'goal': {
                'objective': goal.objective,
                'status': goal.status.toJson(),
                'criteria': [
                  for (final item in goal.criteria)
                    {'text': item.text, 'done': item.done},
                ],
              },
            'turns': [],
          }),
        );
      case DesktopCommandListWorkspaceFiles(:final query):
        if (query == 'old') return delayed.future;
        return const DesktopReplyWorkspaceFiles(
          entries: [
            WorkspaceFileEntry(relativePath: 'src', isDir: true, score: 6),
            WorkspaceFileEntry(
              relativePath: 'src/app.dart',
              isDir: false,
              score: 4,
            ),
          ],
        );
      case DesktopCommandListSkills():
        return const DesktopReplySkills(
          skills: [
            SkillMeta(
              name: 'check',
              description: '检查改动',
              source: SkillSource.workspace,
              relativePath: 'check/SKILL.md',
              enabled: true,
              tags: [],
              triggers: [],
            ),
            SkillMeta(
              name: '检查 文档',
              description: '检查文字',
              source: SkillSource.user,
              relativePath: 'docs/SKILL.md',
              enabled: true,
              tags: [],
              triggers: [],
            ),
          ],
        );
      case DesktopCommandPromptTemplates():
        return const DesktopReplyPromptTemplates(
          templates: [
            PromptTemplate(name: 'review', content: '请审阅变更', workspaceId: 1),
          ],
        );
      case DesktopCommandGetSessionGoal(:final chatId):
        if (damagedGoal) {
          throw const BackendErrorRejected(reason: '会话目标数据损坏，请重新设置目标');
        }
        return DesktopReplySessionGoal(chatId: chatId, goal: goals[chatId]);
      case DesktopCommandSetSessionGoal(:final chatId, :final goal):
        if (failGoalOnce) {
          failGoalOnce = false;
          throw const FormatException();
        }
        goals[chatId] = goal;
        damagedGoal = false;
        return DesktopReplySessionGoal(chatId: chatId, goal: goal);
      case DesktopCommandToggleGoalCriterion(
        :final chatId,
        :final criterionId,
        :final done,
      ):
        final goal = goals[chatId]!;
        goals[chatId] = SessionGoal(
          objective: goal.objective,
          status: goal.status,
          criteria: [
            for (final c in goal.criteria)
              if (c.id == criterionId)
                GoalCriterion(id: c.id, text: c.text, done: done)
              else
                c,
          ],
        );
        return DesktopReplySessionGoal(chatId: chatId, goal: goals[chatId]);
      default:
        return const DesktopReplyAccepted();
    }
  }

  Future<void> mount(
    WidgetTester tester, {
    Brightness brightness = Brightness.light,
  }) async {
    await tester.binding.setSurfaceSize(const Size(1280, 820));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    await tester.pumpWidget(
      MaterialApp(
        theme: buildFlintTheme(brightness),
        home: FlintShell(
          dark: brightness == Brightness.dark,
          onToggleTheme: () {},
          snippetStore: snippets,
          command: command,
          feedFactory: (meta) {
            final feed = SessionFeed(
              '',
              SessionCursor(sessionId: meta.sessionId),
            );
            unawaited(feed.close());
            return feed;
          },
        ),
      ),
    );
    await tester.pumpAndSettle();
  }
}

Future<void> _type(WidgetTester tester, String text) async {
  await tester.enterText(_field, text);
  await tester.pump(const Duration(milliseconds: 180));
  await tester.pumpAndSettle();
}

Future<void> _press(WidgetTester tester, LogicalKeyboardKey key) async {
  await tester.sendKeyEvent(key);
  await tester.pumpAndSettle();
}

Future<void> _tap(WidgetTester tester, Finder target) async {
  await tester.tap(target);
  await tester.pumpAndSettle();
}

void main() {
  for (final (size, brightness) in [
    for (final size in const [Size(960, 640), Size(1440, 900)])
      for (final brightness in Brightness.values) (size, brightness),
  ]) {
    testWidgets('工作台 $size $brightness 实测按钮尺寸、键盘焦点与无溢出', (tester) async {
      final palette = brightness == Brightness.light
          ? FlintPalette.light
          : FlintPalette.dark;
      final ring = keyboardHighlight(palette.fg);
      final app = _Workbench();
      await app.mount(tester, brightness: brightness);
      await tester.binding.setSurfaceSize(size);
      await tester.pumpAndSettle();
      void height(String key, double expected) {
        expect(tester.getSize(_key(key)).height, expected, reason: key);
      }

      void flat() {
        for (final box in tester.widgetList<DecoratedBox>(
          find.byType(DecoratedBox),
        )) {
          if (box.decoration case final BoxDecoration decoration) {
            expect(decoration.boxShadow, isNull);
            expect(decoration.gradient, isNull);
          }
        }
        for (final region in tester.widgetList<MouseRegion>(
          find.byType(MouseRegion),
        )) {
          expect(region.cursor, isDesktopCursor);
        }
        expect(tester.takeException(), isNull);
      }

      void surface(Finder child, Color color, {Border? border}) {
        final boxes = tester.widgetList<Container>(
          find.ancestor(of: child, matching: find.byType(Container)),
        );
        final decoration = boxes
            .map((box) => box.decoration)
            .whereType<BoxDecoration>()
            .firstWhere((decoration) => decoration.color == color);
        expect(decoration.border, border);
        expect(decoration.boxShadow, isNull);
      }

      await _type(tester, '@src');
      await _press(tester, LogicalKeyboardKey.arrowDown);
      height('mention-src/app.dart', 28);
      surface(
        _key('mention-src/app.dart'),
        palette.popover,
        border: palette.hairline,
      );
      expect(
        find.ancestor(of: _key('mention-src/app.dart'), matching: ring),
        findsOneWidget,
      );
      expect(tester.widget<TextField>(_field).focusNode!.hasFocus, isTrue);
      flat();
      await _press(tester, LogicalKeyboardKey.escape);
      await _type(tester, '/');
      await _press(tester, LogicalKeyboardKey.arrowDown);
      height('slash-goal', 28);
      surface(_key('slash-goal'), palette.popover, border: palette.hairline);
      flat();
      expect(
        find.ancestor(of: _key('slash-goal'), matching: ring),
        findsOneWidget,
      );
      await _press(tester, LogicalKeyboardKey.tab);
      expect(
        find.ancestor(of: _key('goal-title'), matching: ring),
        findsOneWidget,
      );
      height('goal-save', 36);
      surface(_key('goal-save'), palette.surface);
      await tester.enterText(_key('goal-title'), '发布工作台');
      await _tap(tester, find.text('添加验收项'));
      expect(tester.getSize(find.byTooltip('移除验收项')).height, 28);
      await tester.enterText(_key('goal-item-0'), '离线检查');
      await _tap(tester, _key('goal-save'));
      height('goal-edit', 32);
      height('goal-clear', 32);
      final id = app.goals['c']!.criteria.single.id;
      height('goal-check-$id', 28);
      expect(
        tester.widget<Checkbox>(_key('goal-check-$id')).side,
        BorderSide.none,
      );
      await _tap(tester, _key('goal-check-$id'));
      expect(
        find.ancestor(of: _key('goal-check-$id'), matching: ring),
        findsNothing,
      );
      flat();
      await _type(tester, '/skills');
      await _press(tester, LogicalKeyboardKey.enter);
      height('skills-refresh', 32);
      flat();
    }, variant: TargetPlatformVariant.only(TargetPlatform.windows));
  }

  testWidgets('手动压缩、自动摘要和超长工具结果到达后仍可勾选原会话目标', (tester) async {
    final app = _Workbench();
    app.goals['a'] = const SessionGoal(
      objective: '保留会话锚点',
      criteria: [GoalCriterion(id: 'review', text: '确认结果')],
    );
    await app.mount(tester);
    await _tap(tester, find.text('会话a').first);
    await _tap(tester, _key('inspector-toggle'));
    final session = tester
        .widget<FlintComposer>(find.byType(FlintComposer))
        .session!;
    void snapshot(int n, AskState state) => session.synchronize(
      HistoryPage(
        sessionId: 'a',
        turns: [
          HistoryTurn(
            number: n,
            userText: '读取文件',
            assistantText: '',
            askState: state,
            taskId: 't$n',
            turnId: 'u$n',
            artifacts: const [],
          ),
        ],
      ),
    );
    snapshot(1, AskState.answered);
    await _type(tester, '/compact');
    await _press(tester, LogicalKeyboardKey.enter);
    expect(
      app.commands.whereType<DesktopCommandCompactContext>().single.sessionId,
      'a',
    );
    expect(session.compactionFeedback.value?.state, CompactionState.completed);
    expect(find.text('保留会话锚点'), findsOneWidget);
    final check = _key('goal-check-review');
    await _tap(tester, check);
    snapshot(2, AskState.streaming);
    var sequence = 0;
    void emit(Payload payload) {
      sequence++;
      session.accept(
        EventDelta(
          sessionId: 'a',
          taskId: 't2',
          turnId: 'u2',
          eventId: 'e$sequence',
          sequence: WireU64('$sequence'),
          timestamp: WireU64('$sequence'),
          payload: payload,
        ),
      );
    }

    emit(
      const PayloadToolStarted(
        callId: 'context-summary',
        tool: 'summarize_context',
      ),
    );
    await tester.pump();
    expect(session.compactionFeedback.value?.automatic, isTrue);
    expect(session.compacting, isTrue);
    expect(tester.widget<Checkbox>(check).value, isTrue);
    emit(const PayloadToolCompleted(callId: 'context-summary', success: true));
    emit(const PayloadToolStarted(callId: 'read', tool: 'read_file'));
    emit(const PayloadToolCompleted(callId: 'read', success: true));
    emit(
      PayloadBlobRef(
        callId: 'read',
        blob: BlobRef(
          hash: 'a' * 64,
          bytes: WireU64('112010'),
          mediaType: 'text/plain',
          preview: InlineText('首行…截断…末行'),
        ),
      ),
    );
    emit(const PayloadTaskStateChanged(state: TaskState.completed));
    await tester.pumpAndSettle();
    expect(session.compactionFeedback.value?.state, CompactionState.completed);
    expect(session.head!.toolBlob('read')!.bytes.value, '112010');
    expect(find.text('保留会话锚点'), findsOneWidget);
    expect(tester.widget<Checkbox>(check).value, isTrue);
    await _tap(tester, check);
    expect(app.goals['a']!.criteria.single.done, isFalse);
    expect(app.commands.whereType<DesktopCommandSetSessionGoal>(), isEmpty);
    expect(tester.takeException(), isNull);
  });

  testWidgets('侧栏导出未选中的会话只使用该会话的目标快照', (tester) async {
    final app = _Workbench();
    app.goals['a'] = const SessionGoal(objective: '当前目标');
    app.goals['b'] = const SessionGoal(
      objective: '导出目标',
      criteria: [GoalCriterion(id: 'internal-id', text: '验收通过', done: true)],
    );
    await app.mount(tester);
    await _tap(tester, find.text('会话a').first);
    final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
    await mouse.addPointer(location: Offset.zero);
    addTearDown(mouse.removePointer);
    await mouse.moveTo(tester.getCenter(find.text('会话b')));
    await tester.pumpAndSettle();
    await _tap(tester, _key('session-menu-b'));
    await _tap(tester, find.text('导出会话'));
    final preview = tester.widget<Text>(_key('session-export-preview')).data!;
    expect(preview, contains('导出目标'));
    expect(preview, contains('- [x] 验收通过'));
    expect(preview, isNot(contains('当前目标')));
    expect(
      app.commands.whereType<DesktopCommandExportSession>().single.sessionId,
      'b',
    );
    await _tap(tester, find.text('包含会话目标与验收进度'));
    expect(tester.widget<Text>(_key('session-export-preview')).data, '# 会话b\n');
    await _tap(tester, find.byTooltip('关闭导出窗口'));
    expect(tester.takeException(), isNull);
  });

  testWidgets('删除查询后迟到的结果不得重新打开菜单或插入引用', (tester) async {
    final app = _Workbench();
    await app.mount(tester);
    await _type(tester, '@old');
    expect(
      app.commands.whereType<DesktopCommandListWorkspaceFiles>().single.query,
      'old',
    );
    await _type(tester, '');
    app.delayed.complete(
      const DesktopReplyWorkspaceFiles(
        entries: [
          WorkspaceFileEntry(relativePath: 'old.txt', isDir: false, score: 5),
        ],
      ),
    );
    await tester.pumpAndSettle();
    expect(_key('mention-old.txt'), findsNothing);
    expect(_input(tester).text, isEmpty);
    expect(app.commands.whereType<DesktopCommandSend>(), isEmpty);
  });

  testWidgets('已保存的组合键优先，长按回车只填入模板一次', (tester) async {
    final app = _Workbench()
      ..shortcuts = const [
        ShortcutBinding(action: 'toggle_left', chord: 'Ctrl+Enter'),
      ];
    await app.mount(tester);
    await _type(tester, '/rev');
    expect(_key('slash-tpl-review'), findsOneWidget);
    await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
    await tester.pumpAndSettle();
    expect(find.byTooltip('展开左侧栏 (Ctrl+Enter)'), findsOneWidget);
    expect(_input(tester).text, '/rev');
    await tester.sendKeyDownEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    await tester.sendKeyRepeatEvent(LogicalKeyboardKey.enter);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(_input(tester).text, '请审阅变更');
    expect(app.commands.whereType<DesktopCommandSend>(), isEmpty);
  });

  testWidgets('统一面板与快捷键速查分别处理输入和退出', (tester) async {
    final app = _Workbench();
    await app.mount(tester);
    await _type(tester, '/rev');
    final option = _key('slash-tpl-review');
    expect(option, findsOneWidget);
    await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
    await tester.sendKeyEvent(LogicalKeyboardKey.slash);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
    await tester.pumpAndSettle();
    expect(find.byType(FlintShortcutsOverlay), findsOneWidget);
    expect(_input(tester).text, '/rev');
    await _press(tester, LogicalKeyboardKey.escape);
    expect(find.byType(FlintShortcutsOverlay), findsNothing);
    expect(option, findsOneWidget);
    await _press(tester, LogicalKeyboardKey.tab);
    expect(_input(tester).text, '请审阅变更');

    expect(_key('composer-snippets'), findsNothing);
    await _type(tester, '/调试');
    await _press(tester, LogicalKeyboardKey.tab);
    expect(_input(tester).text, PromptSnippets.defaults.items[1].body);
    await _type(tester, '/goal');
    expect(_key('slash-goal'), findsOneWidget);
    await _press(tester, LogicalKeyboardKey.escape);
    expect(_input(tester).text, '/goal');
    expect(_key('slash-goal'), findsNothing);
    expect(_key('goal-title'), findsNothing);
    expect(app.commands.whereType<DesktopCommandSend>(), isEmpty);
    expect(app.commands.whereType<DesktopCommandCreate>(), isEmpty);
  }, variant: TargetPlatformVariant.only(TargetPlatform.windows));

  testWidgets('一个斜杠面板跨组循环选择命令、工作区模板、片段与技能', (tester) async {
    final app = _Workbench();
    await app.mount(tester);
    expect(app.snippets.reads, 0);
    await _type(tester, '/');
    void selected(String id) {
      expect(
        tester.widget<FlintButton>(_key(id).hitTestable()).selected,
        isTrue,
      );
      expect(
        tester.widget<TextField>(_field).focusNode!.hasPrimaryFocus,
        isTrue,
      );
    }

    for (final group in ['内置命令', '提示模板', '本地技能']) {
      expect(find.text(group).hitTestable(), findsOneWidget);
    }
    await _tap(tester, find.text('本地技能'));
    selected('slash-skill-check');
    await _tap(tester, find.text('提示模板'));
    selected('slash-tpl-review');
    await _tap(tester, find.text('内置命令'));
    for (final id in [
      'compact',
      'goal',
      'newChat',
      'mode',
      'model',
      'diff',
      'skills',
    ]) {
      selected('slash-$id');
      await _press(tester, LogicalKeyboardKey.arrowDown);
    }
    selected('slash-tpl-review');
    expect(find.text('/review · 工作区').hitTestable(), findsOneWidget);
    expect(find.text('提示模板').hitTestable(), findsOneWidget);
    await _press(tester, LogicalKeyboardKey.arrowDown);
    selected('slash-snippet-code-review');
    for (var i = 0; i < 3; i++) {
      await _press(tester, LogicalKeyboardKey.arrowDown);
    }
    selected('slash-skill-check');
    expect(find.text('本地技能').hitTestable(), findsOneWidget);
    await _press(tester, LogicalKeyboardKey.arrowDown);
    await _press(tester, LogicalKeyboardKey.arrowDown);
    selected('slash-compact');
    await _type(tester, '/模板');
    await _press(tester, LogicalKeyboardKey.arrowDown);
    await _press(tester, LogicalKeyboardKey.arrowDown);
    await _press(tester, LogicalKeyboardKey.tab);
    expect(_input(tester).text, PromptSnippets.defaults.items[1].body);
    expect(app.snippets.reads, 1);
    expect(app.commands.whereType<DesktopCommandSend>(), isEmpty);
  });

  testWidgets('模板库迟到时保留技能高亮并滚动到该行', (tester) async {
    final app = _Workbench();
    app.snippets.delay = true;
    await app.mount(tester);
    await _type(tester, '/');
    await _press(tester, LogicalKeyboardKey.arrowUp);
    final row = _key('slash-skill-检查 文档').hitTestable();
    expect(tester.widget<FlintButton>(row).selected, isTrue);
    app.snippets.pending.complete(
      PromptSnippets([
        for (var i = 0; i < 100; i++)
          PromptSnippet(title: '片段$i', category: '测试', body: '内容$i'),
      ]),
    );
    await tester.pumpAndSettle();
    expect(tester.widget<FlintButton>(row).selected, isTrue);
    await _press(tester, LogicalKeyboardKey.enter);
    expect(_input(tester).text, '/skill:"检查 文档" ');
    expect(app.commands.whereType<DesktopCommandSend>(), isEmpty);
  });

  testWidgets('等待片段时回车不会发送查询，关闭后忽略旧结果', (tester) async {
    final app = _Workbench();
    app.snippets.delay = true;
    await app.mount(tester);
    await _type(tester, '/调试');
    await _press(tester, LogicalKeyboardKey.enter);
    expect(_input(tester).text, '/调试');
    await _press(tester, LogicalKeyboardKey.escape);
    app.snippets.pending.complete(PromptSnippets.defaults);
    await tester.pumpAndSettle();
    expect(_key('slash-snippet-root-cause'), findsNothing);
    expect(app.commands.whereType<DesktopCommandSend>(), isEmpty);
  });

  testWidgets('新手可从 /model 直接配置模型', (tester) async {
    final app = _Workbench();
    await app.mount(tester);
    await _type(tester, '/model');
    await _press(tester, LogicalKeyboardKey.enter);
    expect(find.text('厂商与密钥'), findsWidgets);
    expect(app.commands.whereType<DesktopCommandSend>(), isEmpty);
  });

  testWidgets('/model 选择本地引擎后，保存草稿目标和首次发送沿用同一会话与引擎', (tester) async {
    final app = _Workbench()
      ..cliEngines = const [
        CliEngineProfile(
          id: 'local',
          name: '审阅 CLI',
          kind: CliEngineKind.custom,
          program: 'reader',
          enabled: true,
        ),
      ];
    await app.mount(tester);
    await _type(tester, '/model');
    await _press(tester, LogicalKeyboardKey.enter);
    await _tap(tester, find.text('审阅 CLI'));
    await _type(tester, '/goal');
    await _press(tester, LogicalKeyboardKey.enter);
    await tester.enterText(_key('goal-title'), '检查变更');
    await _tap(tester, _key('goal-save'));
    expect(app.goals['c']!.objective, '检查变更');
    final binding = app.commands
        .whereType<DesktopCommandSelectSessionCliEngine>()
        .single;
    expect(binding.sessionId, 'c');
    expect(binding.profileId, 'local');
    expect(app.commands.whereType<DesktopCommandSendCli>(), isEmpty);

    await _type(tester, '开始审阅');
    await _press(tester, LogicalKeyboardKey.enter);
    final sent = app.commands.whereType<DesktopCommandSendCli>().single;
    expect(sent.sessionId, binding.sessionId);
    expect(sent.prompt, '开始审阅');
    expect(app.commands.whereType<DesktopCommandCreate>(), hasLength(1));
    expect(app.commands.whereType<DesktopCommandSelectCli>(), isEmpty);
    expect(app.commands.whereType<DesktopCommandSend>(), isEmpty);
  });

  testWidgets('损坏的目标可重新设置，保存前不覆盖原记录', (tester) async {
    final app = _Workbench()..damagedGoal = true;
    await app.mount(tester);
    await _tap(tester, find.text('会话a').first);
    await _type(tester, '/goal');
    await _press(tester, LogicalKeyboardKey.tab);
    expect(find.text('会话目标数据损坏，请重新设置目标'), findsOneWidget);
    await _tap(tester, find.text('取消').last);
    expect(app.commands.whereType<DesktopCommandSetSessionGoal>(), isEmpty);
    await _tap(tester, _key('goal-repair'));
    await tester.enterText(_key('goal-title'), '重新验证');
    await _tap(tester, _key('goal-save'));
    expect(app.goals['a']!.objective, '重新验证');
    expect(
      app.commands.whereType<DesktopCommandSetSessionGoal>(),
      hasLength(1),
    );
    expect(app.commands.whereType<DesktopCommandCreate>(), isEmpty);
  });

  testWidgets('补全尊重输入法、忽略邮箱、合并查询并丢弃迟到的结果', (tester) async {
    final app = _Workbench();
    await app.mount(tester);
    await _type(tester, 'test@example');
    await tester.showKeyboard(_field);
    tester.testTextInput.updateEditingValue(
      const TextEditingValue(
        text: '@wen',
        selection: TextSelection.collapsed(offset: 4),
        composing: TextRange(start: 1, end: 4),
      ),
    );
    await tester.pump(const Duration(milliseconds: 250));
    await _press(tester, LogicalKeyboardKey.enter);
    expect(app.commands.whereType<DesktopCommandListWorkspaceFiles>(), isEmpty);
    expect(app.commands.whereType<DesktopCommandSend>(), isEmpty);
    await _type(tester, '@old');
    await tester.enterText(_field, '@s');
    await tester.pump(const Duration(milliseconds: 30));
    await _type(tester, '检查@src');
    app.delayed.complete(const DesktopReplyWorkspaceFiles(entries: []));
    await tester.pumpAndSettle();
    expect(
      app.commands.whereType<DesktopCommandListWorkspaceFiles>().map(
        (c) => c.query,
      ),
      ['old', 'src'],
    );
    expect(_key('mention-src'), findsOneWidget);
    await _press(tester, LogicalKeyboardKey.escape);
    expect(_key('mention-src'), findsNothing);
    expect(_input(tester).text, '检查@src');
  });

  testWidgets('文件与目录均可通过键盘引用、移除，保留光标后的文字', (tester) async {
    final app = _Workbench();
    await app.mount(tester);
    await _type(tester, '检查 @src 后续');
    _input(tester).selection = const TextSelection.collapsed(offset: 7);
    await tester.pump(const Duration(milliseconds: 200));
    await tester.pumpAndSettle();
    await _press(tester, LogicalKeyboardKey.arrowUp);
    await _press(tester, LogicalKeyboardKey.tab);
    expect(_input(tester).text, '检查  后续');
    expect(_input(tester).selection.extentOffset, 3);
    final pill = _key('quote-chip-q-1');
    expect(pill, findsOneWidget);
    await _tap(
      tester,
      find.descendant(of: pill, matching: find.byType(GestureDetector)).last,
    );
    expect(pill, findsNothing);
    await _type(tester, '检查 @src');
    await _press(tester, LogicalKeyboardKey.arrowDown);
    await _press(tester, LogicalKeyboardKey.arrowUp);
    await _press(tester, LogicalKeyboardKey.enter);
    expect(find.text('src/'), findsOneWidget);
    expect(_input(tester).text, '检查 ');
    await _type(tester, '/skill:ch');
    await _press(tester, LogicalKeyboardKey.tab);
    expect(_input(tester).text, '/skill:check ');
    await _press(tester, LogicalKeyboardKey.enter);
    final prompt = app.commands.whereType<DesktopCommandSend>().single.prompt;
    expect(prompt, startsWith('/skill:check'));
    expect(prompt, contains('[针对目录 src/]'));
  });

  testWidgets('斜杠菜单支持模板、模式、变更、技能列表与刷新', (tester) async {
    final app = _Workbench();
    await app.mount(tester);
    await _type(tester, '/rev');
    await _press(tester, LogicalKeyboardKey.enter);
    expect(_input(tester).text, '请审阅变更');
    await _type(tester, '/mode');
    await _press(tester, LogicalKeyboardKey.tab);
    expect(_key('mode-fullAuto'), findsOneWidget);
    await _press(tester, LogicalKeyboardKey.arrowUp);
    await _press(tester, LogicalKeyboardKey.enter);
    expect(
      tester.widget<FlintComposer>(find.byType(FlintComposer)).approvalMode,
      AgentMode.fullAuto,
    );
    await _type(tester, '/diff');
    await _press(tester, LogicalKeyboardKey.enter);
    expect(tester.widget<FlintInspector>(find.byType(FlintInspector)).tab, 1);
    await _type(tester, '/skill:检查');
    await _press(tester, LogicalKeyboardKey.tab);
    expect(_input(tester).text, '/skill:"检查 文档" ');
    await _type(tester, '/skills');
    await _press(tester, LogicalKeyboardKey.enter);
    expect(find.text('检查改动'), findsOneWidget);
    expect(find.text('检查文字'), findsOneWidget);
    final before = app.commands.whereType<DesktopCommandListSkills>().length;
    await _tap(tester, _key('skills-refresh'));
    expect(
      app.commands.whereType<DesktopCommandListSkills>().length,
      before + 1,
    );
    expect(
      app.commands.whereType<DesktopCommandListSkills>().last.workspaceId,
      1,
    );
    expect(app.commands.whereType<DesktopCommandSend>(), isEmpty);
  });

  testWidgets('新会话目标保存失败后，保留原文并在同一会话重试', (tester) async {
    final app = _Workbench()..failGoalOnce = true;
    await app.mount(tester);
    await _type(tester, '/goal');
    await _press(tester, LogicalKeyboardKey.tab);
    await tester.enterText(_key('goal-title'), '保留未保存的目标');
    await _tap(tester, _key('goal-save'));
    expect(find.text('保留未保存的目标'), findsOneWidget);
    expect(find.text('目标保存未确认，草稿已保留'), findsOneWidget);
    await _tap(tester, _key('goal-save'));
    expect(app.goals['c']!.objective, '保留未保存的目标');
    expect(app.commands.whereType<DesktopCommandCreate>(), hasLength(1));
  });

  testWidgets('首条消息前设定目标，切换会话恢复勾选，编辑保留编号并清空', (tester) async {
    final app = _Workbench();
    await app.mount(tester);
    await _type(tester, '/goal');
    await _press(tester, LogicalKeyboardKey.enter);
    expect(_key('goal-title'), findsOneWidget);
    await tester.enterText(_key('goal-title'), '发布桌面版');
    await _tap(tester, find.text('添加验收项'));
    await tester.enterText(_key('goal-item-0'), '完成离线验证');
    await _tap(tester, _key('goal-save'));
    expect(app.commands.whereType<DesktopCommandSend>(), isEmpty);
    expect(app.goals['c']!.objective, '发布桌面版');
    final checkId = app.goals['c']!.criteria.single.id;
    await _tap(tester, _key('goal-check-$checkId'));
    expect(app.goals['c']!.criteria.single.done, isTrue);
    await _type(tester, '/new');
    await _press(tester, LogicalKeyboardKey.enter);
    expect(find.text('设定本会话目标'), findsOneWidget);
    await _tap(tester, find.text('会话c').first);
    expect(tester.widget<Checkbox>(_key('goal-check-$checkId')).value, isTrue);
    await _tap(tester, _key('goal-edit'));
    await tester.enterText(_key('goal-title'), '发布新版');
    await _tap(tester, find.byType(FlintSwitch).last);
    await _tap(tester, _key('goal-save'));
    expect(app.goals['c']!.status, GoalStatus.completed);
    expect(app.goals['c']!.criteria.single.id, checkId);
    expect(app.goals['c']!.criteria.single.done, isTrue);
    await _tap(tester, _key('goal-edit'));
    await _tap(tester, find.byTooltip('移除验收项'));
    await _tap(tester, find.text('添加验收项'));
    await tester.enterText(_key('goal-item-0'), '重新验证');
    await _tap(tester, _key('goal-save'));
    final replacement = app.goals['c']!.criteria.single;
    expect(replacement.id, isNot(checkId));
    expect(replacement.done, isFalse);
    await _tap(tester, _key('goal-clear'));
    expect(app.goals['c'], isNull);
    expect(find.text('设定本会话目标'), findsOneWidget);
  });
}
