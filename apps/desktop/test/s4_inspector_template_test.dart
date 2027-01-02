import 'dart:convert';
import 'dart:io';

import 'package:flint/generated/protocol.dart';
import 'package:flint/ipc/history_pipe.dart';
import 'package:flint/ipc/session_feed.dart';
import 'package:flint/session_controller.dart';
import 'package:flint/ui/config_template.dart';
import 'package:flint/ui/inspector.dart';
import 'package:flint/ui/mcp_templates.dart';
import 'package:flint/ui/primitives.dart';
import 'package:flint/ui/settings.dart';
import 'package:flint/ui/tokens.dart';
import 'package:flint/ui/transcript.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart' hide StepState;

const _provider = ProviderConfig(
  id: 'local-only-id',
  name: '示例厂商',
  format: ByokFormat.openAiCompatible,
  baseUrl: 'https://models.example.org/v1',
  enabled: true,
);

const _model = ModelConfig(
  providerId: 'local-only-id',
  modelId: 'team/chat',
  displayName: 'Chat Pro',
  contextLimit: 64000,
  supportsReasoning: true,
  enabled: true,
  multiplier: '1.25',
  customPricing: true,
  inputPrice: '0.01',
  outputPrice: '1.9',
  cacheReadPrice: '0.005',
  cacheWritePrice: '0.04',
  inputTier: InputPriceTier(startsAt: 32000, inputPrice: '0.02'),
);

const _settings = DesktopSettings(
  providers: [_provider],
  models: [_model],
  routing: RoleRouting(
    executor: ModelRef(
      providerId: 'local-only-id',
      modelId: 'team/chat',
      reasoningEffort: ReasoningEffort.medium,
    ),
  ),
  shortcuts: [ShortcutBinding(action: 'private-setting', chord: 'Ctrl+E')],
  leftWidth: 220,
  rightWidth: 300,
);

const _empty = DesktopSettings(
  providers: [],
  models: [],
  routing: RoleRouting(),
  leftWidth: 220,
  rightWidth: 300,
);

const _configured = DesktopSettings(
  providers: [_provider],
  models: [],
  routing: RoleRouting(),
  leftWidth: 220,
  rightWidth: 300,
);

Widget _app(Widget child, {Brightness brightness = Brightness.light}) =>
    MaterialApp(
      theme: buildFlintTheme(brightness),
      home: Scaffold(body: child),
    );

class _Clipboard {
  _Clipboard(WidgetTester tester) {
    final messenger = tester.binding.defaultBinaryMessenger;
    messenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
      if (call.method == 'Clipboard.setData') {
        if (fail) throw PlatformException(code: 'unavailable');
        text = (call.arguments as Map)['text'] as String;
      }
      if (call.method == 'Clipboard.getData') return {'text': text};
      return null;
    });
    addTearDown(
      () => messenger.setMockMethodCallHandler(SystemChannels.platform, null),
    );
  }
  String text = '';
  bool fail = false;
}

void _flat(WidgetTester tester, Finder root) {
  final boxes = tester.widgetList<DecoratedBox>(
    find.descendant(of: root, matching: find.byType(DecoratedBox)),
  );
  final dialogs = tester.widgetList<Dialog>(
    find.descendant(of: root, matching: find.byType(Dialog)),
  );
  expect(boxes.isNotEmpty || dialogs.isNotEmpty, isTrue);
  for (final dialog in dialogs) {
    expect(dialog.elevation, 0);
  }
  for (final box in boxes) {
    if (box.decoration case final BoxDecoration d) {
      expect(d.boxShadow, isNull);
      expect(d.gradient, isNull);
    }
  }
}

SessionController _session({
  Future<DesktopReply> Function(DesktopCommand)? command,
}) {
  final session = SessionController(
    '测试',
    SessionFeed(HistoryPipe.desktop, SessionCursor(sessionId: 'session')),
    command: command,
  );
  addTearDown(session.dispose);
  session.synchronize(
    const HistoryPage(
      sessionId: 'session',
      turns: [
        HistoryTurn(
          number: 1,
          userText: '检查构建',
          assistantText: '',
          askState: AskState.streaming,
          taskId: 'task',
          turnId: 'turn',
          artifacts: [],
        ),
      ],
    ),
  );
  return session;
}

