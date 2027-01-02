import 'dart:async';
import 'dart:convert';

import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/session_feed.dart';
import 'package:flint/ui/prompt_snippets.dart';
import 'package:flint/ui/shell.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

class _Snippets extends PromptSnippetStore {
  @override
  Future<PromptSnippets> load() async => PromptSnippets.defaults;
}

const _workspace = Workspace(
  workspaceId: 7,
  name: 'Flint',
  alias: '工作台',
  rootPath: 'project',
);
const fixtureModel = ModelRef(providerId: 'local', modelId: 'one');

/// In-memory desktop protocol. No local daemon, files or network required.
class DesktopFixture {
  final commands = <DesktopCommand>[];
  String branch = 'feature/desktop';
  bool offline = false;
  bool ledgerUnavailable = false;
  Completer<DesktopReply>? pendingModel;

  Future<DesktopReply> command(DesktopCommand cmd) async {
    commands.add(cmd);
    if (offline) throw StateError('offline');
    if (cmd is DesktopCommandSessions) {
      return DesktopReplySessions(
        workspaces: const [_workspace],
        sessions: [
          for (final id in ['a', 'b'])
            ChatSession(
              sessionId: id,
              label: '会话 $id',
              workspaceId: 7,
              model: fixtureModel,
              after: WireU64('0'),
            ),
        ],
        settings: DesktopSettings(
          providers: const [
            ProviderConfig(
              id: 'local',
              name: '本地',
              enabled: true,
              format: ByokFormat.openAiCompatible,
              baseUrl: '',
            ),
          ],
          models: [
            for (final id in ['one', 'two'])
              ModelConfig(
                providerId: 'local',
                modelId: id,
                displayName: id,
                enabled: true,
                contextLimit: 64000,
                multiplier: '1',
              ),
          ],
          routing: const RoleRouting(executor: fixtureModel),
          leftWidth: 244,
          rightWidth: 344,
        ),
      );
    }
    if (cmd is DesktopCommandWorkspaceStatus) {
      return DesktopReplyWorkspaceStatus(branch: branch);
    }
    if (cmd is DesktopCommandSelectModel && pendingModel != null) {
      return pendingModel!.future;
    }
    if (cmd is DesktopCommandReadUsageTotals) {
      if (ledgerUnavailable) throw StateError('no ledger');
      final costs = UsageAmounts(
        unknownRequests: WireU64('0'),
        subtotals: [
          UsageAmount(
            currency: 'USD',
            amount: '0.037',
            confidence: Confidence.reported,
            requestCount: WireU64('2'),
          ),
        ],
      );
      return DesktopReplyUsageTotals(
        sessionId: cmd.sessionId,
        totals: SessionUsageTotals(
          requestCount: WireU64('2'),
          original: costs,
          display: costs,
        ),
      );
    }
    if (cmd is DesktopCommandExportSession) {
      return DesktopReplyExported(
        through: 1,
        content: jsonEncode({
          'session_id': cmd.sessionId,
          'title': '会话',
          'turns': [
            {'turn_no': 1, 'user': '问题', 'assistant': '回答'},
          ],
        }),
      );
    }
    return const DesktopReplyAccepted();
  }

  Future<void> mount(
    WidgetTester tester, {
    Brightness brightness = Brightness.light,
    Size size = const Size(1360, 820),
    double textScale = 1,
  }) async {
    await tester.binding.setSurfaceSize(size);
    addTearDown(() => tester.binding.setSurfaceSize(null));
    await tester.pumpWidget(
      MaterialApp(
        theme: buildFlintTheme(brightness),
        builder: (context, child) => MediaQuery(
          data: MediaQuery.of(context)
              .copyWith(textScaler: TextScaler.linear(textScale)),
          child: child!,
        ),
        home: FlintShell(
          dark: brightness == Brightness.dark,
          onToggleTheme: () {},
          snippetStore: _Snippets(),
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

  Future<void> select(WidgetTester tester, String id) async {
    await tester.tap(find.byKey(ValueKey('session-row-$id')));
    await tester.pumpAndSettle();
    expect(tester.takeException(), isNull);
  }
}
