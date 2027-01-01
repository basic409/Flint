import 'dart:convert';
import 'dart:io';
import 'dart:math' as math;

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
  Future<String> save(Directory directory, String text) async {
    final stamp = DateTime.now().toIso8601String().replaceAll(':', '-');
    final name = 'Flint-$stamp.$extension';
    final file = File.fromUri(directory.uri.resolve(name));
    await file.create(exclusive: true);
    try {
      await file.writeAsString(text, flush: true);
    } on FileSystemException {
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

/// Only the local service's redacted export supplies message text. Live
/// activity contributes counts only, never arguments, output or reasoning.
final class SessionExporter {
  SessionExporter._(this._title, this._turns);

  final String _title;
  final List<_Turn> _turns;
  bool get hasThinking => _turns.any((t) => t.thoughts > 0);

  static Future<SessionExporter> load({
    required String sessionId,
    required Future<DesktopReply> Function(DesktopCommand) command,
    SessionController? session,
    bool Function()? cancelled,
  }) async {
    final turns = <_Turn>[];
    var title = '';
    int? through;
    int? after;
    do {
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
      final data =
          jsonDecode(more ? '$chunk]}' : chunk) as Map<String, dynamic>;
      if (after == null) {
        if (data['session_id'] != sessionId) throw const FormatException();
        title = _clean(data['title'] as String).replaceAll('\n', ' ').trim();
      }
      final rows = data['turns'] as List;
      if (through == 0 && rows.isEmpty && !more) break;
      final row = rows.single as Map<String, dynamic>;
      final number = row['turn_no'] as int;
      if (number <= (after ?? 0) ||
          number > through ||
          (more
              ? page.nextAfter != number || number == through
              : number != through)) {
        throw const FormatException();
      }
      final artifacts = row['tools'] as List;
      final diffs = artifacts.where((a) => a['kind'] == 'Diff').length;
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
        user: _clean(row['user'] as String),
        assistant: _clean(row['assistant'] as String),
        tools: math.max(artifacts.length - diffs, live?.tools.length ?? 0),
        diffs: diffs,
        thoughts: thoughts,
        characters: characters,
      ));
      after = page.nextAfter;
    } while (after != null);
    return SessionExporter._(title.isEmpty ? '未命名会话' : title, turns);
  }

  static final _internal = RegExp(
    r"Instance of '[^'\r\n]*'|"
    r'\b(?:AskState|TaskState|StepState|SessionStatus|WorkflowStageKind|ArtifactKind)(?:\.\w+)?\b|'
    r'\b(?:Payload[A-Z]\w*|Desktop(?:Reply|Command)\w*|BackendError\w*|History(?:Page|Turn|Artifact|Body\w*)|TurnActivity|WorkflowStage|SessionController|EventDelta|WireU64)\b|'
    r'\b(?:AwaitingPlanApproval|AwaitingApproval|AwaitingReview|FailedCheck|BudgetExceeded|TimedOut)\b|'
    r'\b(?:(?:cli_)?ask_(?:failed|timeout|interrupted)|checkout_mismatch|mcp_discovery_failed|mcp_call_unconfirmed|workspace_verification_failed|verification_repair_limit)\b|'
    r'''\b(?:ask_state|task_state|step_state|status_code|error_code)["']?\s*[:=]\s*["']?[\w.-]+|'''
    r'\b[0-9a-fA-F]{64}\b',
  );
  static final _privatePath = RegExp(
    r'(?:\b[a-z]:[\\/]|/(?:users|home)/)[^\s"<>]+',
    caseSensitive: false,
  );
  static final _controls = RegExp(r'[\x00-\x08\x0b-\x1f\x7f-\x9f]');
  static String _clean(String text) => text
      .replaceAll('\r\n', '\n')
      .replaceAll('\r', '\n')
      .replaceAll(_controls, '')
      .replaceAll(_internal, '（已隐藏）')
      .replaceAll(_privatePath, '（已隐藏路径）')
      .replaceAll('[redacted sensitive output]', '（敏感内容已隐藏）');

  static final _fence = RegExp(r'^ {0,3}(`{3,}|~{3,})(.*)$');
  static final _heading = RegExp(r'^ {0,3}(?:#{1,6}|>+)\s+');
  static final _bullet = RegExp(r'^(\s*)[-*+]\s+');
  static final _link = RegExp(r'!?\[([^\[\]]*)\]\(([^)]*)\)');
  static final _emphasis = RegExp(r'(\*\*|__|~~|`|\*)(.+?)\1');
  static final _image = RegExp(r'!\[');

  static String _line(String text, bool markdown) {
    // Keep message HTML and image references inert in a Markdown viewer.
    if (markdown) {
      return text.replaceAll('<', '&lt;').replaceAll(_image, '&#33;[');
    }
    return text
        .replaceFirst(_heading, '')
        .replaceFirstMapped(_bullet, (m) => '${m[1]}• ')
        .replaceAllMapped(_link, (m) => '${m[1]}（${m[2]}）')
        .replaceAllMapped(_emphasis, (m) => m[2]!);
  }

  static String _message(String text, bool markdown) {
    final lines = <String>[];
    String? fence;
    for (final line in text.split('\n')) {
      final match = _fence.firstMatch(line);
      if (fence != null) {
        if (match != null &&
            match[1]!.startsWith(fence) &&
            match[2]!.trim().isEmpty) {
          fence = null;
          if (markdown) lines.add(line);
        } else {
          lines.add(line);
        }
      } else if (match != null) {
        fence = match[1]!;
        if (markdown) lines.add(line);
      } else {
        lines.add(_line(line, markdown));
      }
    }
    if (markdown && fence != null) lines.add(fence);
    return lines.join('\n');
  }

  String format({
    SessionExportFormat format = SessionExportFormat.markdown,
    bool includeTools = false,
    bool includeThinking = false,
  }) {
    final md = format == SessionExportFormat.markdown;
    final out = StringBuffer()
      ..writeln('${md ? '# ' : ''}${_line(_title, md)}');
    void section(String role, String body) {
      if (body.trim().isEmpty) return;
      out
        ..writeln()
        ..writeln(md ? '### $role\n' : '$role：')
        ..writeln(_message(body, md));
    }

    for (final turn in _turns) {
      out
        ..writeln()
        ..writeln('${md ? '## ' : ''}第 ${turn.number} 轮');
      section('用户', turn.user);
      if (includeThinking && turn.thoughts > 0) {
        out
          ..writeln()
          ..writeln('思考过程摘要：${turn.thoughts} 次思考，共 ${turn.characters} 个字符');
      }
      if (includeTools && turn.tools + turn.diffs > 0) {
        final summary = [
          if (turn.tools > 0) '调用工具 ${turn.tools} 次',
          if (turn.diffs > 0) '记录文件变更 ${turn.diffs} 项',
        ].join('，');
        out
          ..writeln()
          ..writeln(
            md
                ? '<details>\n<summary>工具活动摘要</summary>\n\n$summary\n\n</details>'
                : '工具活动摘要：$summary',
          );
      }
      section('助手', turn.assistant);
    }
    return out.toString();
  }
}

Future<void> showSessionExportDialog({
  required BuildContext context,
  required String sessionId,
  required Future<DesktopReply> Function(DesktopCommand) command,
  required Future<String?> Function() pickDirectory,
  SessionController? session,
}) => showGeneralDialog<void>(
  context: context,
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
  ),
);

class _ExportDialog extends StatefulWidget {
  const _ExportDialog({
    required this.sessionId,
    required this.command,
    required this.session,
    required this.pickDirectory,
  });

  final String sessionId;
  final Future<DesktopReply> Function(DesktopCommand) command;
  final SessionController? session;
  final Future<String?> Function() pickDirectory;

  @override
  State<_ExportDialog> createState() => _ExportDialogState();
}

class _ExportDialogState extends State<_ExportDialog> {
  SessionExporter? _exporter;
  SessionExportFormat _format = SessionExportFormat.markdown;
  bool _tools = false;
  bool _thinking = false;
  bool _busy = false;
  String? _feedback;
  String _text = '';
  String _preview = '';
  int _length = 0;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    if (_feedback != null) setState(() => _feedback = null);
    try {
      final exporter = await SessionExporter.load(
        sessionId: widget.sessionId,
        command: widget.command,
        session: widget.session,
        cancelled: () => !mounted,
      );
      if (mounted) _update(() => _exporter = exporter);
    } on Object {
      if (mounted) setState(() => _feedback = '无法读取会话。请确认连接正常，并在会话结束后重试。');
    }
  }

  void _update(VoidCallback change) {
    setState(() {
      change();
      _feedback = null;
      _text = _exporter!.format(
        format: _format,
        includeTools: _tools,
        includeThinking: _thinking,
      );
      final characters = _text.characters;
      _length = characters.length;
      _preview = characters.take(480).toString();
      if (_length > 480) _preview += '…';
    });
  }

  Future<void> _export({required bool save}) async {
    if (_busy) return;
    setState(() {
      _busy = true;
      _feedback = null;
    });
    final text = _text;
    final format = _format;
    String? result;
    try {
      if (save) {
        final directory = await widget.pickDirectory();
        if (!mounted || directory == null || directory.isEmpty) return;
        final name = await format.save(Directory(directory), text);
        result = '已保存为 $name';
      } else {
        await Clipboard.setData(ClipboardData(text: text));
        result = format == SessionExportFormat.markdown
            ? '已复制 Markdown'
            : '已复制纯文本';
      }
    } on Object {
      result = save ? '保存失败，请换一个文件夹重试。' : '复制失败，请稍后重试。';
    } finally {
      if (mounted) {
        setState(() {
          _busy = false;
          if (_text == text) _feedback = result;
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
                        onPressed: () => Navigator.of(context).pop(),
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
                          height: 36,
                          onPressed: _busy ? null : () => _export(save: true),
                        ),
                        FlintButton(
                          label: '复制到剪贴板',
                          icon: FlintGlyph.copy,
                          primary: true,
                          height: 36,
                          onPressed: _busy ? null : () => _export(save: false),
                        ),
                      ] else if (_feedback != null)
                        FlintButton(label: '重试', tonal: true, onPressed: _load),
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
