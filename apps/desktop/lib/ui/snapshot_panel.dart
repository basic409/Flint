import 'dart:async';

import 'package:material_ui/material_ui.dart';

import '../generated/protocol.dart';
import '../session_controller.dart';
import 'markdown.dart';
import 'orchestration_handoff.dart' show orchestrationTheme;
import 'primitives.dart';
import 'tokens.dart';
import 'transcript.dart' show countDiffLines, DiffDeltaBadges;

class SnapshotPanel extends StatefulWidget {
  const SnapshotPanel({
    super.key,
    required this.session,
    this.workspaceRunning = false,
    this.visible = true,
  });

  final SessionController session;
  final bool workspaceRunning;
  final bool visible;

  @override
  State<SnapshotPanel> createState() => _SnapshotPanelState();
}

class _SnapshotPanelState extends State<SnapshotPanel> {
  final _scroll = ScrollController();
  List<_Checkpoint> _groups = const [];
  int _count = 0;
  bool _redo = false;
  SnapshotEntry? _selected;
  String? _undoId;
  SnapshotDiffPreview? _preview;
  bool _truncated = false;
  bool _loading = false;
  bool _restoring = false;
  int _version = -1;
  int _request = 0;
  String? _notice;
  String? _previewError;

  @override
  void initState() {
    super.initState();
    widget.session.reviewRevision.addListener(_review);
    unawaited(_load());
  }

