import 'dart:convert';
import 'dart:io';
import 'dart:math' as math;

import 'package:flutter/foundation.dart' show ValueListenable;
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../generated/protocol.dart';
import '../session_controller.dart';
import 'primitives.dart';
import 'tokens.dart';

enum SessionExportFormat {
  markdown('Markdown', 'md'),
  plainText('纯文本', 'txt');

  const SessionExportFormat(this.label, this.extension);
  final String label;
  final String extension;

  /// Generate the entire basename locally. Titles may contain path separators.
  Future<String> save(Directory directory, String text) =>
      _saveChunks(directory, [text]);

  Future<String> _saveChunks(
    Directory directory,
    Iterable<String> chunks,
  ) async {
    final stamp = DateTime.now().toIso8601String().replaceAll(':', '-');
    final name = 'Flint-$stamp.$extension';
    final file = File.fromUri(directory.uri.resolve(name));
    await file.create(exclusive: true);
    try {
      final output = await file.open(mode: FileMode.write);
      try {
        for (final chunk in chunks) {
          await output.writeString(chunk);
        }
        await output.flush();
      } finally {
        await output.close();
      }
    } on Object {
      await file.delete();
      rethrow;
    }
    return name;
  }
}

typedef _Turn = ({
  int number,
  String user,
  String assistant,
  int tools,
  int diffs,
  int thoughts,
  int characters,
});

typedef _ExportGoal = ({
  String objective,
  GoalStatus status,
  List<({String text, bool done})> criteria,
});

/// Only the local service's redacted export supplies message text. Live
/// activity contributes counts only, never arguments, output or reasoning.
final class SessionExporter {
  SessionExporter._(this._title, this._goal, this._turns);

  final String _title;
  final _ExportGoal? _goal;
  final List<_Turn> _turns;
  bool get hasGoal => _goal != null;
  bool get hasThinking => _turns.any((t) => t.thoughts > 0);

  static Future<SessionExporter> load({
    required String sessionId,
    required Future<DesktopReply> Function(DesktopCommand) command,
    SessionController? session,
    bool Function()? cancelled,
  }) async {
    final turns = <_Turn>[];
    var title = '';
    _ExportGoal? goal;
    int? through;
    int? after;
    do {
      if (cancelled?.call() == true) throw StateError('Export cancelled');
      final page = await command(
        after == null
            ? DesktopCommandExportSession(
                sessionId: sessionId,
                format: ExportFormat.json,
              )
            : DesktopCommandContinueExport(
                sessionId: sessionId,
                format: ExportFormat.json,
                after: after,
                through: through!,
              ),
      );
      if (cancelled?.call() == true) throw StateError('Export cancelled');
      if (page is! DesktopReplyExported ||
          (through != null && page.through != through)) {
        throw const FormatException();
      }
      through = page.through;
      // Each response carries one turn. Close its JSON envelope temporarily
      // so large tool bodies can be discarded before fetching the next turn.
      final more = page.nextAfter != null;
      var chunk = page.content;
      if (after != null) {
        if (!chunk.startsWith(',')) throw const FormatException();
        chunk = '{"turns":[${chunk.substring(1)}';
      }
      final Object? data;
      try {
        data = jsonDecode(more ? '$chunk]}' : chunk);
      } on FormatException {
        // A decoder exception can include the raw page in its source.
        throw const FormatException();
      }
      if (data is! Map<String, dynamic> || data['turns'] is! List) {
        throw const FormatException();
      }
      if (after == null) {
        if (data['session_id'] != sessionId || data['title'] is! String) {
          throw const FormatException();
        }
        title = _clean(data['title'] as String).replaceAll('\n', ' ').trim();
        goal = _readGoal(data['goal']);
      }
      final rows = data['turns'] as List;
      if (through == 0 && rows.isEmpty && !more) break;
      final (number, user, assistant, artifacts) = switch (rows) {
        [
          {
            'turn_no': int n,
            'user': String u,
            'assistant': String a,
            'tools': List tools,
          },
        ] =>
          (n, u, a, tools),
        _ => throw const FormatException(),
      };
      if (number <= (after ?? 0) ||
          number > through ||
          (more
              ? page.nextAfter != number || number == through
              : number != through)) {
        throw const FormatException();
      }
      var diffs = 0;
      for (final artifact in artifacts) {
        if (artifact is! Map || artifact['kind'] is! String) {
          throw const FormatException();
        }
        if (artifact['kind'] == 'Diff') diffs++;
      }
      final index = session?.feed.cursor.sessionId == sessionId
          ? session?.indexOfTurn(number)
          : null;
      final live = index == null ? null : session!.activity(session[index]);
      var thoughts = 0;
      var characters = 0;
      if (live != null) {
        for (final stage in live.timeline) {
          if (stage.kind != WorkflowStageKind.thinking || stage.text.isEmpty) {
            continue;
          }
          thoughts++;
          characters += stage.text.toString().characters.length;
        }
      }
      turns.add((
        number: number,
        user: _body(user),
        assistant: _body(assistant),
        tools: math.max(artifacts.length - diffs, live?.tools.length ?? 0),
        diffs: diffs,
        thoughts: thoughts,
        characters: characters,
      ));
      after = page.nextAfter;
    } while (after != null);
    return SessionExporter._(title.isEmpty ? '未命名会话' : title, goal, turns);
  }

