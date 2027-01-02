import 'dart:async';

import 'package:flint/generated/protocol.dart';
import 'package:flint/ui/primitives.dart';
import 'package:flint/ui/settings.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 'visual_matchers.dart';

Future<void> _tap(WidgetTester tester, Finder target) async {
  await tester.ensureVisible(target);
  await tester.pumpAndSettle();
  await tester.tap(target);
  await tester.pumpAndSettle();
}

Future<void> _settings(
  WidgetTester tester,
  int? active,
  Future<DesktopReply> Function(DesktopCommand) send,
) async {
  await tester.pumpWidget(
    MaterialApp(
      theme: buildFlintTheme(Brightness.dark),
      home: Scaffold(
        body: FlintSettings(
          settings: const DesktopSettings(
            providers: [],
            models: [],
            routing: RoleRouting(),
            leftWidth: 248,
            rightWidth: 300,
          ),
          dark: true,
          workspaces: const [
            Workspace(workspaceId: 1, name: '甲项目', rootPath: '/a'),
            Workspace(workspaceId: 7, name: '乙项目', rootPath: '/b'),
          ],
          activeWorkspaceId: active,
          onToggleTheme: () {},
          onSettingsUpdated: (_) {},
          onClose: () {},
          onCommand: (command) async {
            if (command is DesktopCommandGetWorkspaceRuntimeEnv) {
              return DesktopReplyWorkspaceRuntimeEnv(
                workspaceId: command.workspaceId,
                env: const WorkspaceRuntimeEnvNative(),
              );
            }
            return send(command);
          },
        ),
      ),
    ),
  );
  await tester.pumpAndSettle();
}

WorkspaceMemory _note(int id, String title, String content) => WorkspaceMemory(
  id: id,
  title: title,
  content: content,
  enabled: true,
  pinned: false,
  updatedAt: WireU64('123'),
);

Finder _field(String hint) => find.byWidgetPredicate(
  (widget) => widget is TextField && widget.decoration?.hintText == hint,
);

