import 'package:flint/generated/protocol.dart';
import 'package:flint/ui/composer.dart';
import 'package:flint/ui/settings.dart';
import 'package:flint/ui/shell.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

const engine = CliEngineProfile(
  id: 'first',
  name: 'Codex',
  kind: CliEngineKind.codex,
  program: 'codex',
  enabled: true,
);

DesktopSettings settings(List<CliEngineProfile> profiles, {bool byok = true}) =>
    DesktopSettings(
      cliEngines: profiles,
      providers: const [
        ProviderConfig(
          id: 'p',
          name: 'Local',
          baseUrl: '',
          enabled: true,
          format: ByokFormat.openAiCompatible,
        ),
      ],
      models: byok
          ? const [
              ModelConfig(
                providerId: 'p',
                modelId: 'one',
                displayName: 'One',
                multiplier: '1',
                enabled: true,
              ),
            ]
          : const [],
      routing: const RoleRouting(),
      leftWidth: 248,
      rightWidth: 320,
    );

Future<void> pump(WidgetTester tester, Widget child) async {
  await tester.binding.setSurfaceSize(const Size(1280, 900));
  addTearDown(() => tester.binding.setSurfaceSize(null));
  await tester.pumpWidget(
    MaterialApp(
      theme: buildFlintTheme(Brightness.light),
      home: Scaffold(body: child),
    ),
  );
  await tester.pumpAndSettle();
}

Future<void> tap(WidgetTester tester, Finder finder) async {
  await tester.ensureVisible(finder);
  await tester.tap(finder);
  await tester.pumpAndSettle();
}