Future<void> _tap(WidgetTester tester, Finder target) async {
  await tester.tap(target);
  await tester.pumpAndSettle();
}

Future<void> _expandFailure(
  WidgetTester tester,
  String tool,
  String message,
) async {
  final session = _session();
  var sequence = 0;
  for (final event in [
    const PayloadTaskStateChanged(state: TaskState.running),
    PayloadToolStarted(callId: 'edit', tool: tool, detail: 'lib/main.dart'),
    PayloadToolCompleted(
      callId: 'edit',
      success: false,
      output: InlineText(message),
    ),
    const PayloadTaskStateChanged(state: TaskState.completed),
  ]) {
    session.accept(
      EventDelta(
        eventId: 'event-${++sequence}',
        sequence: WireU64('$sequence'),
        timestamp: WireU64('1000'),
        sessionId: 'session',
        taskId: 'task',
        turnId: 'turn',
        payload: event,
      ),
    );
  }
  await tester.pumpWidget(
    _app(FlintTranscript(session: session, bottomPadding: 0)),
  );
  await tester.pumpAndSettle();
  await _tap(tester, find.textContaining('用时'));
  await _tap(tester, find.text('已执行 1 项工具'));
  expect(find.byKey(const ValueKey('patch-diagnostic')), findsNothing);
  await _tap(tester, find.text('main.dart'));
}

