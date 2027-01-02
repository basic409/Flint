import 'dart:async';

import 'package:material_ui/material_ui.dart';

import '../generated/protocol.dart';
import '../ipc/history_pipe.dart';
import 'primitives.dart';
import 'tokens.dart';

/// Keep queue events on the existing session subscription. Control commands
/// still go over their own connection and never wait behind the long poll.
final class _QueuePipe extends HistoryPipe {
  _QueuePipe(this.source, this.queue);
  final HistoryPipe source;
  final FollowUps queue;

  @override
  Future<void> closeTransport() => source.close();

  @override
  Future<T> request<T>(Object message) async {
    final epoch = queue._epoch;
    final reply = await source.request<T>(message);
    if (!isClosed && reply is EventPage && reply.followUpQueue != null) {
      if (epoch == queue._epoch) {
        queue._accept(reply.followUpQueue!);
      } else {
        // A control reply crossed this poll. Reconcile with a read, never
        // retry the mutation or overwrite its result with an older page.
        unawaited(queue.refresh());
      }
    }
    return reply;
  }
}

class FollowUps extends ChangeNotifier {
  FollowUps(this.sessionId, this._command);

  final String sessionId;
  final Future<DesktopReply> Function(DesktopCommand) _command;
  int _epoch = 0;
  bool _busy = false;
  bool get busy => _busy;
  static const capacity = 8;
  bool get full => _entries.length >= capacity;
  List<QueuedFollowUp> _entries = const [];
  List<QueuedFollowUp> get entries => _entries;
  String? _aborted;
  String? get aborted => _aborted;

  CancellableHistoryPipeOpener observe(CancellableHistoryPipeOpener open) =>
      ({void Function(HistoryPipe)? onOpening}) async =>
          _QueuePipe(await open(onOpening: onOpening), this);

  void _accept(FollowUpQueueSnapshot snapshot) {
    if (snapshot.sessionId != sessionId) return;
    if (_aborted == snapshot.abortedReason &&
        _entries.length == snapshot.entries.length &&
        _entries.indexed.every(
          (e) => e.$2.queueId == snapshot.entries[e.$1].queueId,
        )) {
      return;
    }
    _epoch++;
    _entries = snapshot.entries;
    _aborted = snapshot.abortedReason;
    notifyListeners();
  }

  Future<void> refresh() async {
    final epoch = _epoch;
    try {
      final reply = await _command(
        DesktopCommandGetFollowUpQueue(sessionId: sessionId),
      );
      if (epoch == _epoch && reply is DesktopReplyFollowUpQueue) {
        _accept(reply.queue);
      }
    } on Object {
      // Keep the last acknowledged list until the subscription catches up.
    }
  }

  Future<String?> submit(DesktopCommand command) async {
    if (_busy) throw const BackendErrorRejected(reason: '正在更新队列，请稍候');
    // A poll can fill the last slot while attachments are uploading.
    if (command is DesktopCommandQueueFollowUp && full) {
      throw const BackendErrorRejected(reason: '队列已满，请先取消一条排队消息');
    }
    _busy = true;
    notifyListeners();
    final epoch = ++_epoch;
    var reconcile = false;
    try {
      final result = await _command(command);
      if (result is! DesktopReplyFollowUpQueue ||
          result.queue.sessionId != sessionId) {
        throw const FormatException('Unexpected follow-up queue');
      }
      if (_epoch == epoch) {
        _accept(result.queue);
      } else {
        reconcile = true;
      }
      return result.queueId;
    } finally {
      _epoch++;
      _busy = false;
      notifyListeners();
      if (reconcile) unawaited(refresh());
    }
  }
}

class FollowUpTray extends StatefulWidget {
  const FollowUpTray({super.key, required this.queue});
  final FollowUps queue;

  @override
  State<FollowUpTray> createState() => _FollowUpTrayState();
}

class _FollowUpTrayState extends State<FollowUpTray> {
  String? _error;
  List<QueuedFollowUp> _last = const [];