  @override
  void didUpdateWidget(SnapshotPanel oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.session != widget.session) {
      oldWidget.session.reviewRevision.removeListener(_review);
      widget.session.reviewRevision.addListener(_review);
      _restoring = false;
      unawaited(_load());
    } else if (widget.visible != oldWidget.visible) {
      unawaited(_load());
    }
  }

  @override
  void dispose() {
    widget.session.reviewRevision.removeListener(_review);
    _scroll.dispose();
    super.dispose();
  }

  void _review() {
    if (!widget.visible || _restoring) return;
    final session = widget.session;
    if (_version != (session.desktopReady ? session.changesVersion : -1)) {
      unawaited(_load());
    } else {
      setState(() {});
    }
  }

  // History may cover only part of the list. Keep every snapshot usable
  // even when its turn or the corresponding change is no longer available.
  List<_Checkpoint> _group(List<SnapshotEntry> rows) {
    final session = widget.session;
    final history = <String, HistoryTurn>{};
    for (var i = 0; i < session.length; i++) {
      final turn = session[i];
      if (turn.turnId case final id?) history[id] = turn;
    }
    final groups = <(bool, String), _Checkpoint>{};
    for (final row in rows) {
      final separate =
          row.snapshotId.startsWith('rollback-') || row.turnId.isEmpty;
      final key = (separate, separate ? row.snapshotId : row.turnId);
      final group = groups.putIfAbsent(
        key,
        () => _Checkpoint(history[row.turnId]),
      );
      group.rows.add(row);
    }
    return groups.values.toList();
  }

  // Fetch change metadata per page, never a preview request for every file.
  // A backup belongs to the original turn but represents a different edit.
  Future<void> _changes(List<_Checkpoint> groups) async {
    final turns = {
      for (final group in groups)
        if (!group.isBackup && group.first.turnId.isNotEmpty)
          group.first.turnId: group,
    };
    if (turns.isEmpty) return;
    int? before;
    try {
      do {
        final page = await widget.session.loadChanges(before: before);
        if (!mounted || groups != _groups) return;
        for (final file in page.files) {
          final group = turns[file.turnId];
          if (group == null) continue;
          group.number = file.number;
          if (countDiffDelta(file.diff) case final delta?) {
            group.deltas[file.path] = delta;
          }
        }
        for (final file in page.files) {
          turns.remove(file.turnId);
        }
        setState(() {});
        before = page.nextBefore;
      } while (before != null && turns.isNotEmpty);
    } on Object {
      // The optional diff summary must not block restore or replace its notice.
    }
  }

  // A delayed reply must never displace a newer selection or another chat.
  Future<void> _load({
    String? notice,
    String? undoId,
    SnapshotEntry? restored,
    bool redo = false,
  }) async {
    final request = ++_request;
    final session = widget.session;
    final ready = widget.visible && session.desktopReady;
    setState(() {
      _version = ready ? session.changesVersion : -1;
      _loading = ready;
      if (!ready || restored == null) {
        _groups = const [];
        _selected = null;
        _preview = null;
        _truncated = false;
        _undoId = null;
        _notice = notice;
      }
    });
    if (!ready) return;
    try {
      final reply = await session.loadSnapshots();
      if (!mounted || _request != request) return;
      final rows = [...reply.snapshots]
        ..sort((a, b) {
          final time = b.createdAtMs.compareTo(a.createdAtMs);
          return time != 0 ? time : b.snapshotId.compareTo(a.snapshotId);
        });
      // Only the backup identified by the acknowledgement can reverse this
      // action. Another restore could already have inserted a newer row.
      final backup =
          undoId == null || restored == null || undoId == restored.snapshotId
          ? null
          : rows
                .where(
                  (entry) =>
                      entry.snapshotId == undoId &&
                      entry.relativePath == restored.relativePath &&
                      entry.turnId == restored.turnId,
                )
                .firstOrNull;
      final next = backup == null ? null : await _readPreview(backup);
      if (!mounted || _request != request) return;
      // Swap the list and the next action together. Keep the current preview
      // visible but disabled while the daemon writes and reads its backup.
      setState(() {
        _groups = _group(rows);
        _count = rows.length;
        _truncated = reply.truncated;
        _loading = false;
        _notice = notice;
        _selected = backup;
        _undoId = backup?.snapshotId;
        _redo = redo;
        _preview = next?.diff;
        _previewError = next?.error;
      });
      if (_scroll.hasClients) _scroll.jumpTo(0);
      unawaited(_changes(_groups));
    } on Object catch (error) {
      if (!mounted || _request != request) return;
      setState(() {
        _loading = false;
        _groups = const [];
        _selected = null;
        _preview = null;
        _truncated = false;
        _notice = error is BackendErrorRejected
            ? error.reason
            : '无法读取快照，请刷新重试。';
      });
    }
  }

  Future<({SnapshotDiffPreview? diff, String? error})> _readPreview(
    SnapshotEntry row,
  ) async {
    try {
      return (diff: await widget.session.previewSnapshot(row), error: null);
    } on Object catch (error) {
      return (
        diff: null,
        error: error is BackendErrorRejected ? error.reason : '无法预览，请重新选择快照。',
      );
    }
  }

  Future<void> _select(SnapshotEntry row) async {
    if (_selected == row && _previewError == null) return;
    final request = ++_request;
    setState(() {
      _notice = null;
      _selected = row;
      _preview = null;
      _previewError = null;
    });
    final result = await _readPreview(row);
    if (!mounted || _request != request) return;
    setState(() {
      _preview = result.diff;
      _previewError = result.error;
    });
  }

  String? get _disabled {
    if (_restoring || _loading) return '正在恢复快照';
    if (widget.session.pendingCount != 0) return '请在审批完成后恢复';
    if (widget.session.generating.value != null || widget.workspaceRunning) {
      return '工作区有任务正在运行，请在任务结束后恢复';
    }
    if (!widget.session.canUndo || widget.session.compacting) {
      return '请等待会话同步或其他操作完成';
    }
    if (_preview == null) return '请先查看差异预览';
    if (!_preview!.hasConflictsOrDrifted) return '当前版本与快照一致';
    return null;
  }

  Future<void> _confirm(SnapshotEntry row) async {
    if (_disabled != null) return;
    final request = _request;
    final session = widget.session;
    final version = _version;
    final reversing = row.snapshotId == _undoId;
    final undo = reversing && !_redo;
    final action = !row.existedBefore
        ? '此快照中没有该文件。恢复将备份并移除当前文件。'
        : _preview!.currentExists
        ? '恢复将用快照内容覆盖当前文件。'
        : '恢复将重新创建此文件。';
    final confirmed = await showFlintConfirmDialog(
      context: context,
      title: reversing ? (undo ? '撤销本次恢复？' : '重做本次恢复？') : '恢复到此快照？',
      message:
          '$action\n恢复前会自动备份当前版本，可随时再次撤销。\n\n${_time(row)}\n${row.relativePath}',
      confirmLabel: '确认恢复',
      danger: true,
    );
    if (!mounted ||
        !confirmed ||
        request != _request ||
        !widget.visible ||
        _disabled != null ||
        version != session.changesVersion) {
      return;
    }
    setState(() => _restoring = true);
    String notice;
    String? undoId;
    try {
      undoId = await session.restoreSnapshot(row, version);
      notice = undoId == null
          ? '当前版本已与快照一致，未更改文件。'
          : undo
          ? '已撤销恢复，可重做。'
          : reversing
          ? '已重做恢复，已备份之前的版本。'
          : '已恢复。恢复前的版本已存为安全备份。';
    } on BackendErrorRejected catch (error) {
      notice = error.reason;
    } on Object {
      notice = '未收到恢复确认，请核对文件和备份。不会自动重试。';
    }
    if (!mounted || session != widget.session) return;
    _restoring = false;
    await _load(notice: notice, undoId: undoId, restored: row, redo: undo);
  }

  String _time(SnapshotEntry row) {
    final ms = int.tryParse(row.createdAtMs.value);
    if (ms == null || ms > 8640000000000000) return '时间未知';
    return DateTime.fromMillisecondsSinceEpoch(ms).toString().split('.').first;
  }

  @override
  Widget build(BuildContext context) {
    if (!widget.visible) return const SizedBox.shrink();
    return Theme(
      data: orchestrationTheme(context, true),
      child: ValueListenableBuilder(
        valueListenable: widget.session.generating,
        builder: (context, _, _) => LayoutBuilder(
          builder: (context, box) {
            final content = _content(context, box.maxWidth);
            final minimum = MediaQuery.textScalerOf(context).scale(420);
            if (box.maxHeight >= minimum) return content;
            return SingleChildScrollView(
              primary: false,
              child: SizedBox(height: minimum, child: content),
            );
          },
        ),
      ),
    );
  }

  Widget _content(BuildContext context, double width) {
    final p = FlintPalette.of(context);
    final selected = _selected;
    final preview = _preview;
    final delta = preview == null ? null : countDiffLines(preview.unifiedDiff);
    final muted = FlintText.style(size: 12, color: p.muted);
    return Padding(
      padding: const EdgeInsets.fromLTRB(12, 0, 12, 12),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          Row(
            children: [
              Expanded(
                child: Text(
                  _truncated ? '最近 $_count 条快照' : '快照与回滚',
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: FlintText.style(
                    size: 14,
                    color: p.fg,
                    weight: FontWeight.w600,
                  ),
                ),
              ),
              FlintButton(
                icon: FlintGlyph.refresh,
                tooltip: '刷新快照',
                height: 32,
                onPressed:
                    _loading || _restoring || !widget.session.desktopReady
                    ? null
                    : () => unawaited(_load()),
              ),
            ],
          ),
          if (_notice case final notice?)
            Semantics(
              liveRegion: true,
              child: Text(
                notice,
                maxLines: 3,
                overflow: TextOverflow.ellipsis,
                style: muted,
              ),
            ),
          if (_groups.isEmpty)
            Expanded(
              child: Center(
                child: Text(
                  !widget.session.desktopReady
                      ? '等待会话同步…'
                      : _loading
                      ? '正在读取快照…'
                      : _notice == null
                      ? '暂无快照\n文件变更前的版本会显示在这里。'
                      : '',
                  textAlign: TextAlign.center,
                  style: muted,
                ),
              ),
            )
          else
            Expanded(
              flex: 2,
              child: ListView.builder(
                controller: _scroll,
                itemCount: _groups.length,
                itemBuilder: (context, index) =>
                    _checkpoint(p, _groups[index], width),
              ),
            ),
          if (selected != null) ...[
            Row(
              children: [
                Expanded(
                  child: Text(
                    '恢复预览 · 当前 → 快照',
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: muted,
                  ),
                ),
                if (delta != null) _delta(delta, width),
                FlintButton(
                  icon: FlintGlyph.close,
                  tooltip: '关闭预览',
                  height: 28,
                  iconSize: 14,
                  onPressed: _restoring || _loading
                      ? null
                      : () => setState(() {
                          _request++;
                          _selected = null;
                          _preview = null;
                        }),
                ),
              ],
            ),
            Expanded(flex: 3, child: _diff(context, muted)),
            FlintButton(
              key: const ValueKey('snapshot-restore'),
              label: _restoring || _loading
                  ? '正在恢复…'
                  : selected.snapshotId == _undoId
                  ? (_redo ? '重做本次恢复' : '撤销本次恢复')
                  : '恢复到此快照',
              height: 36,
              expand: true,
              primary: true,
              disabledTooltip: _disabled,
              onPressed: _disabled == null
                  ? () => unawaited(_confirm(selected))
                  : null,
            ),
          ],
        ],
      ),
    );
  }

  Widget _checkpoint(FlintPalette p, _Checkpoint group, double width) {
    final first = group.first;
    final total = group.total;
    final number = group.number;
    final title = group.title;
    final muted = FlintText.style(size: 11.5, color: p.muted, height: 1.4);
    return _CheckpointCard(
      key: ValueKey('checkpoint-${first.snapshotId}'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(7, 6, 7, 8),
            child: Column(
              spacing: 5,
              children: [
                Row(
                  spacing: 8,
                  children: [
                    FlintIcon(
                      group.isBackup ? FlintGlyph.shield : FlintGlyph.plan,
                      size: 15,
                      color: p.muted,
                    ),
                    Expanded(
                      child: Text(
                        title,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: FlintText.style(
                          size: 13.5,
                          height: 1.4,
                          color: p.fg,
                          weight: FontWeight.w600,
                        ),
                      ),
                    ),
                    if (total != null) _delta(total, width),
                  ],
                ),
                Row(
                  spacing: 8,
                  children: [
                    Expanded(
                      child: Text(
                        [
                          if (number != null) '第 $number 轮',
                          '${group.paths.length} 个文件',
                        ].join(' · '),
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: muted,
                      ),
                    ),
                    Flexible(
                      flex: 2,
                      child: Text(
                        _time(first),
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: muted,
                      ),
                    ),
                  ],
                ),
              ],
            ),
          ),
          Divider(
            height: 1,
            thickness: 1,
            indent: 7,
            endIndent: 7,
            color: p.divider,
          ),
          const SizedBox(height: 4),
          for (final row in group.rows)
            _entry(p, row, group.deltas[row.relativePath], width),
        ],
      ),
    );
  }

  Widget _delta(_Delta delta, double width) => ConstrainedBox(
    constraints: BoxConstraints(maxWidth: (width - 50).clamp(0, 300) * .32),
    child: FittedBox(
      fit: BoxFit.scaleDown,
      child: DiffDeltaBadges(added: delta.added, removed: delta.removed),
    ),
  );

  Widget _entry(
    FlintPalette p,
    SnapshotEntry row,
    _Delta? delta,
    double width,
  ) {
    final active = _selected?.snapshotId == row.snapshotId;
    final label = row.snapshotId.startsWith('rollback-')
        ? '安全备份'
        : row.existedBefore
        ? '修改'
        : '新增';
    return Semantics(
      selected: active,
      button: true,
      child: Tooltip(
        message: '${row.relativePath}\n${_time(row)} · $label',
        child: TextButton(
          key: ValueKey('snapshot-${row.snapshotId}'),
          onPressed: _restoring || _loading
              ? null
              : () => unawaited(_select(row)),
          style: ButtonStyle(
            animationDuration: FlintMotion.resolve(context, FlintMotion.hover),
            tapTargetSize: MaterialTapTargetSize.shrinkWrap,
            minimumSize: const WidgetStatePropertyAll(Size(0, 34)),
            padding: const WidgetStatePropertyAll(
              EdgeInsets.symmetric(horizontal: 7, vertical: 6),
            ),
            elevation: const WidgetStatePropertyAll(0),
            overlayColor: const WidgetStatePropertyAll(Colors.transparent),
            splashFactory: NoSplash.splashFactory,
            mouseCursor: WidgetStateProperty.resolveWith(
              (states) => states.contains(WidgetState.disabled)
                  ? SystemMouseCursors.basic
                  : SystemMouseCursors.click,
            ),
            shape: WidgetStatePropertyAll(
              RoundedRectangleBorder(borderRadius: BorderRadius.circular(6)),
            ),
            backgroundBuilder: (context, states, child) {
              final highlight =
                  !states.contains(WidgetState.disabled) &&
                  (states.contains(WidgetState.hovered) ||
                      states.contains(WidgetState.focused));
              return AnimatedContainer(
                duration: FlintMotion.resolve(context, FlintMotion.hover),
                curve: FlintMotion.easeOut,
                decoration: BoxDecoration(
                  borderRadius: BorderRadius.circular(6),
                  color: states.contains(WidgetState.pressed)
                      ? p.pressed
                      : active
                      ? p.active
                      : highlight
                      ? p.hover
                      : p.hover.withValues(alpha: 0),
                ),
                child: child,
              );
            },
          ),
          child: Row(
            spacing: 8,
            children: [
              Text(label, style: FlintText.style(size: 11.5, color: p.muted)),
              Expanded(child: _FilePath(row.relativePath)),
              if (delta != null) _delta(delta, width),
            ],
          ),
        ),
      ),
    );
  }

  Widget _diff(BuildContext context, TextStyle style) {
    final preview = _preview;
    if (preview == null || !preview.hasConflictsOrDrifted) {
      return Center(
        child: Text(
          preview == null ? _previewError ?? '正在读取差异…' : '当前版本与快照一致',
          style: style,
          textAlign: TextAlign.center,
        ),
      );
    }
    // Keep the +/- markers and line numbers. Only the totals use color.
    final theme = Theme.of(context);
    final p = FlintPalette.of(context);
    return Theme(
      data: theme.copyWith(
        extensions: [
          ...theme.extensions.values.where((ext) => ext is! FlintPalette),
          p.copyWith(
            diffHunkBg: p.surface,
            diffAddBg: p.hover,
            diffAddFg: p.fg,
            diffDelBg: p.surface,
            diffDelFg: p.muted,
          ),
        ],
      ),
      child: FlintDiffView(
        key: ValueKey(preview.snapshotId),
        text: preview.unifiedDiff,
        includeHeaders: true,
        maxHeight: double.infinity,
      ),
    );
  }
}