void main() {
  testWidgets('only the active workspace loads, edits and deletes notes', (
    tester,
  ) async {
    final sent = <DesktopCommand>[];
    final notes = <WorkspaceMemory>[];
    await _settings(tester, 7, (command) async {
      sent.add(command);
      switch (command) {
        case DesktopCommandListWorkspaceMemories(:final workspaceId):
          return DesktopReplyWorkspaceMemories(
            workspaceId: workspaceId,
            memories: [...notes],
          );
        case DesktopCommandUpsertWorkspaceMemory(
          :final id,
          :final workspaceId,
          :final memory,
        ):
          final note = WorkspaceMemory.fromJson({
            ...memory.toJson(),
            'id': id ?? 42,
            'updated_at': '456',
          });
          notes.removeWhere((item) => item.id == id);
          notes.add(note);
          return DesktopReplyWorkspaceMemorySaved(
            workspaceId: workspaceId,
            memory: note,
          );
        case DesktopCommandDeleteWorkspaceMemory(:final id):
          notes.removeWhere((item) => item.id == id);
          return const DesktopReplyAccepted();
        default:
          throw StateError('unexpected command');
      }
    });
    await tester.enterText(_field('搜索设置'), '记忆');
    await tester.pumpAndSettle();
    await _tap(tester, find.text('工作区设置'));
    expect(sent, isEmpty);
    await _tap(tester, find.text('项目记忆'));
    expect((sent.single as DesktopCommandListWorkspaceMemories).workspaceId, 7);
    expect(find.text('乙项目'), findsOneWidget);
    expect(find.text('暂无项目记忆'), findsOneWidget);
    await _tap(tester, find.text('添加记忆'));
    for (final box in tester.widgetList<DecoratedBox>(
      find.byType(DecoratedBox),
    )) {
      if (box.decoration case BoxDecoration(:final color, :final boxShadow)) {
        expect(boxShadow, anyOf(isNull, isEmpty));
        if (color != null) expect(color, isFlintSurface);
      }
    }
    for (final region in tester.widgetList<MouseRegion>(
      find.byType(MouseRegion),
    )) {
      expect(region.cursor, isDesktopCursor);
    }
    await _tap(tester, find.text('保存记忆'));
    expect(find.textContaining('请填写标题'), findsOneWidget);
    expect(sent, hasLength(1));
    await tester.enterText(_field('例如「构建步骤」'), '构建');
    await tester.enterText(_field('记录项目细节'), '离线验证');
    await _tap(tester, find.text('保存记忆'));
    final saves = sent.whereType<DesktopCommandUpsertWorkspaceMemory>();
    expect(saves.single.toJson(), {
      'type': 'UpsertWorkspaceMemory',
      'workspace_id': 7,
      'id': null,
      'memory': {
        'title': '构建',
        'content': '离线验证',
        'enabled': true,
        'pinned': false,
      },
    });
    await _tap(tester, find.byTooltip('编辑记忆'));
    expect(find.text('离线验证'), findsOneWidget);
    await tester.enterText(_field('记录项目细节'), '先运行测试');
    await _tap(tester, find.byType(FlintSwitch).first);
    await _tap(tester, find.byType(FlintSwitch).last);
    await _tap(tester, find.text('保存记忆'));
    expect(saves.last.id, 42);
    expect(saves.last.workspaceId, 7);
    expect(find.text('置顶 · 已停用 · 先运行测试'), findsOneWidget);
    await _tap(tester, find.byTooltip('删除记忆'));
    await _tap(tester, find.text('取消'));
    expect(sent.whereType<DesktopCommandDeleteWorkspaceMemory>(), isEmpty);
    await _tap(tester, find.byTooltip('删除记忆'));
    await _tap(tester, find.text('确认删除'));
    final deleted = sent
        .whereType<DesktopCommandDeleteWorkspaceMemory>()
        .single;
    expect((deleted.workspaceId, deleted.id), (7, 42));
    expect(find.text('暂无项目记忆'), findsOneWidget);
  });

  testWidgets(
    'rejection keeps the draft and a failed refresh never repeats a save',
    (tester) async {
      var saves = 0;
      var reads = 0;
      final note = _note(5, '步骤', '  保留缩进');
      await _settings(tester, 7, (command) async {
        if (command is DesktopCommandUpsertWorkspaceMemory) {
          if (++saves == 1) {
            throw const BackendErrorRejected(reason: '请移除敏感信息');
          }
          return DesktopReplyWorkspaceMemorySaved(workspaceId: 7, memory: note);
        }
        if (++reads == 2) throw StateError('offline');
        return DesktopReplyWorkspaceMemories(
          workspaceId: 7,
          memories: [if (saves == 2) note],
        );
      });
      await _tap(tester, find.text('工作区设置'));
      await _tap(tester, find.text('项目记忆'));
      await _tap(tester, find.text('添加记忆'));
      await tester.enterText(_field('例如「构建步骤」'), note.title);
      await tester.enterText(_field('记录项目细节'), note.content);
      await _tap(tester, find.text('保存记忆'));
      expect(find.text('请移除敏感信息'), findsOneWidget);
      expect(find.text(note.content), findsOneWidget);
      await _tap(tester, find.text('保存记忆'));
      expect(find.text('保存记忆'), findsNothing);
      await _tap(tester, find.text('重新读取'));
      expect((reads, saves), (3, 2));
      expect(find.text(note.title), findsOneWidget);
    },
  );

  testWidgets(
    'no implicit selection, stale replies or drafts across workspaces',
    (tester) async {
      final pending = Completer<DesktopReply>();
      final ids = <int>[];
      Future<DesktopReply> send(DesktopCommand command) async {
        final id = (command as DesktopCommandListWorkspaceMemories).workspaceId;
        ids.add(id);
        if (id == 1 && ids.length == 1) return pending.future;
        return DesktopReplyWorkspaceMemories(
          workspaceId: id,
          memories: const [],
        );
      }

      await _settings(tester, null, send);
      await _tap(tester, find.text('工作区设置'));
      await _tap(tester, find.text('项目记忆'));
      expect(ids, isEmpty);
      expect(find.text('尚未选择工作区'), findsOneWidget);
      await _settings(tester, 1, send);
      await _settings(tester, 7, send);
      pending.complete(
        DesktopReplyWorkspaceMemories(
          workspaceId: 1,
          memories: [_note(5, '旧标题', '旧内容')],
        ),
      );
      await tester.pumpAndSettle();
      expect(find.text('旧标题'), findsNothing);
      await _tap(tester, find.text('添加记忆'));
      await tester.enterText(_field('记录项目细节'), '未提交的项目内容');
      await _settings(tester, 1, send);
      expect(ids, [1, 7, 1]);
      expect(find.text('未提交的项目内容'), findsNothing);
      expect(find.text('保存记忆'), findsNothing);
    },
  );

  testWidgets(
    'wrong workspace fails closed and redacted entries are deletion-only',
    (tester) async {
      var reads = 0;
      int? deleted;
      await _settings(tester, 7, (command) async {
        if (command is DesktopCommandDeleteWorkspaceMemory) {
          deleted = command.id;
          return const DesktopReplyAccepted();
        }
        if (++reads == 1) {
          return DesktopReplyWorkspaceMemories(
            workspaceId: 1,
            memories: [_note(5, '其他项目', '不可见')],
          );
        }
        return DesktopReplyWorkspaceMemories(
          workspaceId: 7,
          memories: [if (deleted == null) _note(6, '[redacted]', '[redacted]')],
        );
      });
      await _tap(tester, find.text('工作区设置'));
      await _tap(tester, find.text('项目记忆'));
      expect(find.text('其他项目'), findsNothing);
      expect(find.text('添加记忆'), findsNothing);
      await _tap(tester, find.text('重新读取'));
      expect(find.text('内容已隐藏'), findsOneWidget);
      expect(find.byTooltip('编辑记忆'), findsNothing);
      await _tap(tester, find.byTooltip('删除记忆'));
      await _tap(tester, find.text('确认删除'));
      expect(deleted, 6);
    },
  );
}