  Future<void> _remove([String? id]) async {
    final queue = widget.queue;
    setState(() => _error = null);
    try {
      await queue.submit(
        id == null
            ? DesktopCommandClearFollowUpQueue(sessionId: queue.sessionId)
            : DesktopCommandCancelQueuedFollowUp(
                sessionId: queue.sessionId,
                queueId: id,
              ),
      );
    } on Object catch (e) {
      if (!mounted) return;
      setState(
        () => _error = e is BackendErrorRejected ? e.reason : '未收到确认，正在核对队列',
      );
      await queue.refresh();
    }
  }

  @override
  Widget build(BuildContext context) {
    final queue = widget.queue;
    final p = FlintPalette.of(context);
    return ListenableBuilder(
      listenable: queue,
      builder: (context, _) {
        if (queue.entries.isNotEmpty) _last = queue.entries;
        final visible = queue.entries.isNotEmpty || queue.aborted != null;
        final items = queue.aborted == null ? _last : queue.entries;
        return FlintAccordion(
          expanded: visible,
          child: AnimatedSize(
            duration: FlintMotion.resolve(context, FlintMotion.normal),
            curve: FlintMotion.easeOut,
            alignment: Alignment.bottomCenter,
            child: Container(
              padding: const EdgeInsets.fromLTRB(14, 6, 8, 8),
              decoration: BoxDecoration(
                borderRadius: BorderRadius.circular(12),
                color: p.sidebar,
                border: p.hairline,
              ),
              child: Column(
                mainAxisSize: MainAxisSize.min,
                children: [
                  Row(
                    spacing: 8,
                    children: [
                      FlintIcon(FlintGlyph.plan, size: 15, color: p.muted),
                      Expanded(
                        child: Semantics(
                          liveRegion: true,
                          child: Text(
                            queue.aborted ?? '排队中 · ${items.length} 条',
                            style: FlintText.style(
                              size: 13,
                              weight: FontWeight.w600,
                              color: p.fg,
                            ),
                          ),
                        ),
                      ),
                      if (queue.full && queue.aborted == null)
                        Text(
                          '队列已满',
                          style: FlintText.style(size: 12, color: p.muted),
                        ),
                      FlintButton(
                        label: queue.aborted == null ? '清空' : '知道了',
                        size: FlintButtonSize.compact,
                        onPressed: queue.busy ? null : () => _remove(),
                      ),
                    ],
                  ),
                  if (_error case final message?)
                    Text(
                      message,
                      style: FlintText.style(size: 12, color: p.dangerFg),
                    ),
                  ConstrainedBox(
                    constraints: const BoxConstraints(maxHeight: 108),
                    child: SingleChildScrollView(
                      primary: false,
                      child: Column(
                        children: [
                          for (final (i, item) in items.indexed)
                            Row(
                              key: ValueKey(item.queueId),
                              spacing: 8,
                              children: [
                                SizedBox(
                                  width: 15,
                                  child: Text(
                                    '${i + 1}',
                                    textAlign: TextAlign.center,
                                    style: FlintText.style(
                                      size: 12,
                                      color: p.muted,
                                      monospace: true,
                                    ),
                                  ),
                                ),
                                Expanded(
                                  child: Text(
                                    item.preview.replaceAll(
                                      RegExp(r'\s+'),
                                      ' ',
                                    ),
                                    maxLines: 1,
                                    overflow: TextOverflow.ellipsis,
                                    style: FlintText.style(
                                      size: 13,
                                      color: p.fg,
                                    ),
                                  ),
                                ),
                                FlintButton(
                                  icon: FlintGlyph.close,
                                  size: FlintButtonSize.compact,
                                  tooltip: '取消第 ${i + 1} 条排队消息',
                                  onPressed: queue.busy
                                      ? null
                                      : () => _remove(item.queueId),
                                ),
                              ],
                            ),
                        ],
                      ),
                    ),
                  ),
                ],
              ),
            ),
          ),
        );
      },
    );
  }
}
