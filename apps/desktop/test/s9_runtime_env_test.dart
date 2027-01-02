import 'dart:async';

import 'package:flint/generated/protocol.dart';
import 'package:flint/ui/primitives.dart';
import 'package:flint/ui/runtime_env_panel.dart';
import 'package:flint/ui/settings.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

const _workspace = Workspace(
  workspaceId: 7,
  name: '示例工作区',
  rootPath: '/workspace/example',
);

Future<void> _pumpPanel(
  WidgetTester tester, {
  Workspace? workspace = _workspace,
  required Future<DesktopReply> Function(DesktopCommand) onCommand,
}) async {
  await tester.pumpWidget(
    MaterialApp(
      theme: buildFlintTheme(Brightness.light),
      home: Scaffold(
        body: RuntimeEnvPanel(workspace: workspace, onCommand: onCommand),
      ),
    ),
  );
  await tester.pumpAndSettle();
}

DesktopReply _envReply(WorkspaceRuntimeEnv env) =>
    DesktopReplyWorkspaceRuntimeEnv(
      workspaceId: _workspace.workspaceId,
      env: env,
    );

Finder _hint(String value) => find.byWidgetPredicate(
  (widget) => widget is TextField && widget.decoration?.hintText == value,
);

void main() {
  testWidgets('switches between native, WSL2 and Docker modes', (tester) async {
    await _pumpPanel(
      tester,
      onCommand: (command) async {
        expect(
          (command as DesktopCommandGetWorkspaceRuntimeEnv).workspaceId,
          7,
        );
        return _envReply(const WorkspaceRuntimeEnvNative());
      },
    );

    expect(find.text('本机环境'), findsOneWidget);
    await tester.tap(find.text('WSL2 发行版'));
    await tester.pumpAndSettle();
    expect(find.text('WSL2 发行版'), findsNWidgets(2));
    expect(_hint('例如 Ubuntu-24.04'), findsOneWidget);
    await tester.tap(find.text('Docker 容器'));
    await tester.pumpAndSettle();
    expect(_hint('例如 ubuntu:24.04'), findsOneWidget);
    await tester.tap(find.text('本机环境'));
    await tester.pumpAndSettle();
    expect(_hint('例如 ubuntu:24.04'), findsNothing);
  });

  testWidgets('rejects invalid WSL2 distro and Docker image locally', (
    tester,
  ) async {
    final commands = <DesktopCommand>[];
    await _pumpPanel(
      tester,
      onCommand: (command) async {
        commands.add(command);
        return _envReply(const WorkspaceRuntimeEnvNative());
      },
    );

    await tester.tap(find.text('WSL2 发行版'));
    await tester.pumpAndSettle();
    for (final input in ['bad/name', '-d', '..', ' Ubuntu', 'a' * 65]) {
      await tester.enterText(find.byType(TextField), input);
      await tester.tap(find.text('保存运行环境'));
      await tester.pumpAndSettle();
      expect(find.textContaining('发行版名只能包含'), findsOneWidget);
    }
    expect(commands.whereType<DesktopCommandSetWorkspaceRuntimeEnv>(), isEmpty);

    await tester.tap(find.text('Docker 容器'));
    await tester.pumpAndSettle();
    for (final input in [
      '--privileged',
      'a/-b',
      'a//b',
      'ubuntu ',
      'a' * 513,
    ]) {
      await tester.enterText(find.byType(TextField), input);
      await tester.tap(find.text('保存运行环境'));
      await tester.pumpAndSettle();
      expect(find.textContaining('合法的 Docker 镜像名'), findsOneWidget);
    }
    expect(commands.whereType<DesktopCommandSetWorkspaceRuntimeEnv>(), isEmpty);
  });

  testWidgets('saves and echoes the daemon-confirmed environment', (
    tester,
  ) async {
    WorkspaceRuntimeEnv? saved;
    await _pumpPanel(
      tester,
      onCommand: (command) async {
        if (command is DesktopCommandGetWorkspaceRuntimeEnv) {
          return _envReply(const WorkspaceRuntimeEnvNative());
        }
        if (command is DesktopCommandSetWorkspaceRuntimeEnv) {
          saved = command.env;
          return _envReply(command.env);
        }
        return _envReply(const WorkspaceRuntimeEnvNative());
      },
    );

    await tester.tap(find.text('Docker 容器'));
    await tester.pumpAndSettle();
    await tester.enterText(_hint('例如 ubuntu:24.04'), 'ubuntu:24.04');
    await tester.tap(find.text('保存运行环境'));
    await tester.pumpAndSettle();
    expect(saved, isA<WorkspaceRuntimeEnvDocker>());
    final docker = saved! as WorkspaceRuntimeEnvDocker;
    expect(docker.image, 'ubuntu:24.04');
    expect(docker.networkDisabled, isTrue);
    expect(docker.readOnlyRootfs, isFalse);
    expect(find.text('已保存「示例工作区」的运行环境'), findsOneWidget);
    await tester.tap(find.byType(FlintSwitch).first);
    await tester.pumpAndSettle();
    await tester.tap(find.byType(FlintSwitch).last);
    await tester.pumpAndSettle();
    await tester.tap(find.text('保存运行环境'));
    await tester.pumpAndSettle();
    final changed = saved! as WorkspaceRuntimeEnvDocker;
    expect(changed.networkDisabled, isFalse);
    expect(changed.readOnlyRootfs, isTrue);
  });

  testWidgets(
    'settings reads the active workspace and can reset WSL2 to native',
    (tester) async {
      final commands = <DesktopCommand>[];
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
                Workspace(workspaceId: 1, name: '其他', rootPath: '/other'),
                _workspace,
              ],
              activeWorkspaceId: 7,
              onToggleTheme: () {},
              onSettingsUpdated: (_) {},
              onClose: () {},
              onCommand: (command) async {
                commands.add(command);
                if (command is DesktopCommandSetWorkspaceRuntimeEnv) {
                  return _envReply(command.env);
                }
                return _envReply(
                  const WorkspaceRuntimeEnvWsl2(distro: 'Ubuntu'),
                );
              },
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      await tester.tap(find.text('工作区运行环境'));
      await tester.pumpAndSettle();
      expect(
        (commands.single as DesktopCommandGetWorkspaceRuntimeEnv).workspaceId,
        7,
      );
      expect(find.text('Ubuntu'), findsOneWidget);
      await tester.enterText(_hint('例如 Ubuntu-24.04'), 'Debian');
      await tester.tap(find.text('保存运行环境'));
      await tester.pumpAndSettle();
      expect(commands.last.toJson(), {
        'type': 'SetWorkspaceRuntimeEnv',
        'workspace_id': 7,
        'env': {'type': 'Wsl2', 'distro': 'Debian'},
      });
      await tester.tap(find.text('本机环境'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('保存运行环境'));
      await tester.pumpAndSettle();
      expect(
        (commands.last as DesktopCommandSetWorkspaceRuntimeEnv).env,
        isA<WorkspaceRuntimeEnvNative>(),
      );
    },
  );

  testWidgets(
    'empty workspace and failed load cannot overwrite the saved environment',
    (tester) async {
      var reads = 0;
      Future<DesktopReply> read(DesktopCommand command) async {
        expect(command, isA<DesktopCommandGetWorkspaceRuntimeEnv>());
        if (++reads == 1) throw const BackendErrorRejected(reason: '项目不存在');
        return _envReply(const WorkspaceRuntimeEnvWsl2(distro: 'Debian'));
      }

      await _pumpPanel(tester, workspace: null, onCommand: read);
      expect(find.text('尚未选择工作区'), findsOneWidget);
      expect(reads, 0);
      await _pumpPanel(tester, onCommand: read);
      expect(find.text('项目不存在'), findsOneWidget);
      expect(find.text('保存运行环境'), findsNothing);
      await tester.tap(find.text('重新读取'));
      await tester.pumpAndSettle();
      expect(find.text('Debian'), findsOneWidget);
    },
  );

  testWidgets('late save replies cannot change the next workspace', (
    tester,
  ) async {
    final pending = Completer<DesktopReply>();
    await _pumpPanel(
      tester,
      onCommand: (command) async {
        if (command is DesktopCommandSetWorkspaceRuntimeEnv) {
          return pending.future;
        }
        return _envReply(const WorkspaceRuntimeEnvWsl2(distro: 'Ubuntu'));
      },
    );
    await tester.tap(find.text('保存运行环境'));
    await tester.pumpAndSettle();
    expect(find.text('保存中…'), findsOneWidget);
    await _pumpPanel(
      tester,
      workspace: const Workspace(
        workspaceId: 8,
        name: '新项目',
        rootPath: '/other',
      ),
      onCommand: (_) async => const DesktopReplyWorkspaceRuntimeEnv(
        workspaceId: 8,
        env: WorkspaceRuntimeEnvNative(),
      ),
    );
    pending.complete(
      _envReply(const WorkspaceRuntimeEnvWsl2(distro: 'Ubuntu')),
    );
    await tester.pumpAndSettle();
    expect(find.text('新项目'), findsOneWidget);
    expect(find.textContaining('已保存'), findsNothing);
    await tester.tap(find.text('WSL2 发行版'));
    await tester.pumpAndSettle();
    expect(find.text('Ubuntu'), findsNothing);
  });

  testWidgets('mismatched replies never replace a workspace draft', (
    tester,
  ) async {
    var reads = 0;
    var writes = 0;
    await _pumpPanel(
      tester,
      onCommand: (command) async {
        if (command is DesktopCommandGetWorkspaceRuntimeEnv) {
          if (++reads == 2) {
            return _envReply(const WorkspaceRuntimeEnvWsl2(distro: 'Ubuntu'));
          }
        } else {
          writes++;
        }
        return const DesktopReplyWorkspaceRuntimeEnv(
          workspaceId: 8,
          env: WorkspaceRuntimeEnvWsl2(distro: 'Other'),
        );
      },
    );
    expect(find.text('重新读取'), findsOneWidget);
    expect(find.text('保存运行环境'), findsNothing);
    await tester.tap(find.text('重新读取'));
    await tester.pumpAndSettle();
    await tester.enterText(_hint('例如 Ubuntu-24.04'), 'Debian');
    await tester.tap(find.text('保存运行环境'));
    await tester.pumpAndSettle();
    expect(writes, 1);
    expect(find.text('Debian'), findsOneWidget);
    expect(find.text('Other'), findsNothing);
    expect(find.textContaining('已保存'), findsNothing);
    expect(find.textContaining('保存失败'), findsOneWidget);
    expect(find.textContaining('Daemon'), findsNothing);
  });

  testWidgets('all runtime modes use flat surfaces', (tester) async {
    await _pumpPanel(
      tester,
      onCommand: (command) async =>
          _envReply(const WorkspaceRuntimeEnvNative()),
    );
    for (final mode in ['本机环境', 'WSL2 发行版', 'Docker 容器']) {
      await tester.tap(find.text(mode));
      await tester.pumpAndSettle();
      final decorations = tester
          .widgetList<DecoratedBox>(find.byType(DecoratedBox))
          .map((box) => box.decoration)
          .whereType<BoxDecoration>();
      expect(decorations, isNotEmpty);
      for (final decoration in decorations) {
        expect(decoration.boxShadow, isNull);
        expect(decoration.gradient, isNull);
      }
    }
  });
}