class _CheckpointCard extends StatefulWidget {
  const _CheckpointCard({super.key, required this.child});

  final Widget child;

  @override
  State<_CheckpointCard> createState() => _CheckpointCardState();
}

class _CheckpointCardState extends State<_CheckpointCard> {
  bool _hovered = false;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return Padding(
      padding: const EdgeInsets.only(bottom: 10),
      child: MouseRegion(
        onEnter: (_) => setState(() => _hovered = true),
        onExit: (_) => setState(() => _hovered = false),
        child: AnimatedContainer(
          duration: FlintMotion.resolve(context, FlintMotion.hover),
          curve: FlintMotion.easeOut,
          padding: const EdgeInsets.all(5),
          decoration: BoxDecoration(
            border: p.hairline,
            borderRadius: BorderRadius.circular(10),
            // Leave a second step of contrast for the file under the pointer.
            color: _hovered ? Color.lerp(p.bg, p.popoverHover, .5) : p.bg,
          ),
          child: widget.child,
        ),
      ),
    );
  }
}

typedef _Delta = ({int added, int removed});

class _Checkpoint {
  _Checkpoint(this.turn) : number = turn?.number;

  final HistoryTurn? turn;
  final rows = <SnapshotEntry>[];
  final deltas = <String, _Delta>{};
  int? number;