void main() {
  testWidgets('探测和管理本地引擎，添加纯文本程序', (tester) async {
    var current = settings([]);
    final profiles = <String, CliEngineProfile>{};
    await pump(
      tester,
      StatefulBuilder(
        builder: (context, update) => FlintSettings(
          settings: current,
          dark: false,
          onToggleTheme: () {},
          onClose: () {},
          onSettingsUpdated: (next) => update(() => current = next),
          onCommand: (command) async {
            switch (command) {
              case DesktopCommandProbeCliEngines():
                return const DesktopReplyDetectedCliEngines(
                  engines: [
                    DetectedCliEngine(
                      kind: CliEngineKind.codex,
                      name: 'Codex',
                      programPath: 'bin/codex',
                      versionHint: '1.2.3',
                      available: true,
                    ),
                    DetectedCliEngine(
                      kind: CliEngineKind.claudeCode,
                      name: 'Claude Code',
                      available: false,
                    ),
                    DetectedCliEngine(
                      kind: CliEngineKind.antigravity,
                      name: 'Antigravity',
                      available: false,
                    ),
                  ],
                );
              case DesktopCommandSaveCliEngineProfile(:final profile):
                profiles[profile.id] = profile;
              case DesktopCommandRemoveCliEngineProfile(:final id):
                profiles.remove(id);
              default:
                throw StateError('unexpected command');
            }
            return DesktopReplySettings(
              settings: settings(profiles.values.toList()),
            );
          },
        ),
      ),
    );
    await tap(tester, find.text('本地 CLI 引擎'));
    expect(find.textContaining('Flint 不读取或存储账号凭证'), findsOneWidget);
    await tap(tester, find.text('探测本机 CLI'));
    expect(find.textContaining('bin/codex'), findsOneWidget);
    expect(find.textContaining('1.2.3'), findsOneWidget);
    expect(find.text('未检测到'), findsNWidgets(2));
    await tap(tester, find.byTooltip('添加 Codex'));
    expect(profiles.values.single.kind, CliEngineKind.codex);
    await tap(tester, find.text('停用'));
    expect(profiles.values.single.enabled, isFalse);
    await tap(tester, find.text('启用'));
    expect(profiles.values.single.enabled, isTrue);
    await tap(tester, find.byTooltip('删除 Codex'));
    expect(profiles, isEmpty);
    await tap(tester, find.text('添加自定义 CLI'));
    for (final entry in {
      'cli-name': 'Reader',
      'cli-program': 'bin/reader',
      'cli-args': '--plain  --read-only',
    }.entries) {
      final field = find.byKey(ValueKey(entry.key));
      await tester.ensureVisible(field);
      await tester.enterText(field, entry.value);
    }
    await tap(tester, find.text('保存引擎'));
    expect(profiles.values.single.args, ['--plain', '--read-only']);
    expect(profiles.values.single.kind, CliEngineKind.custom);
  });

  testWidgets('会话菜单分组，选择 CLI 后切回 BYOK', (tester) async {
    final calls = <DesktopCommand>[];
    await pump(
      tester,
      FlintShell(
        dark: false,
        onToggleTheme: () {},
        command: (cmd) async {
          calls.add(cmd);
          if (cmd is DesktopCommandSessions) {
            return DesktopReplySessions(
              settings: settings(const [
                engine,
                CliEngineProfile(
                  id: 'off',
                  name: 'Disabled',
                  kind: CliEngineKind.custom,
                  program: 'reader',
                  enabled: false,
                ),
              ]),
              sessions: [
                ChatSession(
                  sessionId: 'a',
                  label: '普通会话',
                  after: WireU64('0'),
                  model: const ModelRef(providerId: 'p', modelId: 'one'),
                ),
              ],
            );
          }
          return const DesktopReplyAccepted();
        },
      ),
    );
    await tap(tester, find.text('普通会话'));
    await tap(tester, find.text('One'));
    expect(find.text('API 模型'), findsOneWidget);
    expect(find.text('本地订阅 CLI'), findsOneWidget);
    expect(find.text('Disabled'), findsNothing);
    await tap(tester, find.text('Codex'));
    expect(
      calls.whereType<DesktopCommandSelectSessionCliEngine>().single.profileId,
      'first',
    );
    expect(
      tester.widget<FlintComposer>(find.byType(FlintComposer)).cliEngineId,
      'first',
    );
    await tap(tester, find.text('Codex'));
    await tap(tester, find.text('Local · One'));
    expect(
      calls.whereType<DesktopCommandSelectModel>().single.model?.modelId,
      'one',
    );
    expect(
      tester.widget<FlintComposer>(find.byType(FlintComposer)).useCli,
      isFalse,
    );
  });

  testWidgets('无 BYOK 配置时新会话先绑定 CLI 再发送', (tester) async {
    final calls = <DesktopCommand>[];
    await pump(
      tester,
      FlintShell(
        dark: false,
        onToggleTheme: () {},
        command: (cmd) async {
          calls.add(cmd);
          if (cmd is DesktopCommandSessions) {
            return DesktopReplySessions(
              settings: settings([engine], byok: false),
              sessions: const [],
            );
          }
          if (cmd is DesktopCommandCreate) {
            return DesktopReplyCreated(
              session: ChatSession(
                sessionId: 'new',
                label: '新会话',
                after: WireU64('0'),
              ),
            );
          }
          return const DesktopReplyAccepted();
        },
      ),
    );
    await tap(tester, find.text('选择引擎'));
    expect(find.text('配置 API 模型'), findsNothing);
    expect(find.text('管理模型与厂商…'), findsOneWidget);
    await tap(tester, find.text('Codex'));
    await tester.enterText(find.byType(TextField).last, '检查');
    await tester.pumpAndSettle();
    expect(
      tester.widget<FlintComposer>(find.byType(FlintComposer)).useCli,
      isTrue,
    );
    await tap(tester, find.byTooltip('发送 (Enter)'));
    final bound = calls
        .whereType<DesktopCommandSelectSessionCliEngine>()
        .single;
    final sent = calls.whereType<DesktopCommandSendCli>().single;
    expect(calls.indexOf(bound), lessThan(calls.indexOf(sent)));
    expect(
      (bound.sessionId, bound.profileId, sent.prompt),
      ('new', 'first', '检查'),
    );
    expect(calls.whereType<DesktopCommandSend>(), isEmpty);
  });
}