  // The export projection deliberately omits the editor's criterion IDs.
  static _ExportGoal? _readGoal(Object? value) {
    if (value == null) return null;
    if (value
        case {
          'objective': String objective,
          'status': String status,
          'criteria': List items,
        }
        when items.length <= 20) {
      return (
        objective: _goalText(objective),
        status: GoalStatus.fromJson(status),
        criteria: [
          for (final item in items)
            if (item case {'text': String text, 'done': bool done})
              (text: _goalText(text), done: done)
            else
              throw const FormatException(),
        ],
      );
    }
    throw const FormatException();
  }

  static final _internal = RegExp(
    r"Instance of '[^'\r\n]*'|"
    r'\b(?:AskState|TaskState|StepState|SessionStatus|WorkflowStageKind|ArtifactKind)(?:\.\w+)?\b|'
    r'\b(?:Payload[A-Z]\w*|Desktop(?:Reply|Command)\w*|BackendError\w*|History(?:Page|Turn|Artifact|Body\w*|Pipe|Query)|TurnActivity|WorkflowStage|Session(?:Controller|Cursor|Feed)|EventDelta|WireU64)\b|'
    r'\b(?:AwaitingPlanApproval|AwaitingApproval|AwaitingReview|FailedCheck|BudgetExceeded|TimedOut)\b|'
    r'\b(?:(?:cli_)?ask_(?:failed|timeout|interrupted)|checkout_mismatch|mcp_discovery_failed|mcp_call_unconfirmed|workspace_verification_failed|verification_repair_limit)\b|'
    r'''\b(?:ask_state|task_state|step_state)["']?[ \t]*[:=][ \t]*(["']?)[\w.-]+\1|'''
    r'''\b(?:error_code|status_code)["']?[ \t]*[:=][ \t]*(["']?)(?:unavailable|rejected|unsupported|cursor_expired)\b\2|'''
    r'\b[0-9a-fA-F]{64}\b',
  );
  static const _pathStart = r'(?:\b[a-z]:[\\/]|(?<!\w)/(?:users|home)/)';
  static final _privatePath = RegExp(
    '''(["'`])$_pathStart.*?\\1|$_pathStart[^\\s"'<>()`]+''',
    caseSensitive: false,
  );
  static final _controls = RegExp(
    r'[\x00-\x08\x0b-\x1f\x7f-\x9f\u200b\u202a-\u202e\u2066-\u2069]',
  );
  static final _newlines = RegExp(r'\r\n?|[\u0085\u2028\u2029]');
  static String _clean(String text) => text
      .replaceAll(_newlines, '\n')
      .replaceAll(_controls, '')
      .replaceAll(_internal, '（已隐藏）')
      .replaceAllMapped(_privatePath, (match) {
        final quote = match[1] ?? '';
        return '$quote（已隐藏路径）$quote';
      })
      .replaceAll('[redacted sensitive output]', '（敏感内容已隐藏）');