  SnapshotEntry get first => rows.first;
  bool get isBackup => first.snapshotId.startsWith('rollback-');
  Set<String> get paths => rows.map((row) => row.relativePath).toSet();

  String get title {
    if (isBackup) return '恢复前的版本';
    final summary = turn?.userText.trim().split('\n').first.trim();
    if (summary != null && summary.isNotEmpty) return summary;
    return rows.every((r) => !r.existedBefore) ? '新增文件' : '文件变更';
  }

  _Delta? get total {
    var added = 0;
    var removed = 0;
    for (final path in paths) {
      final delta = deltas[path];
      if (delta == null) return null;
      added += delta.added;
      removed += delta.removed;
    }
    return (added: added, removed: removed);
  }
}

/// Drop leading directories, never the extension. Very long basenames wrap.
class _FilePath extends StatelessWidget {
  const _FilePath(this.path);

  final String path;

  @override
  Widget build(BuildContext context) {
    final style = FlintText.style(
      size: 12.5,
      color: FlintPalette.of(context).fg,
      height: 1.4,
    );
    return LayoutBuilder(
      builder: (context, box) {
        final parts = path.split('/');
        final measure = TextPainter(
          textDirection: TextDirection.ltr,
          textScaler: MediaQuery.textScalerOf(context),
          maxLines: 1,
        );
        bool fits(String text) {
          measure.text = TextSpan(text: text, style: style);
          measure.layout(maxWidth: box.maxWidth);
          return !measure.didExceedMaxLines;
        }

        var visible = path;
        if (parts.length > 1 && !fits(path)) {
          var low = 1;
          var high = parts.length - 1;
          while (low < high) {
            final mid = (low + high) ~/ 2;
            if (fits('…/${parts.skip(mid).join('/')}')) {
              high = mid;
            } else {
              low = mid + 1;
            }
          }
          visible = '…/${parts.skip(low).join('/')}';
          if (!fits(visible)) visible = parts.last;
        }
        measure.dispose();
        return Text(visible, style: style, textDirection: TextDirection.ltr);
      },
    );
  }
}
