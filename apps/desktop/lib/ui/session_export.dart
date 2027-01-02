import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:isolate';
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
  plainText('纯文本', 'txt'),
  json('JSON', 'json');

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

typedef _Options = ({
  SessionExportFormat format,
  bool goal,
  bool tools,
  bool thinking,
});

typedef _Preview = ({String text, int characters, int lines, bool truncated});

// Small conversations can update in the same frame. For larger exports,
// keep decoding, redaction, formatting and grapheme counting off the UI thread.
const _inlineLimit = 24 * 1024;

Future<T> _process<T>(bool background, FutureOr<T> Function() work) =>
    background ? Isolate.run(work) : Future.sync(work);

/// Only the local service's redacted export supplies message text. Live
/// activity contributes counts only, never arguments, output or reasoning.
final class SessionExporter {
  SessionExporter._(this._title, this._goal, this._turns, this._large);

  final String _title;
  final _ExportGoal? _goal;
  final List<_Turn> _turns;
  final bool _large;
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
    var size = 0;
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
      final parsed = await _parsePage(page, sessionId, after);
      if (cancelled?.call() == true) throw StateError('Export cancelled');
      if (after == null) {
        title = parsed.title;
        goal = parsed.goal;
      }
      size += page.content.length;
      final turn = parsed.turn;
      if (turn == null) break;
      final number = turn.number;
      final index = session?.feed.cursor.sessionId == sessionId
          ? session?.indexOfTurn(number)
          : null;
      final live = index == null ? null : session!.activity(session[index]);
      // Snapshot before any asynchronous count. Live stages may change as
      // the user navigates or new events arrive.
      final tools = math.max(turn.tools, live?.tools.length ?? 0);
      final thoughts = [
        if (live != null)
          for (final stage in live.timeline)
            if (stage.kind == WorkflowStageKind.thinking &&
                stage.text.isNotEmpty)
              stage.text.toString(),
      ];
      final characters = thoughts.isEmpty
          ? 0
          : await _countCharacters(thoughts);
      if (cancelled?.call() == true) throw StateError('Export cancelled');
      turns.add((
        number: number,
        user: turn.user,
        assistant: turn.assistant,
        tools: tools,
        diffs: turn.diffs,
        thoughts: thoughts.length,
        characters: characters,
      ));
      after = page.nextAfter;
    } while (after != null);
    return SessionExporter._(
      title.isEmpty ? '未命名会话' : title,
      goal,
      turns,
      size > _inlineLimit,
    );
  }

  static Future<int> _countCharacters(List<String> texts) => _process(
    texts.fold<int>(0, (n, text) => n + text.length) > _inlineLimit,
    () => texts.fold<int>(0, (n, text) => n + text.characters.length),
  );

  // Decode just one turn at a time. No controller, widget or raw tool body
  // needs to travel back with the redacted fields.
  static Future<({String title, _ExportGoal? goal, _Turn? turn})> _parsePage(
    DesktopReplyExported page,
    String sessionId,
    int? after,
  ) => _process(page.content.length > _inlineLimit, () {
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
      // Decoder exceptions can include the raw page in their source.
      throw const FormatException();
    }
    if (data is! Map<String, dynamic> || data['turns'] is! List) {
      throw const FormatException();
    }
    var title = '';
    _ExportGoal? goal;
    if (after == null) {
      if (data['session_id'] != sessionId || data['title'] is! String) {
        throw const FormatException();
      }
      title = _clean(data['title'] as String).replaceAll('\n', ' ').trim();
      goal = _readGoal(data['goal']);
    }
    final rows = data['turns'] as List;
    if (page.through == 0 && rows.isEmpty && !more) {
      return (title: title, goal: goal, turn: null);
    }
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
        number > page.through ||
        (more
            ? page.nextAfter != number || number == page.through
            : number != page.through)) {
      throw const FormatException();
    }
    var diffs = 0;
    for (final artifact in artifacts) {
      if (artifact is! Map || artifact['kind'] is! String) {
        throw const FormatException();
      }
      if (artifact['kind'] == 'Diff') diffs++;
    }
    return (
      title: title,
      goal: goal,
      turn: (
        number: number,
        user: _body(user),
        assistant: _body(assistant),
        tools: artifacts.length - diffs,
        diffs: diffs,
        thoughts: 0,
        characters: 0,
      ),
    );
  });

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
  static const _pathStart =
      r'(?:\b[a-z]:[\\/]|(?<!\w)/(?:users|home)/|(?<!\w)~[\\/]|'
      r'(?<![\w\\])\\\\[^\\/\s]+[\\/])';
  static final _privatePath = RegExp(
    '''(["'`])$_pathStart.*?\\1|$_pathStart[^\\s"'<>()`]+''',
    caseSensitive: false,
  );
  static final _controls = RegExp(
    r'[\x00-\x08\x0b-\x1f\x7f-\x9f\u061c\u200b\u200e\u200f'
    r'\u202a-\u202e\u2060\u2066-\u2069\ufeff]',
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
    final line = _clean(text)
        .replaceAll(_diagnostic, '（已隐藏）')
        .replaceAll(RegExp(r'\s+'), ' ')
        .trim();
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

  static String _line(String text, SessionExportFormat format) {
    final plain = format == SessionExportFormat.plainText;
    final line = switch (format) {
      SessionExportFormat.markdown => _markdown(text),
      SessionExportFormat.json => text,
      SessionExportFormat.plainText =>
        text
            .replaceFirst(_heading, '')
            .replaceFirstMapped(_bullet, (m) => '${m[1]}• '),
    };
    return line.splitMapJoin(
      _inlineCode,
      onMatch: (m) => plain ? m[0]!.replaceAll('`', '') : m[0]!,
      onNonMatch: (s) {
        final clean = s.replaceAll(_diagnostic, '（已隐藏）');
        return plain
            ? clean
                  .replaceAllMapped(_link, (m) => '${m[1]}（${m[2]}）')
                  .replaceAllMapped(_emphasis, (m) => m[2]!)
            : clean;
      },
    );
  }

  static Iterable<String> _message(
    String text,
    SessionExportFormat format,
  ) sync* {
    final markdown = format == SessionExportFormat.markdown;
    String? fence;
    for (final line in LineSplitter.split(text)) {
      final match = _fence.firstMatch(line);
      if (fence != null) {
        if (match != null &&
            match[1]!.startsWith(fence) &&
            match[2]!.trim().isEmpty) {
          if (markdown) yield fence;
          if (format == SessionExportFormat.json) yield line;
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
        if (format == SessionExportFormat.json) yield line;
      } else {
        yield _line(line, format);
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
  }) => _chunks((
    format: format,
    goal: includeGoal,
    tools: includeTools,
    thinking: includeThinking,
  )).join();

  Future<String> save(
    Directory directory, {
    SessionExportFormat format = SessionExportFormat.markdown,
    bool includeGoal = true,
    bool includeTools = false,
    bool includeThinking = false,
  }) => _save(directory, (
    format: format,
    goal: includeGoal,
    tools: includeTools,
    thinking: includeThinking,
  ));

  Future<String> _save(Directory directory, _Options options) => _process(
    _large,
    () => options.format._saveChunks(directory, _chunks(options)),
  );

  Future<String> _clipboardText(_Options options) =>
      _process(_large, () => _chunks(options).join());

  Future<_Preview> _preview(_Options options) => _process(_large, () {
    const maxUnits = 4096;
    const maxLines = 120;
    final preview = StringBuffer();
    var characters = 0;
    var lines = 0;
    var shown = 0;
    var visibleLines = 0;
    for (final chunk in _chunks(options)) {
      // Chunks end in LF. Graphemes and logical lines never span two chunks.
      final glyphs = chunk.characters;
      if (shown == characters && visibleLines < maxLines) {
        for (final glyph in glyphs) {
          // One combining sequence may itself be several megabytes.
          if (preview.length + glyph.length > maxUnits) break;
          preview.write(glyph);
          shown++;
          if (glyph == '\n' && ++visibleLines == maxLines) break;
        }
      }
      characters += glyphs.length;
      lines += '\n'.allMatches(chunk).length;
    }
    final truncated = shown < characters;
    return (
      text: truncated ? '$preview…' : preview.toString(),
      characters: characters,
      lines: lines,
      truncated: truncated,
    );
  });

  // Bound temporary buffers by a batch of complete lines (or one long line).
  // Only clipboard export needs the complete formatted string in memory.
  Iterable<String> _chunks(_Options options) sync* {
    final buffer = StringBuffer();
    for (final line in _lines(options)) {
      buffer.writeln(line);
      if (buffer.length >= 64 * 1024) {
        yield buffer.toString();
        buffer.clear();
      }
    }
    if (buffer.isNotEmpty) yield buffer.toString();
  }

  Iterable<_Turn> _included(_Options options) => _turns.where(
    (turn) =>
        turn.user.isNotEmpty ||
        turn.assistant.isNotEmpty ||
        (options.tools && turn.tools + turn.diffs > 0) ||
        (options.thinking && turn.thoughts > 0),
  );

  // Explicit field allowlist. Never serialize the service reply or live state.
  // Encode one turn at a time so a file export can still stream to disk.
  Iterable<String> _jsonLines(_Options options) sync* {
    const encoder = JsonEncoder.withIndent('  ');
    String indent(Object value, String spaces) =>
        encoder.convert(value).replaceAll('\n', '\n$spaces');
    yield '{';
    yield '  "title": ${jsonEncode(_line(_title, options.format))},';
    if (_goal case final goal? when options.goal) {
      final data = {
        'objective': goal.objective,
        'status': goal.status.toJson(),
        'criteria': [
          for (final item in goal.criteria)
            {'text': item.text, 'done': item.done},
        ],
      };
      yield '  "goal": ${indent(data, '  ')},';
    }
    final turns = _included(options).iterator;
    var more = turns.moveNext();
    if (!more) {
      yield '  "turns": []';
    } else {
      yield '  "turns": [';
      while (more) {
        final turn = turns.current;
        final data = {
          'turn_no': turn.number,
          if (turn.user.isNotEmpty)
            'user': _message(turn.user, options.format).join('\n'),
          if (turn.assistant.isNotEmpty)
            'assistant': _message(turn.assistant, options.format).join('\n'),
          if (options.thinking && turn.thoughts > 0)
            'thinking_summary': {
              'count': turn.thoughts,
              'characters': turn.characters,
            },
          if (options.tools && turn.tools + turn.diffs > 0)
            'tool_summary': {'calls': turn.tools, 'file_changes': turn.diffs},
        };
        more = turns.moveNext();
        yield '    ${indent(data, '    ')}${more ? ',' : ''}';
      }
      yield '  ]';
    }
    yield '}';
  }

  Iterable<String> _lines(_Options options) sync* {
    if (options.format == SessionExportFormat.json) {
      yield* _jsonLines(options);
      return;
    }
    final md = options.format == SessionExportFormat.markdown;
    final title = _line(_title, options.format);
    yield '${md ? '# ' : ''}${title.trim().isEmpty ? '未命名会话' : title}';
    if (_goal case final goal? when options.goal) yield* _goalLines(goal, md);
    Iterable<String> section(String role, String body) sync* {
      if (body.isEmpty) return;
      yield md ? '\n### $role\n' : '\n$role：';
      yield* _message(body, options.format);
    }

    for (final turn in _included(options)) {
      yield '\n${md ? '## ' : ''}第 ${turn.number} 轮';
      yield* section('用户', turn.user);
      if (options.thinking && turn.thoughts > 0) {
        yield '\n思考过程摘要：${turn.thoughts} 次思考，共 ${turn.characters} 个字符';
      }
      if (options.tools && turn.tools + turn.diffs > 0) {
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
    pageBuilder: (_, _, _) => TextButtonTheme(
      data: const TextButtonThemeData(
        style: ButtonStyle(
          splashFactory: NoSplash.splashFactory,
          overlayColor: WidgetStatePropertyAll(Colors.transparent),
          elevation: WidgetStatePropertyAll(0),
          shadowColor: WidgetStatePropertyAll(Colors.transparent),
        ),
      ),
      child: _ExportDialog(
        sessionId: sessionId,
        command: command,
        session: session,
        pickDirectory: pickDirectory,
        isActive: () => context.mounted && route.isActive,
      ),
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
  final _scroll = ScrollController(keepScrollOffset: false);
  SessionExporter? _exporter;
  SessionExportFormat _format = SessionExportFormat.markdown;
  bool _goal = true;
  bool _tools = false;
  bool _thinking = false;
  bool _busy = false;
  bool _refreshing = false;
  String? _feedback;
  Timer? _copied;
  _Preview? _preview;

  bool get _active => mounted && widget.isActive();
  bool get _ready => !_busy && _preview != null;
  _Options get _options =>
      (format: _format, goal: _goal, tools: _tools, thinking: _thinking);

  @override
  void initState() {
    super.initState();
    _load();
  }

  @override
  void dispose() {
    _copied?.cancel();
    _scroll.dispose();
    super.dispose();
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

  void _clearFeedback() {
    _copied?.cancel();
    _copied = null;
    _feedback = null;
  }

  void _update(VoidCallback change) {
    setState(() {
      change();
      _clearFeedback();
      _preview = null;
    });
    if (!_refreshing) _refresh();
  }

  // Coalesce rapid switches while a large preview is in flight. Only the
  // latest selection may publish text, stats or enable the export actions.
  Future<void> _refresh() async {
    _refreshing = true;
    try {
      while (_active) {
        final options = _options;
        final preview = await _exporter!._preview(options);
        if (!_active) return;
        if (options != _options) continue;
        setState(() => _preview = preview);
        break;
      }
    } on Object {
      if (_active) {
        setState(() {
          _exporter = null;
          _feedback = '无法生成预览，请重试。';
        });
      }
    } finally {
      _refreshing = false;
    }
  }

  Future<void> _export({required bool save}) async {
    if (!_ready || !_active) return;
    setState(() {
      _busy = true;
      _clearFeedback();
    });
    final options = _options;
    final exporter = _exporter!;
    bool current() => _active && _options == options;
    String? result;
    var copied = false;
    try {
      if (save) {
        final directory = await widget.pickDirectory();
        if (!current() || directory == null || directory.trim().isEmpty) return;
        final name = await exporter._save(Directory(directory), options);
        result = '已保存为 $name';
      } else {
        final text = await exporter._clipboardText(options);
        if (!current()) return;
        await Clipboard.setData(ClipboardData(text: text));
        copied = true;
      }
    } on Object {
      result = save ? '保存失败，请换一个文件夹重试。' : '复制失败，请稍后重试。';
    } finally {
      if (_active) {
        setState(() {
          _busy = false;
          if (!current()) return;
          _feedback = result;
          if (copied) {
            _copied = Timer(const Duration(seconds: 2), () {
              if (_active) setState(() => _copied = null);
            });
          }
        });
      }
    }
  }

  Widget _option(String label, bool value, VoidCallback toggle) =>
      MergeSemantics(
        child: GestureDetector(
          behavior: HitTestBehavior.opaque,
          excludeFromSemantics: true,
          onTap: toggle,
          child: Row(
            mainAxisSize: MainAxisSize.min,
            spacing: 8,
            children: [
              FlintSwitch(value: value, onChanged: toggle),
              Flexible(
                child: Text(
                  label,
                  style: FlintText.style(
                    size: 13,
                    color: FlintPalette.of(context).fg,
                  ),
                ),
              ),
            ],
          ),
        ),
      );

  Widget _previewPane(FlintPalette p) {
    final preview = _preview;
    final height = (MediaQuery.sizeOf(context).height - 370).clamp(
      144.0,
      392.0,
    );
    final caption = FlintText.style(size: 12, color: p.muted);
    return Container(
      decoration: BoxDecoration(
        color: p.sidebar,
        borderRadius: BorderRadius.circular(10),
        border: p.hairline,
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Container(
            padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 10),
            decoration: BoxDecoration(
              border: Border(bottom: BorderSide(color: p.divider)),
            ),
            child: Wrap(
              alignment: WrapAlignment.spaceBetween,
              spacing: 8,
              runSpacing: 4,
              crossAxisAlignment: WrapCrossAlignment.center,
              children: [
                Row(
                  mainAxisSize: MainAxisSize.min,
                  spacing: 6,
                  children: [
                    FlintIcon(FlintGlyph.shield, size: 15, color: p.muted),
                    Flexible(
                      child: Text(
                        '脱敏预览',
                        style: FlintText.style(
                          size: 13,
                          weight: FontWeight.w500,
                          color: p.fg,
                        ),
                      ),
                    ),
                  ],
                ),
                if (preview != null)
                  Text(
                    '${preview.characters} 个字符 · ${preview.lines} 行',
                    style: caption,
                  ),
              ],
            ),
          ),
          SizedBox(
            height: height,
            child: preview == null
                ? Center(child: Text('正在生成预览…', style: caption))
                : ScrollConfiguration(
                    behavior: ScrollConfiguration.of(context)
                        .copyWith(scrollbars: false),
                    child: RawScrollbar(
                      controller: _scroll,
                      thumbVisibility: true,
                      thumbColor: p.muted.withValues(alpha: 0.44),
                      thickness: 5,
                      radius: const Radius.circular(4),
                      crossAxisMargin: 4,
                      mainAxisMargin: 6,
                      child: SingleChildScrollView(
                        key: ValueKey(_options),
                        controller: _scroll,
                        padding: const EdgeInsets.symmetric(
                          horizontal: 16,
                          vertical: 12,
                        ),
                        child: Text(
                          preview.text,
                          key: const ValueKey('session-export-preview'),
                          style: FlintText.code.copyWith(color: p.fg),
                        ),
                      ),
                    ),
                  ),
          ),
          if (preview != null && preview.truncated)
            Padding(
              padding: const EdgeInsets.fromLTRB(14, 6, 14, 10),
              child: Text('预览已截断，复制和保存仍包含全文。', style: caption),
            ),
        ],
      ),
    );
  }

  Widget _copyButton() {
    final copied = _copied != null;
    final format = _format == SessionExportFormat.plainText
        ? '纯文本'
        : ' ${_format.label}';
    return Semantics(
      liveRegion: true,
      child: SizedBox(
        width: 158,
        child: TweenAnimationBuilder<double>(
          duration: FlintMotion.resolve(
            context,
            const Duration(milliseconds: 160),
          ),
          curve: Curves.easeInOut,
          tween: Tween(end: copied ? 1 : 0),
          builder: (context, progress, _) {
            final checked = progress >= 0.5;
            return Opacity(
              opacity: 0.6 + 0.8 * (progress - 0.5).abs(),
              child: FlintButton(
                label: checked ? '已复制$format' : '复制到剪贴板',
                icon: checked ? FlintGlyph.check : FlintGlyph.copy,
                primary: true,
                tooltip: _format == SessionExportFormat.plainText
                    ? '复制纯文本到剪贴板'
                    : '复制$format 到剪贴板',
                onPressed: _ready ? () => _export(save: false) : null,
              ),
            );
          },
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
          shape: p.popoverShape(12),
          child: SizedBox(
            width: 672,
            child: SingleChildScrollView(
              padding: EdgeInsets.all(
                MediaQuery.sizeOf(context).width < 480 ? 16 : 24,
              ),
              child: Column(
                mainAxisSize: MainAxisSize.min,
                crossAxisAlignment: CrossAxisAlignment.stretch,
                spacing: 16,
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
                        size: FlintButtonSize.toolbar,
                        icon: FlintGlyph.close,
                        tooltip: '关闭导出窗口',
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
                      outlined: true,
                      vertical: MediaQuery.sizeOf(context).width < 300,
                      labels: [
                        for (final f in SessionExportFormat.values) f.label,
                      ],
                      index: _format.index,
                      onChanged: (i) => _update(
                        () => _format = SessionExportFormat.values[i],
                      ),
                    ),
                    Wrap(
                      spacing: 24,
                      runSpacing: 10,
                      children: [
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
                      ],
                    ),
                    if (_thinking)
                      Text(
                        exporter.hasThinking
                            ? '仅统计已加载的思考次数和字数。'
                            : '当前没有可统计的思考记录。',
                        style: FlintText.style(size: 13, color: p.muted),
                      ),
                    _previewPane(p),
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
                          onPressed: _ready ? () => _export(save: true) : null,
                        ),
                        _copyButton(),
                      ] else if (_feedback != null)
                        FlintButton(
                          label: '重试',
                          size: FlintButtonSize.standard,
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