  static String _body(String text) {
    final cleaned = _clean(text);
    return cleaned.trim().isEmpty ? '' : cleaned;
  }

  static final _fence = RegExp(r'^ {0,3}(`{3,}|~{3,})(.*)$');
  static final _diagnostic = RegExp(
    r'''\b(?:status_code|error_code)["']?[ \t]*[:=][ \t]*(["']?)[\w.-]+\1''',
  );
  // Goal fields are literal single lines. Only the exporter may introduce a
  // heading, a checkbox, or a line break, even for a pasted multiline goal.
  static String _goalText(String text) {
    final line = _clean(
      text.replaceAll(RegExp(r'[\u061c\u200e\u200f\u2060\ufeff]'), ''),
    ).replaceAll(_diagnostic, '（已隐藏）').replaceAll(RegExp(r'\s+'), ' ').trim();
    return line.isEmpty ? '（已隐藏）' : line;
  }

  static final _markup = RegExp(
    r'[\\`*_\[\]<>~|&!$@:#]|(?<=www)\.',
    caseSensitive: false,
  );
  static Iterable<String> _goalLines(_ExportGoal goal, bool md) sync* {
    String literal(String text) => md
        ? text.replaceAllMapped(_markup, (m) => '&#${m[0]!.codeUnitAt(0)};')
        : text;
    yield '\n${md ? '## ' : ''}会话目标';
    final status = goal.status == GoalStatus.completed ? '已完成' : '进行中';
    yield '\n目标（$status）：${literal(goal.objective)}';
    if (goal.criteria.isEmpty) return;
    final done = goal.criteria.where((item) => item.done).length;
    yield '\n验收进度：$done / ${goal.criteria.length}';
    if (md) yield '';
    for (final item in goal.criteria) {
      yield '- [${item.done ? 'x' : ' '}] ${literal(item.text)}';
    }
  }

  static final _heading = RegExp(r'^ {0,3}(?:#{1,6}|>+)\s+');
  static final _bullet = RegExp(r'^(\s*)[-*+]\s+');
  static final _link = RegExp(r'!?\[([^\[\]]*)\]\(([^()]*)\)');
  static final _inlineCode = RegExp(r'(?<!`)`+[^`\n]+`+');
  static final _emphasis = RegExp(r'(\*\*|__|~~|\*)(?=\S)([^*_~]+)(?<!\s)\1');

  static String _markdown(String text) =>
      text.replaceAll('<', '&lt;').replaceAll('![', '&#33;[');

  static String _line(String text, bool markdown) {
    final line = markdown
        ? _markdown(text)
        : text
              .replaceFirst(_heading, '')
              .replaceFirstMapped(_bullet, (m) => '${m[1]}• ');
    return line.splitMapJoin(
      _inlineCode,
      onMatch: (m) => markdown ? m[0]! : m[0]!.replaceAll('`', ''),
      onNonMatch: (s) {
        final clean = s.replaceAll(_diagnostic, '（已隐藏）');
        return markdown
            ? clean
            : clean
                  .replaceAllMapped(_link, (m) => '${m[1]}（${m[2]}）')
                  .replaceAllMapped(_emphasis, (m) => m[2]!);
      },
    );
  }

  static Iterable<String> _message(String text, bool markdown) sync* {
    String? fence;
    for (final line in LineSplitter.split(text)) {
      final match = _fence.firstMatch(line);
      if (fence != null) {
        if (match != null &&
            match[1]!.startsWith(fence) &&
            match[2]!.trim().isEmpty) {
          if (markdown) yield fence;
          fence = null;
        } else {
          yield line;
        }
      } else if (match != null &&
          (match[1]!.startsWith('~') || !match[2]!.contains('`'))) {
        // CommonMark disallows backticks in a backtick fence's info string.
        // Emit at column zero so a preceding list cannot absorb the opener.
        fence = match[1]!;
        if (markdown) yield '$fence${_markdown(match[2]!)}';
      } else {
        yield _line(line, markdown);
      }
    }
    if (text.endsWith('\n')) yield '';
    if (markdown && fence != null) yield fence;
  }

