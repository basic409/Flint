import 'dart:async';

import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/session_feed.dart';
import 'package:flint/ui/composer.dart';
import 'package:flint/ui/inspector.dart';
import 'package:flint/ui/primitives.dart';
import 'package:flint/ui/shell.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

final _field = find.descendant(
  of: find.byType(FlintComposer),
  matching: find.byType(TextField),
);
Finder _key(String value) => find.byKey(ValueKey(value));
TextEditingController _input(WidgetTester tester) =>
    tester.widget<TextField>(_field).controller!;

class _Workbench {
  final commands = <DesktopCommand>[];
  bool failGoalOnce = false;
  bool damagedGoal = false;
  List<ShortcutBinding>? shortcuts;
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
          templates: [PromptTemplate(name: 'review', content: '请审阅变更')],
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

  Future<void> mount(WidgetTester tester) async {
    await tester.binding.setSurfaceSize(const Size(1280, 820));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    await tester.pumpWidget(
      MaterialApp(
        theme: buildFlintTheme(Brightness.light),
        home: FlintShell(
          dark: false,
          onToggleTheme: () {},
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