void main() {
  testWidgets('MCP 预设只填充草稿，切换传输方式清掉旧字段并等待人工审批', (tester) async {
    await tester.binding.setSurfaceSize(const Size(1080, 880));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    final calls = <DesktopCommand>[];
    Future<DesktopReply> command(DesktopCommand cmd) async {
      calls.add(cmd);
      if (cmd is DesktopCommandMcpServers) {
        return const DesktopReplyMcpServers(servers: []);
      }
      if (cmd is DesktopCommandRegisterMcp) {
        return DesktopReplyMcpApproval(
          requestId: 'pending',
          server: cmd.server,
          digest: 'a' * 64,
          risk: '需要人工审阅',
          expiresAtMs: WireU64('10000'),
        );
      }
      return const DesktopReplyAccepted();
    }

    await tester.pumpWidget(
      _app(
        FlintSettings(
          settings: _settings,
          dark: false,
          onToggleTheme: () {},
          onClose: () {},
          onSettingsUpdated: (_) {},
          onCommand: command,
          reviewCommand: command,
        ),
      ),
    );
    await tester.pumpAndSettle();
    await _tap(tester, find.text('技能与 MCP'));
    await _tap(tester, find.text('MCP 服务'));
    await _tap(tester, find.text('预设模板'));
    _flat(tester, find.byType(Dialog));
    expect(find.byType(FlintMcpTemplatePicker), findsOneWidget);
    await _tap(tester, find.byTooltip('关闭模板'));
    expect(find.text('登记本地 MCP 服务'), findsNothing);
    final media = kFlintMcpTemplates.singleWhere((t) => t.id == 'media-batch');
    for (final template in [...kFlintMcpTemplates, media]) {
      await _tap(tester, find.text('预设模板'));
      await _tap(tester, find.text(template.category));
      await _tap(tester, find.text('填充到表单'));
      expect(find.text('登记本地 MCP 服务'), findsOneWidget);
      expect(find.text(template.id), findsOneWidget);
      expect(
        tester.widget<FlintSwitch>(find.byType(FlintSwitch)).value,
        template.suggestedReadOnly,
      );
      if (template.useSse) {
        expect(find.text(template.endpoint), findsOneWidget);
        expect(find.text('程序路径'), findsNothing);
      } else {
        expect(find.text(template.program), findsOneWidget);
        expect(find.text(template.args.join(' ')), findsOneWidget);
        expect(find.text('回环地址'), findsNothing);
      }
      expect(calls.whereType<DesktopCommandRegisterMcp>(), isEmpty);
    }
    await tester.enterText(
      find.widgetWithText(TextField, media.program),
      Platform.resolvedExecutable,
    );
    final submit = find.widgetWithText(FlintButton, '发起审批登记');
    final staleSubmit = tester.widget<FlintButton>(submit).onPressed!;
    await _tap(tester, submit);
    final request = calls.whereType<DesktopCommandRegisterMcp>().single;
    expect(request.server.id, media.id);
    expect(request.server.readOnly, isFalse);
    expect(request.server.endpoint, isNull);
    expect(calls.whereType<DesktopCommandResolveMcp>(), isEmpty);
    expect(find.text('待确认登记 · ${request.server.id}'), findsOneWidget);
    expect(submit, findsNothing);
    staleSubmit();
    await tester.pumpAndSettle();
    expect(calls.whereType<DesktopCommandRegisterMcp>(), hasLength(1));
    expect(calls.whereType<DesktopCommandResolveMcp>(), isEmpty);
    await _tap(tester, find.text('拒绝'));
    final decision = calls.whereType<DesktopCommandResolveMcp>().single;
    expect(decision.requestId, 'pending');
    expect(decision.approved, isFalse);
    expect(tester.widget<FlintButton>(submit).onPressed, isNotNull);
  });

  testWidgets('终端实时检索只影响显示，清空恢复且复制整个脱敏窗口', (tester) async {
    final clipboard = _Clipboard(tester);
    final field = ['access', '_to', 'ken'].join();
    final hidden = ['om', 'itted'].join();
    final log =
        'Build started\nERROR A\n$field=$hidden\nerror B\n[redacted sensitive output]\n';
    final session = _session(
      command: (command) async {
        expect(command, isA<DesktopCommandReadTerminal>());
        return DesktopReplyTerminalPage(
          text: log,
          next: WireU64('${utf8.encode(log).length}'),
          dropped: WireU64('0'),
          more: false,
        );
      },
    )..setCaughtUp(true);
    await tester.pumpWidget(
      _app(
        SizedBox(
          width: 260,
          child: FlintInspector(
            session: session,
            visible: true,
            tab: 3,
            onTabChanged: (_) {},
            onClose: () {},
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text('5 / 5 行'), findsOneWidget);
    expect(find.textContaining(hidden), findsNothing);
    final search = find.byType(TextField);
    await tester.enterText(search, 'eRRor');
    await tester.pump();
    expect(find.text('2 / 5 行'), findsOneWidget);
    expect(find.text('ERROR A'), findsOneWidget);
    expect(find.text('error B'), findsOneWidget);
    expect(find.text('Build started'), findsNothing);
    await _tap(tester, find.text('复制全部'));
    expect(
      clipboard.text,
      'Build started\nERROR A\n[redacted sensitive output]\nerror B\n[redacted sensitive output]',
    );
    expect(find.text('已复制'), findsOneWidget);
    await tester.pump(const Duration(seconds: 2));
    await tester.enterText(search, '[.*');
    await tester.pump();
    expect(find.text('0 / 5 行'), findsOneWidget);
    expect(find.text('没有匹配的日志行'), findsOneWidget);
    await _tap(tester, find.byTooltip('清空搜索'));
    expect(find.text('5 / 5 行'), findsOneWidget);
    expect(find.text('Build started'), findsOneWidget);
    _flat(tester, find.byType(FlintInspector));
    clipboard.fail = true;
    await _tap(tester, find.text('复制全部'));
    expect(find.text('复制失败'), findsOneWidget);
    await tester.pump(const Duration(seconds: 2));
  });

  testWidgets('apply_patch 展示原生补丁块、预期文本与定位范围，不补造实际文本', (tester) async {
    const error =
        'patch hunk #2: context mismatch at target line 5; expected first line "line 91"; expected here "before"; target lines 3-7 of 12 (read_lines start_line=3 max_lines=5)';
    await _expandFailure(tester, 'apply_patch', error);
    final panel = find.byKey(const ValueKey('patch-diagnostic'));
    expect(panel, findsOneWidget);
    expect(find.text('Hunk #2'), findsOneWidget);
    expect(find.text('第 5 行'), findsOneWidget);
    expect(find.text('第 91 行'), findsNothing);
    expect(find.text('"line 91"'), findsOneWidget);
    expect(find.text('第 3-7 行'), findsOneWidget);
    expect(find.text('"before"'), findsOneWidget);
    expect(find.text('实际'), findsNothing);
    expect(find.text(error), findsOneWidget);
    expect(
      tester.widget<Text>(find.text('第 5 行')).style!.fontFamily,
      FlintText.code.fontFamily,
    );
    _flat(tester, panel);
  });

  testWidgets('replace_in_file 区分预期替换次数与实际匹配行号', (tester) async {
    await _expandFailure(
      tester,
      'replace_in_file',
      'expected 1 replacements, found 4 matches on lines 4, 8-10',
    );
    expect(find.text('第 4, 8-10 行'), findsOneWidget);
    expect(find.text('1 次替换'), findsOneWidget);
    expect(find.text('4 处匹配'), findsOneWidget);
  });

  testWidgets('多行预期与实际差异保留原文，带加减号也不会误判为 diff', (tester) async {
    const error =
        'Line number: 42\nExpected: before\nActual: after\n-before\n+after';
    await _expandFailure(tester, 'replace_in_file', error);
    expect(find.text('第 42 行'), findsOneWidget);
    expect(find.text('before'), findsOneWidget);
    expect(find.text('after'), findsOneWidget);
    expect(find.text(error), findsOneWidget);
  });

  testWidgets('普通 patch 报错原文回退', (tester) async {
    const error = 'Unable to write file';
    await _expandFailure(tester, 'apply_patch', error);
    expect(find.byKey(const ValueKey('patch-diagnostic')), findsNothing);
    expect(find.text(error), findsOneWidget);
  });

  testWidgets('零匹配时文件总行数不作为错误行号', (tester) async {
    await _expandFailure(
      tester,
      'replace_in_file',
      'old_text not found (0 matches, expected 1, file has 75 lines).',
    );
    expect(find.text('1 次替换'), findsOneWidget);
    expect(find.text('0 处匹配'), findsOneWidget);
    expect(find.text('定位'), findsNothing);
  });

  testWidgets('JSON 诊断可读取行号和预期与实际值', (tester) async {
    await _expandFailure(
      tester,
      'apply_patch',
      jsonEncode({
        'line_number': 17,
        'hunk': 3,
        'expected': 'v1',
        'actual': 'v2',
      }),
    );
    expect(find.text('第 17 行'), findsOneWidget);
    expect(find.text('Hunk #3'), findsOneWidget);
    expect(find.text('"v1"'), findsOneWidget);
    expect(find.text('"v2"'), findsOneWidget);
  });

  group('无密钥配置模板', () {
    String export() => FlintConfigTemplate.exportJson(_settings);
    Map<String, dynamic> data() => jsonDecode(export()) as Map<String, dynamic>;

    test('白名单逐层导出，按名称引用路由，保留单价与阶梯', () {
      final root = data();
      expect(
        root.keys,
        unorderedEquals(['schema_version', 'providers', 'routing']),
      );
      final p = root['providers'].single as Map;
      expect(p.keys, unorderedEquals(['name', 'format', 'base_url', 'models']));
      final model = p['models'].single as Map;
      expect(
        model.keys,
        unorderedEquals([
          'model_id',
          'display_name',
          'context_limit',
          'input_price',
          'output_price',
          'cache_read_price',
          'cache_write_price',
          'input_tier',
          'multiplier',
        ]),
      );
      expect(model['input_tier'], {'starts_at': 32000, 'input_price': '0.02'});
      expect(root['routing'], {
        'executor': {'provider': _provider.name, 'model_id': _model.modelId},
      });
      for (final excluded in [
        ['api', '_key'].join(),
        ['to', 'ken'].join(),
        ['creden', 'tial'].join(),
        ['pass', 'word'].join(),
        _provider.id,
        'private-setting',
        'shortcuts',
        'enabled',
      ]) {
        expect(export().toLowerCase(), isNot(contains(excluded)));
      }
      final template = FlintConfigTemplate.parse(export());
      expect(template.providers.single.models.single.multiplier, '1.25');
      expect(template.preview(_settings).changes, isEmpty);
    });

    test('拒绝畸形、重复键、超限 UTF-8 和非法版本', () {
      for (final input in [
        '{',
        '[]',
        'null',
        '{}',
        '{"schema_version":1,${export().substring(1)}',
        'a' * (FlintConfigTemplate.maxBytes + 1),
        '中' * (FlintConfigTemplate.maxBytes ~/ 3 + 1),
        jsonEncode(data()..['schema_version'] = 2),
        jsonEncode(data()..['schema_version'] = 1.0),
      ]) {
        expect(() => FlintConfigTemplate.parse(input), throwsFormatException);
      }
      final json = export();
      expect(
        FlintConfigTemplate.parse(
          json.padRight(
            FlintConfigTemplate.maxBytes -
                utf8.encode(json).length +
                json.length,
          ),
        ).providers,
        hasLength(1),
      );
    });

    test('顶层、厂商、模型、阶梯和角色均拒绝夹带字段', () {
      final value = ['dis', 'allowed'].join();
      for (final key in [
        ['api', '_key'].join(),
        ['to', 'ken'].join(),
        ['creden', 'tial'].join(),
        ['local', '_path'].join(),
        ['ot', 'her'].join(),
      ]) {
        final root = data();
        final p = root['providers'].single as Map;
        final m = p['models'].single as Map;
        for (final node in <Map>[
          root,
          p,
          m,
          m['input_tier'],
          root['routing'],
          root['routing']['executor'],
        ]) {
          node[key] = value;
          expect(
            () => FlintConfigTemplate.parse(jsonEncode(root)),
            throwsFormatException,
          );
          node.remove(key);
        }
      }
    });

    test('拒绝非法协议、地址、路径、类型、费率、重复名称及失效路由', () {
      for (final change in <void Function(dynamic p, dynamic m, dynamic root)>[
        (p, m, root) => p['format'] = 'Unknown',
        (p, m, root) => p['name'] = r'C:\private\docs',
        (p, m, root) => m['model_id'] = '/home/sample',
        (p, m, root) => m['multiplier'] = '-2',
        (p, m, root) => m['display_name'] = ['api', '_ke', 'y', ' abc'].join(),
        (p, m, root) => m['input_price'] = '0.123456789',
        (p, m, root) => m['input_tier']['starts_at'] = 0,
        (p, m, root) => m['context_limit'] = '10',
        (p, m, root) => m['context_limit'] = 0,
        (p, m, root) => p['models'].add(m),
        (p, m, root) => root['providers'].add(p),
        (p, m, root) => root['routing']['executor']['model_id'] = 'missing',
      ]) {
        final root = data();
        final p = root['providers'].single;
        change(p, p['models'].single, root);
        expect(
          () => FlintConfigTemplate.parse(jsonEncode(root)),
          throwsFormatException,
        );
      }
      for (final url in [
        'file:///private/docs',
        'http://example.org',
        'https://',
        'https://:80',
        'https://example.org:70000',
        'https://example.org:0',
        'https://example.org/home/local',
        'https://example.org/%2E%2E',
        'https://example.org/v1?x=y',
        'https://example.org/#fragment',
        ['https://', 'user', ':', 'hidden', '@example.org'].join(),
      ]) {
        final root = data();
        root['providers'].single['base_url'] = url;
        expect(
          () => FlintConfigTemplate.parse(jsonEncode(root)),
          throwsFormatException,
        );
        final bad = DesktopSettings(
          providers: [
            ProviderConfig(
              id: _provider.id,
              name: _provider.name,
              format: _provider.format,
              baseUrl: url,
              enabled: true,
            ),
          ],
          models: [],
          routing: const RoleRouting(),
          leftWidth: 220,
          rightWidth: 300,
        );
        expect(
          () => FlintConfigTemplate.exportJson(bad),
          throwsFormatException,
        );
      }
    });

    test('厂商地址改变需单独配置，模型与路由不抢先写入', () {
      final root = data();
      root['providers'].single['base_url'] = 'http://127.0.0.1:8080/v1';
      final plan = FlintConfigTemplate.parse(jsonEncode(root))
          .preview(_configured);
      expect(plan.providersToConfigure.single.name, _provider.name);
      expect(plan.commands, isEmpty);
      expect(plan.changes.first, contains('更新厂商'));
      expect(plan.changes[1], contains('新增模型'));
    });

    test('模型更新按本机厂商 ID 匹配，保留本地选项和未指定路由', () {
      final root = data();
      root['providers'].single['models'].single['display_name'] = 'New Chat';
      root['routing'] = {};
      final plan = FlintConfigTemplate.parse(jsonEncode(root))
          .preview(_settings);
      expect(plan.changes.single, contains('更新模型'));
      final saved = (plan.commands.single as DesktopCommandSaveModel).model;
      expect(saved.displayName, 'New Chat');
      expect(saved.enabled, isTrue);
      expect(saved.supportsReasoning, isTrue);
    });

    testWidgets('对话框复制与预览，只在确认后交付已校验的导入计划', (tester) async {
      final clipboard = _Clipboard(tester);
      FlintTemplatePreview? result;
      await tester.pumpWidget(
        _app(
          Builder(
            builder: (context) => FlintButton(
              label: '打开',
              onPressed: () => showDialog<void>(
                context: context,
                builder: (_) => FlintConfigTemplateDialog(
                  settings: _configured,
                  onImport: (preview) => result = preview,
                ),
              ),
            ),
          ),
          brightness: Brightness.dark,
        ),
      );
      await _tap(tester, find.text('打开'));
      expect(find.text('1 个厂商 · 0 个模型 · 0 条路由'), findsOneWidget);
      await _tap(tester, find.text('复制模板'));
      expect(clipboard.text, FlintConfigTemplate.exportJson(_configured));
      clipboard.text = export();
      await _tap(tester, find.text('导入模板'));
      await _tap(tester, find.text('从剪贴板读取'));
      expect(find.textContaining('新增模型 · 示例厂商'), findsOneWidget);
      expect(find.textContaining('更新执行路由'), findsOneWidget);
      expect(find.text('去补填密钥'), findsNothing);
      expect(result, isNull);
      _flat(tester, find.byType(FlintConfigTemplateDialog));

      clipboard.text = '{';
      await _tap(tester, find.text('从剪贴板读取'));
      expect(find.textContaining('JSON 格式错误'), findsOneWidget);
      expect(find.textContaining('新增模型'), findsNothing);
      await _tap(tester, find.text('确认导入'));
      expect(result, isNull);
      clipboard.text = export();
      await _tap(tester, find.text('从剪贴板读取'));
      await _tap(tester, find.text('确认导入'));
      expect(find.byType(FlintConfigTemplateDialog), findsNothing);
      expect(result!.commands, hasLength(2));
      final model = (result!.commands.first as DesktopCommandSaveModel).model;
      expect(model.inputTier!.startsAt, 32000);
      expect(model.multiplier, '1.25');
      expect(
        (result!.commands.last as DesktopCommandSetRouting)
            .routing
            .executor!
            .modelId,
        'team/chat',
      );
    });

    for (final update in [false, true]) {
      testWidgets('页眉导入模板，预填${update ? '地址变更的' : '新增'}厂商并继续导入模型与路由', (
        tester,
      ) async {
        await tester.binding.setSurfaceSize(const Size(1100, 850));
        addTearDown(() => tester.binding.setSurfaceSize(null));
        final calls = <DesktopCommand>[];
        var current = update ? _configured : _empty;
        await tester.pumpWidget(
          _app(
            StatefulBuilder(
              builder: (context, rebuild) => FlintSettings(
                settings: current,
                dark: false,
                onToggleTheme: () {},
                onClose: () {},
                onSettingsUpdated: (value) => rebuild(() => current = value),
                onCommand: (command) async {
                  calls.add(command);
                  return DesktopReplySettings(
                    settings: DesktopSettings(
                      providers: command is DesktopCommandSaveProvider
                          ? [command.provider]
                          : current.providers,
                      models: command is DesktopCommandSaveModel
                          ? [command.model]
                          : current.models,
                      routing: command is DesktopCommandSetRouting
                          ? command.routing
                          : current.routing,
                      leftWidth: current.leftWidth,
                      rightWidth: current.rightWidth,
                    ),
                  );
                },
              ),
            ),
          ),
        );
        await tester.pumpAndSettle();
        final entry = find.text('导入 / 导出模板');
        expect(
          tester.getCenter(entry).dy,
          closeTo(tester.getCenter(find.text('添加厂商')).dy, 1),
        );
        await _tap(tester, entry);
        await _tap(tester, find.text('导入模板'));
        final field = find.descendant(
          of: find.byKey(const ValueKey('template-json')),
          matching: find.byType(TextField),
        );
        final root = data();
        const address = 'http://127.0.0.1:8080/v1';
        root['providers'].single['base_url'] = address;
        root['providers'].single['format'] = ByokFormat.anthropic.toJson();
        await tester.enterText(field, jsonEncode(root));
        await tester.pumpAndSettle();
        expect(
          find.textContaining(update ? '更新厂商 · 示例厂商' : '新增厂商 · 示例厂商'),
          findsOneWidget,
        );
        expect(find.textContaining('新增模型 · 示例厂商'), findsOneWidget);
        await _tap(tester, find.text('去补填密钥'));
        expect(find.byType(FlintConfigTemplateDialog), findsNothing);
        expect(calls, isEmpty);
        final fields = tester.widgetList<TextField>(find.byType(TextField));
        expect(fields.any((f) => f.controller?.text == _provider.name), isTrue);
        expect(fields.any((f) => f.controller?.text == address), isTrue);
        expect(find.text('Anthropic Messages'), findsOneWidget);
        final key = fields.singleWhere((f) => f.obscureText);
        expect(key.controller!.text, isEmpty);
        expect(key.focusNode!.hasFocus, isTrue);
        await _tap(tester, find.text('保存厂商'));
        expect(calls, isEmpty);
        expect(find.text('请先填写厂商密钥，再继续导入模板'), findsOneWidget);
        expect(find.textContaining('模板已就绪'), findsNothing);
        final input = UniqueKey().hashCode.toRadixString(36);
        await tester.enterText(
          find.byWidgetPredicate((w) => w is TextField && w.obscureText),
          input,
        );
        await _tap(tester, find.text('保存厂商'));
        final request = calls.single as DesktopCommandSaveProvider;
        expect(request.credential, input);
        expect(key.controller!.text, isEmpty);
        final provider = request.provider;
        expect(provider.id, update ? _provider.id : isNot(_provider.id));
        expect(provider.baseUrl, address);
        expect(provider.format, ByokFormat.anthropic);
        await _tap(tester, find.text('模板已就绪，点击继续导入模型与路由'));
        expect(calls, hasLength(3));
        expect(
          (calls[1] as DesktopCommandSaveModel).model.providerId,
          provider.id,
        );
        expect(
          (calls[2] as DesktopCommandSetRouting).routing.executor!.providerId,
          provider.id,
        );
        expect(find.text('已导入配置模板'), findsOneWidget);
        expect(find.textContaining('模板已就绪'), findsNothing);
      });
    }
  });
}