  String format({
    SessionExportFormat format = SessionExportFormat.markdown,
    bool includeGoal = true,
    bool includeTools = false,
    bool includeThinking = false,
  }) => _chunks(format, includeGoal, includeTools, includeThinking).join();

  Future<String> save(
    Directory directory, {
    SessionExportFormat format = SessionExportFormat.markdown,
    bool includeGoal = true,
    bool includeTools = false,
    bool includeThinking = false,
  }) => format._saveChunks(
    directory,
    _chunks(format, includeGoal, includeTools, includeThinking),
  );

  // Bound temporary buffers by a batch of complete lines (or one long line).
  // Only clipboard export needs the complete formatted string in memory.
  Iterable<String> _chunks(
    SessionExportFormat format,
    bool goal,
    bool tools,
    bool thinking,
  ) sync* {
    final buffer = StringBuffer();
    for (final line in _lines(format, goal, tools, thinking)) {
      buffer.writeln(line);
      if (buffer.length >= 64 * 1024) {
        yield buffer.toString();
        buffer.clear();
      }
    }
    if (buffer.isNotEmpty) yield buffer.toString();
  }

  Iterable<String> _lines(
    SessionExportFormat format,
    bool includeGoal,
    bool includeTools,
    bool includeThinking,
  ) sync* {
    final md = format == SessionExportFormat.markdown;
    final title = _line(_title, md);
    yield '${md ? '# ' : ''}${title.trim().isEmpty ? '未命名会话' : title}';
    if (_goal case final goal? when includeGoal) yield* _goalLines(goal, md);
    Iterable<String> section(String role, String body) sync* {
      if (body.isEmpty) return;
      yield md ? '\n### $role\n' : '\n$role：';
      yield* _message(body, md);
    }

    for (final turn in _turns) {
      final tools = includeTools && turn.tools + turn.diffs > 0;
      final thinking = includeThinking && turn.thoughts > 0;
      if (turn.user.isEmpty && turn.assistant.isEmpty && !tools && !thinking) {
        continue;
      }
      yield '\n${md ? '## ' : ''}第 ${turn.number} 轮';
      yield* section('用户', turn.user);
      if (thinking) {
        yield '\n思考过程摘要：${turn.thoughts} 次思考，共 ${turn.characters} 个字符';
      }
      if (tools) {
        final summary = [
          if (turn.tools > 0) '调用工具 ${turn.tools} 次',
          if (turn.diffs > 0) '记录文件变更 ${turn.diffs} 项',
        ].join('，');
        yield md
            ? '\n<details>\n<summary>工具活动摘要</summary>\n\n$summary\n\n</details>'
            : '\n工具活动摘要：$summary';
      }
      yield* section('助手', turn.assistant);
    }
  }
}

Future<void> showSessionExportDialog({
  required BuildContext context,
  required String sessionId,
  required Future<DesktopReply> Function(DesktopCommand) command,
  required Future<String?> Function() pickDirectory,
  SessionController? session,
  ValueListenable<ChatSession?>? activeSession,
}) async {
  // The sidebar may export an inactive session. Only a change from the
  // original selection invalidates the dialog, not a metadata refresh.
  final initialId = activeSession?.value?.sessionId;
  late final RawDialogRoute<void> route;
  route = RawDialogRoute<void>(
    barrierDismissible: true,
    barrierLabel: '关闭导出窗口',
    barrierColor: Colors.black.withValues(alpha: 0.32),
    transitionDuration: MediaQuery.disableAnimationsOf(context)
        ? Duration.zero
        : FlintMotion.fast,
    pageBuilder: (_, _, _) => _ExportDialog(
      sessionId: sessionId,
      command: command,
      session: session,
      pickDirectory: pickDirectory,
      isActive: () => context.mounted && route.isActive,
    ),
  );
  void selectionChanged() {
    if (route.isActive && activeSession?.value?.sessionId != initialId) {
      route.navigator!.removeRoute(route);
    }
  }

  activeSession?.addListener(selectionChanged);
  try {
    await Navigator.of(context, rootNavigator: true).push(route);
  } finally {
    activeSession?.removeListener(selectionChanged);
  }
}

