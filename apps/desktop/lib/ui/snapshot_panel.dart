import 'dart:async';

import 'package:material_ui/material_ui.dart';

import '../generated/protocol.dart';
import '../session_controller.dart';
import 'markdown.dart';
import 'primitives.dart';
import 'tokens.dart';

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
  List<SnapshotEntry> _rows = const [];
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

  // A delayed reply must never displace a newer selection or another chat.
  Future<void> _load({
    String? notice,
    String? undoId,
    SnapshotEntry? restored,
  }) async {
    final request = ++_request;
    final session = widget.session;
    final ready = widget.visible && session.desktopReady;
    setState(() {
      _version = ready ? session.changesVersion : -1;
      _rows = const [];
      _truncated = false;
      _loading = ready;
      _selected = null;
      _undoId = null;
      _preview = null;
      _notice = notice;
    });
    if (!ready) return;
    try {
      final reply = await session.loadSnapshots();
      if (!mounted || _request != request) return;
      setState(() {
        _rows = [...reply.snapshots]
          ..sort((a, b) {
            final time = b.createdAtMs.compareTo(a.createdAtMs);
            return time != 0 ? time : b.snapshotId.compareTo(a.snapshotId);
          });
        _truncated = reply.truncated;
        _loading = false;
      });
      if (_scroll.hasClients) _scroll.jumpTo(0);
      // Never infer the undo target from list order. A different restore
      // could already have written another backup by the time we refresh.
      if (undoId != null && restored != null) {
        final backup = _rows
            .where(
              (entry) =>
                  entry.snapshotId == undoId &&
                  entry.relativePath == restored.relativePath &&
                  entry.turnId == restored.turnId,
            )
            .firstOrNull;
        if (backup != null && backup.snapshotId != restored.snapshotId) {
          _undoId = backup.snapshotId;
          await _select(backup, keepNotice: true);
        }
      }
    } on Object catch (error) {
      if (!mounted || _request != request) return;
      setState(() {
        _loading = false;
        _notice = error is BackendErrorRejected
            ? error.reason
            : '无法读取快照，请刷新重试。';
      });
    }
  }

  Future<void> _select(SnapshotEntry row, {bool keepNotice = false}) async {
    final request = ++_request;
    setState(() {
      if (!keepNotice) _notice = null;
      _selected = row;
      _preview = null;
      _previewError = null;
    });
    try {
      final diff = await widget.session.previewSnapshot(row);
      if (!mounted || _request != request) return;
      setState(() => _preview = diff);
    } on Object catch (error) {
      if (!mounted || _request != request) return;
      setState(() {
        _previewError = error is BackendErrorRejected
            ? error.reason
            : '无法预览，请重新选择快照。';
      });
    }
  }

  String? get _disabled {
    if (_restoring) return '正在恢复快照';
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
    final action = !row.existedBefore
        ? '此快照中没有该文件。恢复将备份并移除当前文件。'
        : _preview!.currentExists
        ? '恢复将用快照内容覆盖当前文件。'
        : '恢复将重新创建此文件。';
    final confirmed = await showFlintConfirmDialog(
      context: context,
      title: '恢复到此快照？',
      message:
          '$action\n恢复前会自动备份当前版本，可随时再次撤销。\n\n${_time(row)}\n${row.relativePath}',
      confirmLabel: '确认恢复',
      danger: false,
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
      notice = undoId == null ? '当前版本已与快照一致，未更改文件。' : '已恢复。恢复前的版本已存为安全备份。';
    } on BackendErrorRejected catch (error) {
      notice = error.reason;
    } on Object {
      notice = '未收到恢复确认，请核对文件和备份。不会自动重试。';
    }
    if (!mounted || session != widget.session) return;
    _restoring = false;
    await _load(notice: notice, undoId: undoId, restored: row);
  }

  String _time(SnapshotEntry row) {
    final ms = int.tryParse(row.createdAtMs.value);
    if (ms == null || ms > 8640000000000000) return '时间未知';
    return DateTime.fromMillisecondsSinceEpoch(ms).toString().split('.').first;
  }

  @override
  Widget build(BuildContext context) {
    if (!widget.visible) return const SizedBox.shrink();
    return ValueListenableBuilder(
      valueListenable: widget.session.generating,
      builder: (context, _, _) => LayoutBuilder(
        builder: (context, box) {
          final content = _content(context);
          final minimum = MediaQuery.textScalerOf(context).scale(420);
          if (box.maxHeight >= minimum) return content;
          return SingleChildScrollView(
            primary: false,
            child: SizedBox(height: minimum, child: content),
          );
        },
      ),
    );
  }

  Widget _content(BuildContext context) {
    final p = FlintPalette.of(context);
    final selected = _selected;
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
                  _truncated ? '最近 ${_rows.length} 条快照' : '快照与回滚',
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
          if (_rows.isEmpty)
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
                itemCount: _rows.length,
                itemBuilder: (context, index) => _entry(p, _rows[index]),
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
                FlintButton(
                  icon: FlintGlyph.close,
                  tooltip: '关闭预览',
                  height: 28,
                  iconSize: 14,
                  onPressed: _restoring
                      ? null
                      : () => setState(() {
                          _request++;
                          _selected = null;
                          _preview = null;
                        }),
                ),
              ],
            ),
            Expanded(flex: 3, child: _diff(muted)),
            FlintButton(
              key: const ValueKey('snapshot-restore'),
              label: _restoring
                  ? '正在恢复…'
                  : selected.snapshotId == _undoId
                  ? '撤销本次恢复'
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

  Widget _entry(FlintPalette p, SnapshotEntry row) {
    final active = _selected?.snapshotId == row.snapshotId;
    final backup = row.snapshotId.startsWith('rollback-');
    final label = backup
        ? '安全备份'
        : row.existedBefore
        ? '修改'
        : '新增';
    final status = row.existedBefore ? '${row.sizeBytes.value} B' : '原文件不存在';
    return Padding(
      padding: const EdgeInsets.only(bottom: 4),
      child: Semantics(
        selected: active,
        button: true,
        child: Tooltip(
          message: '${row.relativePath}\n${_time(row)} · $status',
          child: ClipRRect(
            borderRadius: BorderRadius.circular(8),
            child: TextButton(
              key: ValueKey('snapshot-${row.snapshotId}'),
              onPressed: _restoring ? null : () => unawaited(_select(row)),
              style: ButtonStyle(
                padding: const WidgetStatePropertyAll(EdgeInsets.zero),
                shape: WidgetStatePropertyAll(
                  RoundedRectangleBorder(
                    borderRadius: BorderRadius.circular(8),
                  ),
                ),
                backgroundColor: WidgetStateProperty.resolveWith((states) {
                  if (states.contains(WidgetState.pressed)) return p.pressed;
                  if (states.contains(WidgetState.hovered) ||
                      states.contains(WidgetState.focused)) {
                    return p.hover;
                  }
                  return active ? p.active : p.bg;
                }),
              ),
              child: Padding(
                padding: const EdgeInsets.symmetric(
                  horizontal: 10,
                  vertical: 8,
                ),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  spacing: 4,
                  children: [
                    Text(
                      row.relativePath,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: FlintText.style(
                        size: 13,
                        weight: FontWeight.w600,
                        color: p.fg,
                      ),
                    ),
                    Row(
                      spacing: 8,
                      children: [
                        Flexible(
                          child: Text(
                            label,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: FlintText.style(
                              size: 11.5,
                              color: p.fg,
                              weight: FontWeight.w500,
                            ),
                          ),
                        ),
                        Expanded(
                          flex: 3,
                          child: Text(
                            _time(row),
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: FlintText.style(
                              size: 11.5,
                              color: p.muted,
                              monospace: true,
                            ),
                          ),
                        ),
                      ],
                    ),
                  ],
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }

  Widget _diff(TextStyle style) {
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
    return FlintDiffView(
      key: ValueKey(preview.snapshotId),
      text: preview.unifiedDiff,
      includeHeaders: true,
      maxHeight: double.infinity,
    );
  }
}