class _ExportDialog extends StatefulWidget {
  const _ExportDialog({
    required this.sessionId,
    required this.command,
    required this.session,
    required this.pickDirectory,
    required this.isActive,
  });

  final String sessionId;
  final Future<DesktopReply> Function(DesktopCommand) command;
  final SessionController? session;
  final Future<String?> Function() pickDirectory;
  final bool Function() isActive;

  @override
  State<_ExportDialog> createState() => _ExportDialogState();
}

class _ExportDialogState extends State<_ExportDialog> {
  SessionExporter? _exporter;
  SessionExportFormat _format = SessionExportFormat.markdown;
  bool _goal = true;
  bool _tools = false;
  bool _thinking = false;
  bool _busy = false;
  String? _feedback;
  String _preview = '';
  int _length = 0;
  bool get _active => mounted && widget.isActive();

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    if (_busy || !_active) return;
    _busy = true;
    if (_feedback != null) setState(() => _feedback = null);
    try {
      final exporter = await SessionExporter.load(
        sessionId: widget.sessionId,
        command: widget.command,
        session: widget.session,
        cancelled: () => !_active,
      );
      if (_active) _update(() => _exporter = exporter);
    } on Object {
      if (_active) setState(() => _feedback = '无法读取会话。请确认连接正常，并在会话结束后重试。');
    } finally {
      _busy = false;
    }
  }

  void _update(VoidCallback change) {
    setState(() {
      change();
      _feedback = null;
      final preview = StringBuffer();
      var length = 0;
      var shown = 0;
      for (final chunk in _exporter!._chunks(
        _format,
        _goal,
        _tools,
        _thinking,
      )) {
        // Every chunk ends in LF, so a grapheme never straddles two chunks.
        final characters = chunk.characters;
        if (length == shown && shown < 480) {
          for (final character in characters.take(480 - shown)) {
            // A single combining sequence can itself be megabytes long.
            if (preview.length + character.length > 4096) break;
            preview.write(character);
            shown++;
          }
        }
        length += characters.length;
      }
      _length = length;
      _preview = shown < length ? '$preview…' : preview.toString();
    });
  }

  Future<void> _export({required bool save}) async {
    if (_busy || !_active) return;
    setState(() {
      _busy = true;
      _feedback = null;
    });
    final format = _format;
    final goal = _goal;
    final tools = _tools;
    final thinking = _thinking;
    bool unchanged() =>
        _format == format &&
        _goal == goal &&
        _tools == tools &&
        _thinking == thinking;
    final exporter = _exporter!;
    String? result;
    try {
      if (save) {
        final directory = await widget.pickDirectory();
        if (!_active ||
            !unchanged() ||
            directory == null ||
            directory.trim().isEmpty) {
          return;
        }
        final name = await exporter.save(
          Directory(directory),
          format: format,
          includeGoal: goal,
          includeTools: tools,
          includeThinking: thinking,
        );
        result = '已保存为 $name';
      } else {
        final text = exporter.format(
          format: format,
          includeGoal: goal,
          includeTools: tools,
          includeThinking: thinking,
        );
        await Clipboard.setData(ClipboardData(text: text));
        result = format == SessionExportFormat.markdown
            ? '已复制 Markdown'
            : '已复制纯文本';
      }
    } on Object {
      result = save ? '保存失败，请换一个文件夹重试。' : '复制失败，请稍后重试。';
    } finally {
      if (_active) {
        setState(() {
          _busy = false;
          if (unchanged()) _feedback = result;
        });
      }
    }
  }

  Widget _option(String label, bool value, VoidCallback toggle) {
    return MergeSemantics(
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        excludeFromSemantics: true,
        onTap: toggle,
        child: Row(
          spacing: 10,
          children: [
            Expanded(
              child: Text(
                label,
                style: FlintText.style(color: FlintPalette.of(context).fg),
              ),
            ),
            FlintSwitch(value: value, onChanged: toggle),
          ],
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final exporter = _exporter;
    return Center(
      child: Padding(
        padding: const EdgeInsets.all(16),
        child: Material(
          color: p.popover,
          shape: RoundedRectangleBorder(
            borderRadius: BorderRadius.circular(16),
            side: BorderSide(color: p.divider),
          ),
          child: SizedBox(
            width: 488,
            child: SingleChildScrollView(
              padding: const EdgeInsets.all(20),
              child: Column(
                mainAxisSize: MainAxisSize.min,
                crossAxisAlignment: CrossAxisAlignment.stretch,
                spacing: 14,
                children: [
                  Row(
                    children: [
                      Expanded(
                        child: Semantics(
                          header: true,
                          child: Text(
                            '导出会话',
                            style: FlintText.style(
                              size: 17,
                              weight: FontWeight.w600,
                              color: p.fg,
                            ),
                          ),
                        ),
                      ),
                      FlintButton(
                        icon: FlintGlyph.close,
                        tooltip: '关闭导出窗口',
                        size: FlintButtonSize.toolbar,
                        onPressed: () {
                          if (_active) Navigator.of(context).pop();
                        },
                      ),
                    ],
                  ),
                  if (exporter == null && _feedback == null)
                    Text('正在读取会话…', style: FlintText.style(color: p.muted)),
                  if (exporter != null) ...[
                    FlintPillTabs(
                      labels: [
                        for (final f in SessionExportFormat.values) f.label,
                      ],
                      index: _format.index,
                      onChanged: (i) => _update(
                        () => _format = SessionExportFormat.values[i],
                      ),
                    ),
                    if (exporter.hasGoal)
                      _option(
                        '包含会话目标与验收进度',
                        _goal,
                        () => _update(() => _goal = !_goal),
                      ),
                    _option(
                      '包含工具活动摘要',
                      _tools,
                      () => _update(() => _tools = !_tools),
                    ),
                    _option(
                      '包含思考过程摘要',
                      _thinking,
                      () => _update(() => _thinking = !_thinking),
                    ),
                    if (_thinking)
                      Text(
                        exporter.hasThinking
                            ? '仅统计已加载的思考次数和字数。'
                            : '当前没有可统计的思考记录。',
                        style: FlintText.style(size: 13, color: p.muted),
                      ),
                    DecoratedBox(
                      decoration: BoxDecoration(
                        color: p.surface,
                        borderRadius: BorderRadius.circular(10),
                      ),
                      child: Padding(
                        padding: const EdgeInsets.all(12),
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.stretch,
                          spacing: 8,
                          children: [
                            Text(
                              '内容预览 · 共 $_length 个字符',
                              style: FlintText.style(size: 12, color: p.muted),
                            ),
                            Text(
                              _preview,
                              key: const ValueKey('session-export-preview'),
                              maxLines: 7,
                              overflow: TextOverflow.ellipsis,
                              style: FlintText.style(
                                size: 13,
                                color: p.fg,
                                height: 1.45,
                              ),
                            ),
                          ],
                        ),
                      ),
                    ),
                  ],
                  if (_feedback case final message?)
                    Semantics(
                      liveRegion: true,
                      child: Text(
                        message,
                        style: FlintText.style(size: 13, color: p.fg),
                      ),
                    ),
                  Wrap(
                    alignment: WrapAlignment.end,
                    spacing: 8,
                    runSpacing: 8,
                    children: [
                      if (exporter != null) ...[
                        FlintButton(
                          label: '保存到文件夹',
                          icon: FlintGlyph.download,
                          tooltip: '选择文件夹并保存为 .${_format.extension} 文件',
                          tonal: true,
                          size: FlintButtonSize.regular,
                          onPressed: _busy ? null : () => _export(save: true),
                        ),
                        FlintButton(
                          label: '复制到剪贴板',
                          icon: FlintGlyph.copy,
                          primary: true,
                          size: FlintButtonSize.regular,
                          onPressed: _busy ? null : () => _export(save: false),
                        ),
                      ] else if (_feedback != null)
                        FlintButton(
                          label: '重试',
                          size: FlintButtonSize.regular,
                          tonal: true,
                          onPressed: _load,
                        ),
                    ],
                  ),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }
}
