import 'dart:async';
import 'dart:convert';
import 'dart:math' as math;

import 'package:flutter/rendering.dart' show ScrollDirection;
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart' hide StepState;

import '../generated/protocol.dart';
import '../ipc/history_pipe.dart';
import '../session_controller.dart';
import 'context_menu.dart';
import 'markdown.dart';
import 'primitives.dart';
import 'syntax.dart';
import 'tokens.dart';

/// Count semantic added / removed lines in a unified diff string.
({int added, int removed})? countDiffLines(String text) => diffStats(text);

/// Compact semantic `+N -M` line-delta badge used in both timeline rows and
/// the Changes inspector.
class DiffDeltaBadges extends StatelessWidget {
  const DiffDeltaBadges({
    super.key,
    required this.added,
    required this.removed,
  });

  final int added;
  final int removed;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return Row(
      mainAxisSize: MainAxisSize.min,
      spacing: 6,
      children: [
        if (added > 0)
          Text(
            '+$added',
            style: FlintText.style(
              size: 12,
              weight: FontWeight.w500,
              color: p.diffAddFg,
              monospace: true,
            ),
          ),
        if (removed > 0)
          Text(
            '-$removed',
            style: FlintText.style(
              size: 12,
              weight: FontWeight.w500,
              color: p.diffDelFg,
              monospace: true,
            ),
          ),
      ],
    );
  }
}

/// Payload for opening any file snippet or diff inside the Right Inspector
/// full-height code viewer without bypassing the Daemon.
final class InspectorFilePreview {
  const InspectorFilePreview({
    required this.title,
    this.path,
    this.languageHint,
    required this.text,
    this.isDiff = false,
    this.isCommand = false,
    this.turn,
    this.artifact,
  });

  final String title;
  final String? path;
  final String? languageHint;
  final String text;
  final bool isDiff;
  final bool isCommand;
  final HistoryTurn? turn;
  final HistoryArtifact? artifact;
}

/// Chronological, virtualized document with one reading axis for every turn.
class FlintTranscript extends StatefulWidget {
  const FlintTranscript({
    super.key,
    required this.session,
    this.settings,
    this.bottomPadding = 160,
    this.orchestrating = false,
    this.onOpenInspector,
    this.onOpenChanges,
    this.onOpenFilePreview,
    this.onQuoteSelection,
    this.onRetry,
    this.onReload,
  });

  final DesktopSettings? settings;
  final SessionController session;
  final double bottomPadding;
  final bool orchestrating;
  final VoidCallback? onOpenInspector;
  final VoidCallback? onOpenChanges;
  final ValueChanged<InspectorFilePreview>? onOpenFilePreview;
  final ValueChanged<String>? onQuoteSelection;
  final ValueChanged<String>? onRetry;
  final VoidCallback? onReload;

  @override
  State<FlintTranscript> createState() => _FlintTranscriptState();
}

enum _JumpState { hidden, visible, unread }

class _FlintTranscriptState extends State<FlintTranscript> {
  static const _jumpThreshold = 120.0;
  static const _bottomTolerance = 1.0;
  static const _columnWidth = 800.0;
  final _scroll = ScrollController();
  bool _autoJump = false;
  int _streamRevision = 0;
  int _knownLength = 0;
  bool _pageFailed = false;
  HistoryTurn? _head;
  Widget? _document;
  final _receivedAt = <int, DateTime>{};
  final _jump = ValueNotifier(_JumpState.hidden);
  bool _follow = true;
  bool _returning = false;
  int _navigationId = 0;
  String _selectedText = '';
  final _hasSelection = ValueNotifier(false);
  int? _lastHead;
  final Map<int, GlobalKey> _turnKeys = {};

  @override
  void initState() {
    super.initState();
    _watchSession();
  }

  void _watchSession() {
    final session = widget.session;
    _head = session.length == 0 ? null : session[0];
    _lastHead = _head?.number;
    if (_head case final turn?
        when turn.askState == AskState.streaming &&
            session.head?.terminal != true) {
      _receivedAt[turn.number] = DateTime.now();
    }
    _streamRevision = session.streamRevision.value;
    _knownLength = session.length;
    _pageFailed = session.pageFailed;
    session.addListener(_onSession);
    session.streamRevision.addListener(_onStream);
    session.compactionFeedback.addListener(_onCompaction);
    WidgetsBinding.instance.addPostFrameCallback((_) => _followBottom());
  }

  // The shell also listens to the session and supplies fresh callbacks
  // whenever a block closes. Reuse the delegate until its inputs change,
  // forwarding actions through State so they always reach the current host.
  static Object _viewOptions(FlintTranscript view) => (
    view.session,
    view.bottomPadding,
    view.orchestrating,
    view.onOpenFilePreview != null,
    view.onOpenInspector != null,
    view.onOpenChanges != null,
    view.onRetry != null,
    view.onQuoteSelection != null,
    view.onReload != null,
  );

  @override
  void didUpdateWidget(FlintTranscript oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.session.length == 0 ||
        _viewOptions(oldWidget) != _viewOptions(widget)) {
      _document = null;
    }
    if (oldWidget.session != widget.session) {
      oldWidget.session.removeListener(_onSession);
      oldWidget.session.streamRevision.removeListener(_onStream);
      oldWidget.session.compactionFeedback.removeListener(_onCompaction);
      _follow = true;
      _returning = false;
      _navigationId++;
      _turnKeys.clear();
      _receivedAt.clear();
      _selectedText = '';
      _hasSelection.value = false;
      _jump.value = _JumpState.hidden;
      _watchSession();
    }
  }

  @override
  void dispose() {
    widget.session.removeListener(_onSession);
    widget.session.streamRevision.removeListener(_onStream);
    widget.session.compactionFeedback.removeListener(_onCompaction);
    _jump.dispose();
    _hasSelection.dispose();
    _scroll.dispose();
    super.dispose();
  }

  void _openPreview(InspectorFilePreview preview) {
    final turn = preview.turn;
    final path = preview.path;
    // The host resolves a path-only change request against the newest turn.
    // Keep a historical patch pinned to its original bytes and paging cursor.
    if (preview.isDiff &&
        turn != null &&
        path != null &&
        turn.number != _head?.number &&
        (preview.artifact?.kind == ArtifactKind.diff ||
            preview.text.startsWith('@@ ') ||
            preview.text.startsWith('diff --git '))) {
      widget.onOpenFilePreview?.call(
        InspectorFilePreview(
          title: '$path · 第 ${turn.number} 轮',
          languageHint: preview.languageHint,
          text: preview.text,
          isDiff: true,
          turn: turn,
          artifact: preview.artifact,
        ),
      );
    } else {
      widget.onOpenFilePreview?.call(preview);
    }
  }

  void _updateJump() {
    if (!_scroll.hasClients) return;
    if (_follow) {
      _jump.value = _JumpState.hidden;
    } else if (_jump.value != _JumpState.unread) {
      _jump.value = _scroll.position.extentAfter > _jumpThreshold
          ? _JumpState.visible
          : _JumpState.hidden;
    }
  }

  // Metrics only describe geometry. A shorter answer, resized window or
  // revised sliver estimate must never restore a reader's detached position.
  bool _onScroll(ScrollNotification event) {
    if (event.depth != 0 || event.metrics.axis != Axis.vertical || _autoJump) {
      return false;
    }
    final drag =
        event is ScrollStartNotification && event.dragDetails != null ||
        event is ScrollUpdateNotification && event.dragDetails != null;
    final input =
        drag ||
        event is UserScrollNotification &&
            event.direction != ScrollDirection.idle;
    if (_returning && input) {
      _navigationId++;
      _returning = false;
      _follow = false;
    }
    if (_returning) return false;
    if (event is ScrollUpdateNotification) {
      final pos = _scroll.position;
      // A sliver may correct a provisional extent with a ballistic spring.
      // A wheel, thumb or touch scroll carries a direction, a spring doesn't.
      if (!drag &&
          pos.userScrollDirection == ScrollDirection.idle &&
          pos.isScrollingNotifier.value) {
        return false;
      }
      final delta = event.scrollDelta ?? 0;
      if (delta < 0) {
        _follow = false;
      } else if (delta > 0 && event.metrics.extentAfter <= _bottomTolerance) {
        _follow = true;
      }
      _updateJump();
      if (event.metrics.pixels <= 140 &&
          widget.session.status == SessionStatus.online) {
        unawaited(widget.session.older());
      }
    }
    return false;
  }

  Future<void> _jumpToTurn(int offset, int count, int turnNumber) async {
    if (!_scroll.hasClients || count <= 0) return;
    final id = ++_navigationId;
    bool active() => mounted && id == _navigationId && _scroll.hasClients;
    _follow = false;
    _returning = true;
    final reduced = MediaQuery.disableAnimationsOf(context);
    try {
      // Start with the ordinal estimate. Once the list lays out, the mounted
      // turns tell us which half to keep even when one reply spans many screens.
      var low = 0.0;
      var high = double.infinity;
      final fraction = count <= 1 ? 0.0 : offset / (count - 1);
      const maxJumps = 20;
      for (var attempt = 0; attempt <= maxJumps; attempt++) {
        final target = _turnKeys[turnNumber]?.currentContext;
        if (target != null && target.mounted) {
          await Scrollable.ensureVisible(
            target,
            duration: reduced ? Duration.zero : FlintMotion.fast,
            curve: FlintMotion.easeOut,
          );
          if (!active()) return;
          // Correct the final alignment after lazy layout revises the extent.
          await WidgetsBinding.instance.endOfFrame;
          if (!active()) return;
          if (target.mounted) {
            await Scrollable.ensureVisible(target);
            return;
          }
        }
        if (attempt == maxJumps ||
            widget.session.indexOfTurn(turnNumber) == null) {
          break;
        }
        final pos = _scroll.position;
        if (attempt > 0) {
          final pastTarget = _turnKeys.entries.any(
            (entry) =>
                entry.key > turnNumber && entry.value.currentContext != null,
          );
          if (pastTarget) {
            high = pos.pixels;
          } else {
            low = pos.pixels;
          }
        }
        final upper = math.min(high, pos.maxScrollExtent);
        final next = attempt == 0 ? upper * fraction : (low + upper) / 2;
        if (attempt > 0 && (next - pos.pixels).abs() < 0.5) break;
        _scroll.jumpTo(next);
        await WidgetsBinding.instance.endOfFrame;
        if (!active()) return;
      }
      if (!mounted) return;
      final palette = FlintPalette.of(context);
      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(
          elevation: 0,
          backgroundColor: palette.fg,
          content: Text(
            '未能定位到第 $turnNumber 轮，请重试',
            style: FlintText.style(color: palette.bg),
          ),
        ),
      );
    } finally {
      if (mounted && id == _navigationId) {
        _returning = false;
        _updateJump();
      }
    }
  }

  void _onSession() {
    final session = widget.session;
    final head = session.length == 0 ? null : session[0];
    final next = head?.number;
    // TurnActivity already notifies the live row when a block freezes.
    // Keep the list delegate and the complete ruler out of that update.
    final revision = session.streamRevision.value;
    final streamOnly =
        head != null &&
        revision != _streamRevision &&
        identical(head, _head) &&
        _knownLength == session.length &&
        _pageFailed == session.pageFailed;
    _knownLength = session.length;
    _pageFailed = session.pageFailed;
    _head = head;
    _streamRevision = revision;
    if (!streamOnly) setState(() => _document = null);
    if (next != null && next != _lastHead) {
      // History doesn't carry send times. Only timestamp newly observed
      // streaming prompts, never rehydrated historical turns.
      if (head?.askState == AskState.streaming && (_lastHead ?? 0) < next) {
        _receivedAt[next] = DateTime.now();
      }
      if (_follow) {
        // The first page may arrive after an empty connecting state. Restore
        // the tail immediately instead of animating through the whole history.
        final firstPage = _lastHead == null;
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (!mounted || !_follow || widget.session != session) return;
          if (firstPage) {
            _followBottom();
          } else {
            unawaited(_returnToBottom());
          }
        });
      } else {
        _onStream();
      }
    }
    _lastHead = next;
  }

  void _onCompaction() {
    final session = widget.session;
    final feedback = session.compactionFeedback.value;
    if (feedback == null || feedback.automatic || !session.compacting) return;
    if (!_follow && session.generating.value != null) {
      _onStream();
      return;
    }
    _navigationId++;
    _returning = false;
    _follow = true;
    _jump.value = _JumpState.hidden;
    // The footer can be outside the lazy list's cache. Bring it into
    // layout immediately, then follow its changing height as it expands.
    _followBottom();
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted && widget.session == session) _followBottom();
    });
  }

  void _onStream() {
    if (!_follow) _jump.value = _JumpState.unread;
  }

  void _followBottom() {
    if (!mounted || !_follow || _returning || !_scroll.hasClients) return;
    final pos = _scroll.position;
    final correctingEstimate =
        pos.pixels > pos.maxScrollExtent &&
        pos.userScrollDirection == ScrollDirection.idle;
    if (!correctingEstimate &&
        (pos.extentAfter <= 0 || pos.isScrollingNotifier.value)) {
      return;
    }
    _autoJump = true;
    try {
      _scroll.jumpTo(pos.maxScrollExtent);
    } finally {
      _autoJump = false;
    }
  }

  Future<void> _returnToBottom() async {
    if (_returning || !_scroll.hasClients) return;
    final id = ++_navigationId;
    _follow = true;
    _jump.value = _JumpState.hidden;
    if (!MediaQuery.disableAnimationsOf(context)) {
      _returning = true;
      final target = _scroll.position.maxScrollExtent;
      await _scroll.animateTo(
        target,
        duration: FlintMotion.normal,
        curve: FlintMotion.easeOut,
      );
      if (!mounted || id != _navigationId) return;
      _returning = false;
      // A pointer hold completes animateTo even before a drag is reported.
      if (!_scroll.hasClients) return;
      final position = _scroll.position;
      if (position.pixels < math.min(target, position.maxScrollExtent) - 0.5) {
        _follow = false;
        _updateJump();
        return;
      }
    }
    // A virtualized list can revise its estimated extent during the animation.
    _followBottom();
  }

  Widget _emptyState(FlintPalette p, SessionController session) {
    final (message, retry) = switch (session.status) {
      SessionStatus.connecting => ('正在加载会话…', null),
      SessionStatus.reconnecting => ('连接已断开，正在重新连接…', null),
      SessionStatus.online when !session.pageFailed => ('暂无消息', null),
      SessionStatus.online => ('历史记录加载失败', session.older),
      _ => (
        '会话加载失败，请重试。',
        widget.onReload == null ? null : () => widget.onReload?.call(),
      ),
    };
    return Padding(
      padding: EdgeInsets.only(bottom: widget.bottomPadding),
      child: Center(
        child: SingleChildScrollView(
          padding: const EdgeInsets.all(16),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            spacing: 12,
            children: [
              Semantics(
                liveRegion: true,
                child: Text(
                  message,
                  textAlign: TextAlign.center,
                  style: FlintText.style(size: 14, height: 1.5, color: p.fg),
                ),
              ),
              if (retry != null)
                FlintButton(label: '重试', tonal: true, onPressed: retry),
            ],
          ),
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) => FlintMenuSelectionScope(
    notifier: _hasSelection,
    child: _document ??= _buildDocument(),
  );

  Widget _buildDocument() {
    return ListenableBuilder(
      listenable: widget.session.compactionFeedback,
      builder: (context, _) {
        final p = FlintPalette.of(context);
        final session = widget.session;
        final count = session.length;
        if (count == 0 && session.compactionFeedback.value == null) {
          return _emptyState(p, session);
        }
        return LayoutBuilder(
          builder: (context, viewport) {
            final showRuler = count >= 2 && viewport.maxWidth >= 680;
            final inset = math.max(
              showRuler ? 40.0 : 16.0,
              (viewport.maxWidth - _columnWidth) / 2,
            );
            final entries = <_RulerEntry>[
              if (showRuler)
                for (var offset = 0; offset < count; offset++)
                  if (session[count - 1 - offset].userText.trim().isNotEmpty)
                    _RulerEntry(
                      offset: offset,
                      turnNumber: session[count - 1 - offset].number,
                      text: session[count - 1 - offset].userText.trim(),
                    ),
            ];
            return Stack(
              children: [
                SelectionArea(
                  onSelectionChanged: (content) {
                    _selectedText = content?.plainText ?? '';
                    _hasSelection.value = _selectedText.isNotEmpty;
                  },
                  contextMenuBuilder: (context, regionState) {
                    final palette = FlintPalette.of(context);
                    final selected = _selectedText;
                    final hasText = selected.trim().isNotEmpty;
                    final anchor = regionState.contextMenuAnchors.primaryAnchor;
                    final screen = MediaQuery.sizeOf(context);
                    final left = (anchor.dx - 80)
                        .clamp(12.0, math.max(12.0, screen.width - 260.0))
                        .toDouble();
                    final top = (anchor.dy - 48)
                        .clamp(12.0, math.max(12.0, screen.height - 56.0))
                        .toDouble();
                    return Stack(
                      children: [
                        Positioned(
                          left: left,
                          top: top,
                          child: Material(
                            color: palette.popover,
                            borderRadius: BorderRadius.circular(12),
                            child: Padding(
                              padding: const EdgeInsets.all(4),
                              child: Row(
                                mainAxisSize: MainAxisSize.min,
                                spacing: FlintButtonSize.toolbarGap,
                                children: [
                                  if (hasText)
                                    FlintButton(
                                      size: FlintButtonSize.toolbar,
                                      icon: FlintGlyph.copy,
                                      label: '复制',
                                      onPressed: () {
                                        unawaited(
                                          Clipboard.setData(
                                            ClipboardData(text: selected),
                                          ),
                                        );
                                        regionState.hideToolbar();
                                      },
                                    ),
                                  if (hasText &&
                                      widget.onQuoteSelection != null)
                                    FlintButton(
                                      size: FlintButtonSize.toolbar,
                                      key: const ValueKey(
                                        'selection-quote-btn',
                                      ),
                                      icon: FlintGlyph.quote,
                                      label: '引用',
                                      onPressed: () {
                                        regionState.hideToolbar();
                                        widget.onQuoteSelection!(selected);
                                      },
                                    ),
                                  FlintButton(
                                    size: FlintButtonSize.toolbar,
                                    label: '全选',
                                    onPressed: () => regionState.selectAll(
                                      SelectionChangedCause.toolbar,
                                    ),
                                  ),
                                ],
                              ),
                            ),
                          ),
                        ),
                      ],
                    );
                  },
                  child: FlintCodeScope(
                    onQuote: widget.onQuoteSelection == null
                        ? null
                        : (text) => widget.onQuoteSelection?.call(text),
                    onOpen: widget.onOpenFilePreview == null
                        ? null
                        : (code, language, path) => widget.onOpenFilePreview!(
                            InspectorFilePreview(
                              title: path ?? '$language 代码片段',
                              path: language == 'diff' ? null : path,
                              languageHint: language,
                              text: code,
                              isDiff: language == 'diff',
                            ),
                          ),
                    child: NotificationListener<ScrollNotification>(
                      onNotification: _onScroll,
                      child: RepaintBoundary(
                        child: NotificationListener<ScrollMetricsNotification>(
                          onNotification: (notification) {
                            if (notification.depth == 0 && !_returning) {
                              if (_follow) {
                                _followBottom();
                              } else {
                                _updateJump();
                              }
                            }
                            return false;
                          },
                          child: ListView.builder(
                            controller: _scroll,
                            // Each turn already has its own repaint boundary.
                            addRepaintBoundaries: false,
                            padding: EdgeInsets.fromLTRB(
                              inset,
                              16,
                              inset,
                              widget.bottomPadding,
                            ),
                            scrollCacheExtent: const ScrollCacheExtent.pixels(
                              320,
                            ),
                            itemCount: count + (session.pageFailed ? 1 : 0) + 1,
                            itemBuilder: (context, index) {
                              if (session.pageFailed && index == 0) {
                                return Padding(
                                  padding: const EdgeInsets.only(bottom: 16),
                                  child: Wrap(
                                    alignment: WrapAlignment.center,
                                    crossAxisAlignment:
                                        WrapCrossAlignment.center,
                                    spacing: 10,
                                    runSpacing: 6,
                                    children: [
                                      Semantics(
                                        liveRegion: true,
                                        child: Text(
                                          '历史记录加载失败',
                                          textAlign: TextAlign.center,
                                          style: FlintText.style(
                                            size: 13,
                                            color: p.fg,
                                          ),
                                        ),
                                      ),
                                      FlintButton(
                                        size: FlintButtonSize.compact,
                                        label: '重试',
                                        tonal: true,
                                        onPressed: () =>
                                            unawaited(session.older()),
                                      ),
                                    ],
                                  ),
                                );
                              }
                              final offset = session.pageFailed
                                  ? index - 1
                                  : index;
                              if (offset == count) {
                                return _CompactionRow(
                                  key: ObjectKey(session),
                                  session: session,
                                );
                              }
                              // SessionController stores newest turn at index 0.
                              final turn = session[count - 1 - offset];
                              final isHead = offset == count - 1;
                              final turnKey = _turnKeys.putIfAbsent(
                                turn.number,
                                GlobalKey.new,
                              );
                              return RepaintBoundary(
                                child: KeyedSubtree(
                                  key: turnKey,
                                  child: Padding(
                                    padding: const EdgeInsets.only(bottom: 24),
                                    child: _TurnSection(
                                      settings: widget.settings,
                                      key: ValueKey(
                                        '${turn.number}:${turn.turnId ?? ''}',
                                      ),
                                      session: session,
                                      turn: turn,
                                      isHead: isHead,
                                      orchestrating: widget.orchestrating,
                                      onOpenInspector:
                                          widget.onOpenInspector == null
                                          ? null
                                          : () =>
                                                widget.onOpenInspector?.call(),
                                      onOpenChanges:
                                          widget.onOpenChanges == null
                                          ? null
                                          : () => widget.onOpenChanges?.call(),
                                      onOpenFilePreview:
                                          widget.onOpenFilePreview == null
                                          ? null
                                          : _openPreview,
                                      receivedAt: _receivedAt[turn.number],
                                      onQuote: widget.onQuoteSelection == null
                                          ? null
                                          : (text) => widget.onQuoteSelection
                                                ?.call(text),
                                      onPromptRetry: widget.onRetry == null
                                          ? null
                                          : (text) =>
                                                widget.onRetry?.call(text),
                                      onRetry: isHead && widget.onRetry != null
                                          ? () => widget.onRetry!(turn.userText)
                                          : null,
                                    ),
                                  ),
                                ),
                              );
                            },
                          ),
                        ),
                      ),
                    ),
                  ),
                ),
                if (entries.length >= 2)
                  Positioned(
                    left: inset - 36,
                    top: 24,
                    bottom: math.max(24.0, widget.bottomPadding),
                    child: _UserTurnRuler(
                      entries: entries,
                      onSelect: (entry) => unawaited(
                        _jumpToTurn(entry.offset, count, entry.turnNumber),
                      ),
                    ),
                  ),
                Positioned(
                  right: inset,
                  bottom: math.min(
                    math.max(20.0, widget.bottomPadding - 12),
                    math.max(0.0, viewport.maxHeight - 36),
                  ),
                  child: ValueListenableBuilder(
                    valueListenable: _jump,
                    builder: (context, state, _) {
                      final button = state == _JumpState.hidden
                          ? null
                          : _JumpButton(
                              unread: state == _JumpState.unread,
                              onPressed: _returnToBottom,
                            );
                      if (MediaQuery.disableAnimationsOf(context)) {
                        return button ?? const SizedBox.shrink();
                      }
                      return AnimatedSwitcher(
                        duration: FlintMotion.fast,
                        switchInCurve: FlintMotion.easeOut,
                        layoutBuilder: (currentChild, previousChildren) =>
                            currentChild ?? const SizedBox.shrink(),
                        child: button,
                      );
                    },
                  ),
                ),
              ],
            );
          },
        );
      },
    );
  }
}

class _RulerEntry {
  const _RulerEntry({
    required this.offset,
    required this.turnNumber,
    required this.text,
  });

  final int offset;
  final int turnNumber;
  final String text;
}

class _UserTurnRuler extends StatefulWidget {
  const _UserTurnRuler({required this.entries, required this.onSelect});

  final List<_RulerEntry> entries;
  final ValueChanged<_RulerEntry> onSelect;

  @override
  State<_UserTurnRuler> createState() => _UserTurnRulerState();
}

class _UserTurnRulerState extends State<_UserTurnRuler> {
  int? _hovered;

  static (String, String?) _splitPreview(String raw) {
    final lines = raw
        .split('\n')
        .map((l) => l.trim())
        .where((l) => l.isNotEmpty)
        .toList();
    if (lines.isEmpty) return ('', null);
    final title = lines.first;
    final body = lines.length > 1 ? lines.skip(1).take(3).join('\n') : null;
    return (title, body);
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final reduced = MediaQuery.disableAnimationsOf(context);
    final entries = widget.entries;
    final count = entries.length;
    final hovered = _hovered != null && _hovered! < count ? _hovered : null;

    return LayoutBuilder(
      builder: (context, constraints) {
        final maxHeight = constraints.maxHeight;
        const tickSlot = 11.0;
        // Keep the compact shortcut group centered in the conversation area.
        // Only a very long history needs to consume the full available height.
        final totalHeight = math.min(maxHeight, count * tickSlot);
        final step = count <= 1 ? tickSlot : totalHeight / count;
        final rulerTop = (maxHeight - totalHeight) / 2;
        final previewTop = hovered == null
            ? 0.0
            : (rulerTop + hovered * step - 18.0)
                  .clamp(0.0, math.max(0.0, maxHeight - 110.0))
                  .toDouble();

        return SizedBox(
          width: hovered != null ? 320 : 28,
          height: maxHeight,
          child: Stack(
            clipBehavior: Clip.none,
            children: [
              Align(
                alignment: Alignment.centerLeft,
                child: MouseRegion(
                  onExit: (_) => setState(() => _hovered = null),
                  child: SizedBox(
                    key: const ValueKey('user-turn-ruler'),
                    width: 28,
                    height: totalHeight,
                    child: Column(
                      mainAxisSize: MainAxisSize.min,
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        for (var i = 0; i < count; i++)
                          SizedBox(
                            height: step,
                            width: 28,
                            child: MouseRegion(
                              cursor: SystemMouseCursors.click,
                              onEnter: (_) => setState(() => _hovered = i),
                              child: GestureDetector(
                                behavior: HitTestBehavior.opaque,
                                onTap: () => widget.onSelect(entries[i]),
                                child: Align(
                                  alignment: Alignment.centerLeft,
                                  child: AnimatedContainer(
                                    duration: reduced
                                        ? Duration.zero
                                        : const Duration(milliseconds: 140),
                                    curve: FlintMotion.easeOut,
                                    height: hovered == i ? 2.5 : 2.0,
                                    width: switch (hovered == null
                                        ? 99
                                        : (i - hovered).abs()) {
                                      0 => 20.0,
                                      1 => 14.0,
                                      2 => 10.5,
                                      _ => 7.0,
                                    },
                                    decoration: BoxDecoration(
                                      color: switch (hovered == null
                                          ? 99
                                          : (i - hovered).abs()) {
                                        0 => p.fg,
                                        1 => p.fg.withValues(alpha: 0.65),
                                        2 => p.muted.withValues(alpha: 0.6),
                                        _ => p.muted.withValues(alpha: 0.34),
                                      },
                                      borderRadius: BorderRadius.circular(1.5),
                                    ),
                                  ),
                                ),
                              ),
                            ),
                          ),
                      ],
                    ),
                  ),
                ),
              ),
              if (hovered != null)
                Positioned(
                  left: 34,
                  top: previewTop,
                  child: IgnorePointer(
                    child: Builder(
                      builder: (context) {
                        final (title, body) = _splitPreview(
                          entries[hovered].text,
                        );
                        return Container(
                          key: const ValueKey('user-turn-ruler-preview'),
                          constraints: const BoxConstraints(maxWidth: 276),
                          padding: const EdgeInsets.symmetric(
                            horizontal: 12,
                            vertical: 10,
                          ),
                          decoration: BoxDecoration(
                            color: p.popover,
                            borderRadius: BorderRadius.circular(10),
                          ),
                          child: Column(
                            mainAxisSize: MainAxisSize.min,
                            crossAxisAlignment: CrossAxisAlignment.start,
                            spacing: 4,
                            children: [
                              Text(
                                title,
                                maxLines: 2,
                                overflow: TextOverflow.ellipsis,
                                style: FlintText.style(
                                  size: 13,
                                  weight: FontWeight.w600,
                                  color: p.fg,
                                  height: 1.4,
                                ),
                              ),
                              if (body != null && body.isNotEmpty)
                                Text(
                                  body,
                                  maxLines: 3,
                                  overflow: TextOverflow.ellipsis,
                                  style: FlintText.style(
                                    size: 12,
                                    color: p.muted,
                                    height: 1.45,
                                  ),
                                ),
                            ],
                          ),
                        );
                      },
                    ),
                  ),
                ),
            ],
          ),
        );
      },
    );
  }
}

class _JumpButton extends StatelessWidget {
  const _JumpButton({required this.unread, required this.onPressed});

  final bool unread;
  final VoidCallback onPressed;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return DecoratedBox(
      key: const ValueKey('transcript-jump'),
      decoration: BoxDecoration(
        color: p.elevated,
        borderRadius: BorderRadius.circular(20),
      ),
      child: Stack(
        children: [
          FlintButton(
            icon: FlintGlyph.arrowDown,
            tooltip: '回到底部',
            label: unread ? '有新内容' : '回到底部',
            padding: const EdgeInsets.symmetric(horizontal: 16),
            onPressed: onPressed,
          ),
          if (unread)
            Positioned(
              right: 6,
              top: 6,
              child: IgnorePointer(
                child: Semantics(
                  label: '有新消息',
                  liveRegion: true,
                  child: _PulseDot(color: p.fg),
                ),
              ),
            ),
        ],
      ),
    );
  }
}

class _CompactionRow extends StatefulWidget {
  const _CompactionRow({super.key, required this.session});
  final SessionController session;

  @override
  State<_CompactionRow> createState() => _CompactionRowState();
}

class _CompactionRowState extends State<_CompactionRow> {
  CompactionFeedback? _last;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final session = widget.session;
    return ValueListenableBuilder(
      valueListenable: session.compactionFeedback,
      builder: (context, feedback, _) {
        if (feedback != null) _last = feedback;
        final item = feedback ?? _last;
        final running = item?.state == CompactionState.running;
        final retry =
            item?.state == CompactionState.partial ||
            item?.state == CompactionState.failed;
        return FlintAccordion(
          expanded: feedback != null,
          child: item == null
              ? const SizedBox.shrink()
              : SelectionContainer.disabled(
                  child: Container(
                    padding: const EdgeInsets.symmetric(
                      horizontal: 12,
                      vertical: 10,
                    ),
                    decoration: BoxDecoration(
                      color: p.surface,
                      borderRadius: BorderRadius.circular(12),
                    ),
                    child: Row(
                      spacing: 8,
                      children: [
                        if (running)
                          FlintSpinner(size: 13, strokeWidth: 1.5, color: p.fg)
                        else
                          FlintIcon(
                            item.state == CompactionState.completed
                                ? FlintGlyph.check
                                : FlintGlyph.spark,
                            size: 14,
                            color: p.muted,
                          ),
                        Expanded(
                          child: Semantics(
                            liveRegion: true,
                            child: Column(
                              crossAxisAlignment: CrossAxisAlignment.start,
                              spacing: 4,
                              children: [
                                Text(
                                  item.message,
                                  style: FlintText.style(
                                    size: 13,
                                    weight: FontWeight.w500,
                                    color: p.fg,
                                  ),
                                ),
                                if (running)
                                  Text(
                                    '正在整理上下文摘要，历史原文将完整保留',
                                    style: FlintText.style(
                                      size: 12,
                                      color: p.muted,
                                    ),
                                  ),
                              ],
                            ),
                          ),
                        ),
                        if (retry)
                          ValueListenableBuilder(
                            valueListenable: session.generating,
                            builder: (context, _, _) => FlintButton(
                              size: FlintButtonSize.compact,
                              label: '重试',

                              tonal: true,
                              onPressed: session.canCompact
                                  ? session.compactContext
                                  : null,
                              disabledTooltip: runningHint('重试压缩'),
                            ),
                          ),
                        if (!running)
                          FlintButton(
                            size: FlintButtonSize.compact,
                            icon: FlintGlyph.close,
                            tooltip: '关闭压缩提示',
                            onPressed: session.dismissCompaction,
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

class _TurnSection extends StatelessWidget {
  const _TurnSection({
    super.key,
    required this.session,
    this.settings,
    required this.turn,
    required this.isHead,
    required this.orchestrating,
    this.onOpenInspector,
    this.onOpenChanges,
    this.onOpenFilePreview,
    this.onRetry,
    this.receivedAt,
    this.onQuote,
    this.onPromptRetry,
  });

  final DesktopSettings? settings;
  final SessionController session;
  final HistoryTurn turn;
  final bool isHead;
  final bool orchestrating;
  final VoidCallback? onOpenInspector;
  final VoidCallback? onOpenChanges;
  final ValueChanged<InspectorFilePreview>? onOpenFilePreview;
  final VoidCallback? onRetry;
  final DateTime? receivedAt;
  final ValueChanged<String>? onQuote;
  final ValueChanged<String>? onPromptRetry;

  @override
  Widget build(BuildContext context) {
    final live = session.activity(turn);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 14,
      children: [
        if (turn.userText.isNotEmpty)
          _UserPrompt(
            text: turn.userText,
            number: turn.number,
            receivedAt: receivedAt,
            session: session,
            onQuote: onQuote,
            onRetry: onPromptRetry,
          ),
        Padding(
          padding: const EdgeInsets.symmetric(horizontal: 16),
          child: live != null
              ? _LiveTurnBody(
                  settings: settings,
                  session: session,
                  turn: turn,
                  live: live,
                  isHead: isHead,
                  orchestrating: orchestrating,
                  onOpenInspector: onOpenInspector,
                  onOpenChanges: onOpenChanges,
                  onOpenFilePreview: onOpenFilePreview,
                  onRetry: onRetry,
                )
              : _HistoryTurnBody(
                  isHead: isHead,
                  session: session,
                  turn: turn,
                  onOpenChanges: onOpenChanges,
                  onOpenFilePreview: onOpenFilePreview,
                  onRetry: onRetry,
                ),
        ),
      ],
    );
  }
}

class _UserPrompt extends StatefulWidget {
  const _UserPrompt({
    required this.text,
    required this.number,
    required this.session,
    this.receivedAt,
    this.onQuote,
    this.onRetry,
  });

  final String text;
  final int number;
  final SessionController session;
  final DateTime? receivedAt;
  final ValueChanged<String>? onQuote;
  final ValueChanged<String>? onRetry;

  @override
  State<_UserPrompt> createState() => _UserPromptState();
}

class _UserPromptState extends State<_UserPrompt> {
  bool _hovered = false;
  bool _expanded = false;
  bool _copied = false;

  bool get _isLong =>
      widget.text.length > 320 || '\n'.allMatches(widget.text).length >= 6;

  String get _preview {
    final excerpt = widget.text.characters.take(260).toString();
    final lines = excerpt.split('\n');
    if (lines.length > 5) {
      return '${lines.take(5).join('\n')}…';
    }
    return excerpt.length < widget.text.length ? '$excerpt…' : excerpt;
  }

  Future<void> _copy() async {
    await Clipboard.setData(ClipboardData(text: widget.text));
    if (!mounted) return;
    setState(() => _copied = true);
    await Future<void>.delayed(const Duration(milliseconds: 1100));
    if (mounted) setState(() => _copied = false);
  }

  void _retry() {
    if (widget.session.generating.value == null) {
      widget.onRetry?.call(widget.text);
    }
  }

  List<({FlintGlyph icon, String label, VoidCallback run})> get _actions => [
    (
      icon: _copied ? FlintGlyph.check : FlintGlyph.copy,
      label: _copied ? '已复制' : '复制',
      run: _copy,
    ),
    if (widget.onQuote != null)
      (
        icon: FlintGlyph.quote,
        label: '引用',
        run: () => widget.onQuote!(widget.text),
      ),
    if (widget.onRetry != null && widget.session.generating.value == null)
      (icon: FlintGlyph.refresh, label: '重试', run: _retry),
  ];

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final collapsible = _isLong;
    final time = widget.receivedAt;
    final caption = time == null
        ? '你 · 第 ${widget.number} 轮'
        : '你 · ${time.hour.toString().padLeft(2, '0')}:${time.minute.toString().padLeft(2, '0')}';
    final text = Text(
      collapsible && !_expanded ? _preview : widget.text,
      textAlign: TextAlign.start,
      style: FlintText.body.copyWith(color: p.fg),
    );
    return MouseRegion(
      onEnter: (_) => setState(() => _hovered = true),
      onExit: (_) => setState(() => _hovered = false),
      child: FlintContextMenu(
        items: [
          for (final action in _actions)
            FlintContextMenuItem(
              label: action.label,
              icon: action.icon,
              onSelected: action.run,
            ),
        ],
        child: Container(
          key: ValueKey('prompt-${widget.number}'),
          padding: const EdgeInsets.fromLTRB(16, 11, 12, 8),
          decoration: BoxDecoration(
            color: p.surface,
            borderRadius: BorderRadius.circular(10),
          ),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            spacing: 6,
            children: [
              if (collapsible)
                AnimatedSize(
                  duration: FlintMotion.resolve(
                    context,
                    FlintMotion.accordionOpen,
                  ),
                  reverseDuration: FlintMotion.resolve(
                    context,
                    FlintMotion.accordionClose,
                  ),
                  curve: FlintMotion.easeOut,
                  alignment: Alignment.topLeft,
                  child: text,
                )
              else
                text,
              SelectionContainer.disabled(
                child: SizedBox(
                  height: FlintButtonSize.compact.height,
                  child: Row(
                    spacing: 6,
                    children: [
                      Expanded(
                        child: Text(
                          caption,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: FlintText.style(
                            size: 11.5,
                            weight: FontWeight.w500,
                            color: p.muted,
                          ),
                        ),
                      ),
                      if (collapsible)
                        _QuietLink(
                          label: _expanded ? '收起' : '展开全文',
                          onTap: () => setState(() => _expanded = !_expanded),
                        ),
                      if (_hovered || _copied)
                        ValueListenableBuilder(
                          valueListenable: widget.session.generating,
                          builder: (context, _, _) => Row(
                            mainAxisSize: MainAxisSize.min,
                            children: [
                              for (final action in _actions)
                                FlintButton(
                                  size: FlintButtonSize.compact,
                                  icon: action.icon,
                                  tooltip: action.label,
                                  onPressed: action.run,
                                ),
                            ],
                          ),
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
  }
}

class _AssistantReply extends StatelessWidget {
  const _AssistantReply({
    super.key,
    required this.text,
    this.streaming = false,
  });

  final String text;
  final bool streaming;

  @override
  Widget build(BuildContext context) {
    final quote = context
        .dependOnInheritedWidgetOfExactType<FlintCodeScope>()
        ?.onQuote;
    return FlintContextMenu(
      items: [
        FlintContextMenuItem(
          label: '复制回复',
          icon: FlintGlyph.copy,
          onSelected: () => Clipboard.setData(ClipboardData(text: text)),
        ),
        if (quote != null)
          FlintContextMenuItem(
            label: '引用回复',
            icon: FlintGlyph.quote,
            onSelected: () => quote(text),
          ),
      ],
      child: FlintMarkdown(text: text, streaming: streaming),
    );
  }
}

class _HistoryTurnBody extends StatelessWidget {
  final bool isHead;

  const _HistoryTurnBody({
    required this.isHead,
    required this.session,
    required this.turn,
    this.onOpenChanges,
    this.onOpenFilePreview,
    this.onRetry,
  });

  final SessionController session;
  final HistoryTurn turn;
  final VoidCallback? onOpenChanges;
  final ValueChanged<InspectorFilePreview>? onOpenFilePreview;
  final VoidCallback? onRetry;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final errorMsg = _friendlyAskStateError(turn.askState);
    final changes = _TurnChanges(turn, null, session.liveChangesFor(turn));
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 10,
      children: [
        if (isHead &&
            turn.askState == AskState.streaming &&
            turn.assistantText.trim().isEmpty &&
            changes.extraTools.isEmpty &&
            errorMsg == null)
          const _DurationHeader(label: '正在思考…', running: true),
        if (changes.extraTools.isNotEmpty)
          _HistoryArtifactsGroup(
            session: session,
            turn: turn,
            items: changes.extraTools,
            onOpenFilePreview: onOpenFilePreview,
          ),
        if (turn.assistantText.isNotEmpty)
          _AssistantReply(text: turn.assistantText),
        if (changes.files.isNotEmpty)
          _TurnChangesCard(
            changes: changes,
            session: session,
            turn: turn,
            onReview: onOpenChanges,
            onOpenFilePreview: onOpenFilePreview,
          ),
        if (errorMsg != null)
          _ErrorNotice(
            message: errorMsg,
            palette: p,
            onRetry: turn.userText.trim().isNotEmpty ? onRetry : null,
          ),
      ],
    );
  }
}

class _LiveTurnBody extends StatefulWidget {
  const _LiveTurnBody({
    required this.session,
    this.settings,
    required this.turn,
    required this.live,
    required this.isHead,
    required this.orchestrating,
    this.onOpenInspector,
    this.onOpenChanges,
    this.onOpenFilePreview,
    this.onRetry,
  });

  final DesktopSettings? settings;
  final SessionController session;
  final HistoryTurn turn;
  final TurnActivity live;
  final bool isHead;
  final bool orchestrating;
  final VoidCallback? onOpenInspector;
  final VoidCallback? onOpenChanges;
  final ValueChanged<InspectorFilePreview>? onOpenFilePreview;
  final VoidCallback? onRetry;

  @override
  State<_LiveTurnBody> createState() => _LiveTurnBodyState();
}

class _LiveTurnBodyState extends State<_LiveTurnBody> {
  late Listenable _merged;
  PayloadApprovalRequested? _lastApproval;
  PayloadWorktreeUpdated? _lastWorktree;
  String? _lastError;
  _TurnChanges? _changes;
  int _changeRevision = -1;
  int _artifactRevision = -1;
  bool _animateFirstReply = false;

  @override
  void initState() {
    super.initState();
    _merged = Listenable.merge([
      widget.live,
      widget.live.activeBlock,
      widget.live.metaRevision,
      widget.session.reviewRevision,
      widget.session.artifactRevision,
    ]);
  }

  @override
  void didUpdateWidget(_LiveTurnBody oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.turn != widget.turn || oldWidget.live != widget.live) {
      _changes = null;
    }
    if (oldWidget.live != widget.live || oldWidget.session != widget.session) {
      _animateFirstReply = false;
      _lastApproval = null;
      _lastWorktree = null;
      _lastError = null;
      _merged = Listenable.merge([
        widget.live,
        widget.live.activeBlock,
        widget.live.metaRevision,
        widget.session.reviewRevision,
        widget.session.artifactRevision,
      ]);
    }
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final live = widget.live;
    final turn = widget.turn;
    final session = widget.session;

    return ListenableBuilder(
      listenable: _merged,
      builder: (context, _) {
        final durationLabel = _formatDuration(live.workflowDurationMs);
        final running =
            widget.isHead &&
            !live.terminal &&
            live.error == null &&
            live.approvals.isEmpty &&
            (live.state == TaskState.running ||
                live.state == TaskState.planning ||
                live.state == TaskState.verifying ||
                (turn.askState == AskState.streaming &&
                    live.state != TaskState.awaitingApproval &&
                    live.state != TaskState.awaitingPlanApproval &&
                    live.state != TaskState.awaitingReview &&
                    live.state != TaskState.paused));
        final timeline = live.timeline;
        final segments = _segmentTimeline(timeline);
        final hasTimelineText = segments.any((s) => s.textStage != null);
        final publishedText = turn.assistantText;
        final trimmedPublished = publishedText.trim();
        final approval = widget.isHead ? session.approval : null;
        if (approval != null) _lastApproval = approval;
        if (live.worktree case final tree?) _lastWorktree = tree;
        final errText = _friendlyError(live.error, live.state, turn.askState);
        if (errText != null) _lastError = errText;

        if (_changeRevision != live.metaRevision.value ||
            _artifactRevision != session.artifactRevision.value) {
          _changeRevision = live.metaRevision.value;
          _artifactRevision = session.artifactRevision.value;
          _changes = null;
        }
        final changes = _changes ??= _TurnChanges(
          turn,
          live,
          session.liveChangesFor(turn),
        );

        final firstWorkflowIdx = segments.indexWhere((s) => s.workflow != null);
        final waiting =
            widget.isHead &&
            running &&
            firstWorkflowIdx < 0 &&
            !hasTimelineText &&
            trimmedPublished.isEmpty &&
            errText == null;
        final hasWorkflowStages = firstWorkflowIdx >= 0;
        // Only rely on interleaved timeline text when still streaming OR when
        // timeline text actually captured the full authoritative answer (never
        // drop a final answer when a whitespace delta arrived before snapshot).
        final timelineCoversPublished =
            trimmedPublished.isEmpty ||
            (hasTimelineText &&
                timeline
                        .where((s) => s.kind == WorkflowStageKind.text)
                        .map((s) => s.text)
                        .join()
                        .trim()
                        .length >=
                    trimmedPublished.length);
        final renderInterleavedText =
            trimmedPublished.isEmpty ||
            (hasWorkflowStages && timelineCoversPublished);

        _animateFirstReply |= waiting;
        final body = Column(
          key: ValueKey(waiting),
          crossAxisAlignment: CrossAxisAlignment.stretch,
          spacing: 10,
          children: [
            if (live.steps.isNotEmpty)
              FlintPlanCard(
                key: ObjectKey(live),
                activity: live,
                executorName: _actorName(
                  widget.settings,
                  live,
                  ModelRole.executor,
                  live.executorModel,
                ),
                steps: live.steps.values.toList(growable: false),
                toolCount: live.tools.length,
                durationLabel: durationLabel,
                running: running,
              ),
            if (waiting)
              _DurationHeader(
                label: switch (live.activeRole) {
                  ModelRole.planner => '主力规划正在思考…',
                  ModelRole.executor when widget.orchestrating => '执行模型正在处理…',
                  _ => '正在思考…',
                },
                running: true,
              )
            else if (firstWorkflowIdx < 0 &&
                live.steps.isEmpty &&
                durationLabel != null)
              _DurationHeader(label: '用时 $durationLabel', running: false),
            for (var i = 0; i < segments.length; i++)
              if (segments[i].workflow case final wfStages?)
                _WorkflowGroupCard(
                  settings: widget.settings,
                  key: ValueKey('wf-group-$i'),
                  changes: changes,
                  session: session,
                  turn: turn,
                  live: live,
                  stages: wfStages,
                  durationLabel: i == firstWorkflowIdx ? durationLabel : null,
                  running: running && i == segments.length - 1,
                  turnTerminal: live.terminal,
                  onOpenFilePreview: widget.onOpenFilePreview,
                )
              else if (segments[i].textStage case final textStage?)
                if (renderInterleavedText)
                  _AssistantReply(
                    key: ValueKey('text-$i'),
                    text: textStage.text.toString(),
                    streaming:
                        !live.terminal && identical(textStage, timeline.last),
                  ),
            // Render authoritative publishedText whenever history finished
            // without live text deltas OR when a plain text reply (no tools or
            // thinking stages) transitions from streaming timeline to snapshot.
            if (publishedText.isNotEmpty &&
                (!hasTimelineText || !renderInterleavedText))
              _AssistantReply(text: publishedText),
            if (changes.extraTools.isNotEmpty)
              _HistoryArtifactsGroup(
                session: session,
                turn: turn,
                items: changes.extraTools,
                onOpenFilePreview: widget.onOpenFilePreview,
              ),
            if (changes.files.isNotEmpty)
              _TurnChangesCard(
                changes: changes,
                session: session,
                turn: turn,
                onReview: widget.onOpenChanges ?? widget.onOpenInspector,
                onOpenFilePreview: widget.onOpenFilePreview,
              ),
            if (live.terminal && live.summary != null)
              _TurnCostFooter(live: live),
            if (_lastWorktree != null)
              FlintAccordion(
                expanded: live.worktree != null,
                child: _TurnWorktree(tree: live.worktree ?? _lastWorktree!),
              ),
            if (_lastApproval != null)
              FlintAccordion(
                expanded: approval != null,
                child: FlintApprovalCard(
                  key: ObjectKey(approval ?? _lastApproval),
                  session: session,
                  request: approval ?? _lastApproval!,
                  onOpenInspector: widget.onOpenInspector,
                ),
              ),
            if (_lastError != null)
              FlintAccordion(
                expanded: errText != null,
                child: _ErrorNotice(
                  message: errText ?? _lastError!,
                  palette: p,
                  onRetry:
                      live.terminal &&
                          turn.userText.trim().isNotEmpty &&
                          errText != null
                      ? widget.onRetry
                      : null,
                ),
              ),
          ],
        );
        return _animateFirstReply
            ? FlintSlideSwitch(distance: 3, child: body)
            : body;
      },
    );
  }
}

class _TimelineSegment {
  const _TimelineSegment.workflow(this.workflow) : textStage = null;
  const _TimelineSegment.text(this.textStage) : workflow = null;

  final List<WorkflowStage>? workflow;
  final WorkflowStage? textStage;
}

List<_TimelineSegment> _segmentTimeline(List<WorkflowStage> timeline) {
  final out = <_TimelineSegment>[];
  var run = <WorkflowStage>[];
  void flush() {
    if (run.isNotEmpty) {
      out.add(_TimelineSegment.workflow(run));
      run = <WorkflowStage>[];
    }
  }

  for (final stage in timeline) {
    if (stage.kind == WorkflowStageKind.text) {
      if (stage.text.toString().trim().isEmpty) continue;
      flush();
      out.add(_TimelineSegment.text(stage));
    } else {
      if (stage.kind == WorkflowStageKind.thinking &&
          stage.text.toString().trim().isEmpty) {
        continue;
      }
      if (stage.kind == WorkflowStageKind.tools && stage.callIds.isEmpty) {
        continue;
      }
      run.add(stage);
    }
  }
  flush();
  return out;
}

String? _pendingCommandId(SessionController session, TurnActivity live) {
  if (live != session.head) return null;
  final id = session.approval?.callId;
  if (id == null || !live.toolIsRunning(id)) return null;
  return live.toolDisplayName(id) == 'run_workspace_command' ? id : null;
}

/// Keep reasoning and tool batches together until the next prose segment.
class _WorkflowGroupCard extends StatefulWidget {
  final _TurnChanges changes;
  const _WorkflowGroupCard({
    super.key,
    required this.changes,
    required this.session,
    this.settings,
    required this.turn,
    required this.live,
    required this.stages,
    required this.durationLabel,
    required this.running,
    required this.turnTerminal,
    this.onOpenFilePreview,
  });

  final DesktopSettings? settings;
  final SessionController session;
  final HistoryTurn turn;
  final TurnActivity live;
  final List<WorkflowStage> stages;
  final String? durationLabel;
  final bool running;
  final bool turnTerminal;
  final ValueChanged<InspectorFilePreview>? onOpenFilePreview;

  @override
  State<_WorkflowGroupCard> createState() => _WorkflowGroupCardState();
}

String? _actorName(
  DesktopSettings? settings,
  TurnActivity live,
  ModelRole? role,
  String? model,
) {
  final usage = live.usage.values
      .where((u) => u.role == role && u.model == model)
      .firstOrNull;
  if (usage == null) return model;
  if (usage.provider == 'local-cli') {
    return settings?.cliEngines.where((p) => p.id == model).firstOrNull?.name ??
        'CLI · $model';
  }
  return settings?.models
          .where((m) => m.modelId == model && m.providerId == usage.provider)
          .firstOrNull
          ?.displayName ??
      model;
}

class _WorkflowGroupCardState extends State<_WorkflowGroupCard> {
  bool? _userExpanded;
  bool _hovered = false;

  bool get _expanded {
    if (_userExpanded case final expanded?) return expanded;
    if (widget.turnTerminal) return false;
    if (widget.running &&
        (widget.stages.last.kind == WorkflowStageKind.thinking ||
            widget.stages.last.callIds.length > 1 &&
                !widget.stages.last.callIds.any(widget.live.toolIsRunning))) {
      return true;
    }
    // Keep the pending command visible while the workflow spinner is stopped.
    final id = _pendingCommandId(widget.session, widget.live);
    return id != null && widget.stages.any((s) => s.callIds.contains(id));
  }

  bool get _hasMultipleActors {
    (ModelRole?, String?)? first;
    for (final s in widget.stages) {
      if (s.role == null && s.model == null) continue;
      final actor = (s.role, s.model);
      first ??= actor;
      if (first != actor) return true;
    }
    return false;
  }

  String _actorLabel(ModelRole? role, String? model) {
    final prefix = switch (role) {
      ModelRole.planner => '主力规划',
      ModelRole.executor => '执行模型',
      ModelRole.summarizer => '摘要模型',
      null => null,
    };
    if (prefix != null && model != null && model.isNotEmpty) {
      return '$prefix · ${_actorName(widget.settings, widget.live, role, model)}';
    }
    return prefix ?? model ?? '';
  }

  String? _pairLabel() {
    String? name(ModelRole role) {
      final entry = widget.live.usage.values
          .where((u) => u.role == role)
          .firstOrNull;
      return _actorName(widget.settings, widget.live, role, entry?.model);
    }

    final planner = name(ModelRole.planner);
    final executor = name(ModelRole.executor);
    return planner == null || executor == null ? null : '$planner → $executor';
  }

  // Usage reservations can switch roles before the new actor emits a delta.
  bool get _changingActor {
    final previous = widget.stages.last;
    return widget.running &&
        previous.role != null &&
        widget.live.activeRole != null &&
        !previous.sameActor(widget.live.activeRole, widget.live.activeModel);
  }

  String _headerTitle() {
    var thinkCount = 0;
    var toolCalls = 0;
    for (final s in widget.stages) {
      if (s.kind == WorkflowStageKind.thinking) thinkCount++;
      if (s.kind == WorkflowStageKind.tools) toolCalls += s.callIds.length;
    }
    final multi = _hasMultipleActors;
    final activeActor = _actorLabel(
      widget.live.activeRole,
      widget.live.activeModel,
    );
    final parts = <String>[
      if (widget.durationLabel case final d?)
        '用时 $d'
      else if (_changingActor)
        widget.live.activeRole == ModelRole.planner ? '主力规划正在思考…' : '执行模型正在处理…'
      else if (widget.running)
        if (multi && activeActor.isNotEmpty)
          '$activeActor 正在执行…'
        else if (widget.stages.last.kind != WorkflowStageKind.thinking)
          '正在执行…',
      if (multi && !widget.running)
        if (_pairLabel() case final pair?) '双模型协作 · $pair' else '多角色协作',
      if (thinkCount > 0) '$thinkCount 次思考',
      if (toolCalls > 0) '$toolCalls 项工具活动',
    ];
    return parts.isEmpty ? '工作流详情' : parts.join(' · ');
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final latest = widget.stages.last.callIds.lastOrNull;
    final singleThought =
        widget.running &&
        !_changingActor &&
        widget.stages.length == 1 &&
        latest == null &&
        _expanded;
    void toggle() => setState(() => _userExpanded = !_expanded);
    return DecoratedBox(
      decoration: BoxDecoration(
        color: p.surface,
        borderRadius: BorderRadius.circular(9),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (!_expanded && latest != null)
            _ToolActivityRow(
              key: ValueKey('summary-$latest'),
              session: widget.session,
              turn: widget.turn,
              live: widget.live,
              callId: latest,
              change: widget.changes.byCall[latest],
              onOpenFilePreview: widget.onOpenFilePreview,
              summary: _headerTitle(),
              multipleCalls: widget.stages
                  .expand((s) => s.callIds)
                  .skip(1)
                  .isNotEmpty,
              onExpandGroup: toggle,
            )
          else if (!singleThought)
            SelectionContainer.disabled(
              child: MouseRegion(
                cursor: SystemMouseCursors.click,
                onEnter: (_) => setState(() => _hovered = true),
                onExit: (_) => setState(() => _hovered = false),
                child: GestureDetector(
                  behavior: HitTestBehavior.opaque,
                  onTap: toggle,
                  child: AnimatedContainer(
                    duration: FlintMotion.resolve(context, FlintMotion.fast),
                    curve: FlintMotion.easeOut,
                    padding: const EdgeInsets.symmetric(
                      horizontal: 12,
                      vertical: 7,
                    ),
                    decoration: BoxDecoration(
                      color: _hovered
                          ? p.hover
                          : p.hover.withValues(alpha: 0.0),
                      borderRadius: BorderRadius.circular(12),
                    ),
                    child: Row(
                      spacing: 8,
                      children: [
                        if (widget.running && widget.durationLabel == null)
                          _PulseDot(color: p.fg)
                        else
                          FlintIcon(
                            FlintGlyph.spark,
                            size: 13.5,
                            color: _hovered || _expanded ? p.fg : p.muted,
                          ),
                        Expanded(
                          child: Text(
                            _headerTitle(),
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: FlintText.style(
                              size: 13,
                              weight: FontWeight.w500,
                              color: _hovered || _expanded ? p.fg : p.muted,
                            ),
                          ),
                        ),
                        AnimatedRotation(
                          turns: _expanded ? 0.25 : 0.0,
                          duration: FlintMotion.resolve(
                            context,
                            FlintMotion.fast,
                          ),
                          curve: FlintMotion.easeOut,
                          child: FlintIcon(
                            FlintGlyph.chevronRight,
                            size: 13,
                            color: _hovered || _expanded ? p.fg : p.muted,
                          ),
                        ),
                      ],
                    ),
                  ),
                ),
              ),
            ),
          FlintAccordion(
            expanded: _expanded,
            child: ConstrainedBox(
              constraints: const BoxConstraints(maxHeight: 420),
              child: Padding(
                padding: singleThought
                    ? const EdgeInsets.all(3)
                    : const EdgeInsets.fromLTRB(12, 0, 12, 10),
                child: CustomScrollView(
                  primary: false,
                  shrinkWrap: true,
                  slivers: [
                    for (final (i, stage) in widget.stages.indexed) ...[
                      if (_hasMultipleActors &&
                          (stage.role != null || stage.model != null) &&
                          (i == 0 ||
                              !stage.sameActor(
                                widget.stages[i - 1].role,
                                widget.stages[i - 1].model,
                              )))
                        SliverToBoxAdapter(
                          child: Padding(
                            padding: EdgeInsets.only(
                              top: i == 0 ? 2 : 10,
                              bottom: 4,
                            ),
                            child: _ModelActorBanner(
                              role: stage.role,
                              model: _actorName(
                                widget.settings,
                                widget.live,
                                stage.role,
                                stage.model,
                              ),
                              active:
                                  widget.running &&
                                  !_changingActor &&
                                  i == widget.stages.length - 1,
                            ),
                          ),
                        )
                      else if (i > 0)
                        const SliverToBoxAdapter(child: SizedBox(height: 6)),
                      switch (stage.kind) {
                        WorkflowStageKind.thinking => _ThinkingStage(
                          key: ObjectKey(stage),
                          stage: stage,
                          showCount: singleThought,
                          active:
                              widget.running &&
                              !_changingActor &&
                              i == widget.stages.length - 1,
                        ),
                        WorkflowStageKind.tools => SliverToBoxAdapter(
                          key: ObjectKey(stage),
                          child: _ToolBatchStage(
                            changes: widget.changes,
                            session: widget.session,
                            turn: widget.turn,
                            live: widget.live,
                            stage: stage,
                            isLatest: i == widget.stages.length - 1,
                            turnTerminal: widget.turnTerminal,
                            onOpenFilePreview: widget.onOpenFilePreview,
                          ),
                        ),
                        WorkflowStageKind.text => const SliverToBoxAdapter(),
                      },
                    ],
                  ],
                ),
              ),
            ),
          ),
        ],
      ),
    );
  }
}

class _ModelActorBanner extends StatelessWidget {
  const _ModelActorBanner({
    required this.role,
    required this.model,
    required this.active,
  });

  final ModelRole? role;
  final String? model;
  final bool active;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final roleLabel = switch (role) {
      ModelRole.planner => '主力规划',
      ModelRole.executor => '执行模型',
      ModelRole.summarizer => '摘要模型',
      null => '模型执行',
    };
    final icon = role == ModelRole.planner ? FlintGlyph.plan : FlintGlyph.bolt;
    return SelectionContainer.disabled(
      child: Row(
        spacing: 6,
        children: [
          Flexible(
            flex: 4,
            child: Container(
              padding: const EdgeInsets.symmetric(horizontal: 7, vertical: 2.5),
              decoration: BoxDecoration(
                color: active ? p.active : p.hover,
                borderRadius: BorderRadius.circular(6),
              ),
              child: Row(
                mainAxisSize: MainAxisSize.min,
                spacing: 5,
                children: [
                  if (active)
                    FlintSpinner(size: 11, strokeWidth: 1.4, color: p.fg)
                  else
                    FlintIcon(icon, size: 11.5, color: p.fg),
                  Text(
                    roleLabel,
                    style: FlintText.style(
                      size: 11.5,
                      weight: FontWeight.w600,
                      color: p.fg,
                    ),
                  ),
                  if (model != null && model!.isNotEmpty)
                    Flexible(
                      child: Tooltip(
                        message: model!,
                        child: Text(
                          model!,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: FlintText.style(
                            size: 11.5,
                            color: p.muted,
                            monospace: true,
                          ),
                        ),
                      ),
                    ),
                ],
              ),
            ),
          ),
        ],
      ),
    );
  }
}

class _DurationHeader extends StatelessWidget {
  const _DurationHeader({required this.label, required this.running});
  final String label;
  final bool running;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return SelectionContainer.disabled(
      child: Row(
        mainAxisSize: MainAxisSize.min,
        spacing: 7,
        children: [
          if (running) FlintSpinner(size: 13, strokeWidth: 1.5, color: p.muted),
          Text(label, style: FlintText.style(size: 13, color: p.muted)),
        ],
      ),
    );
  }
}

class _ThinkingStage extends StatefulWidget {
  const _ThinkingStage({
    super.key,
    required this.stage,
    required this.active,
    required this.showCount,
  });

  final bool showCount;

  final WorkflowStage stage;
  final bool active;

  @override
  State<_ThinkingStage> createState() => _ThinkingStageState();
}

class _ThinkingStageState extends State<_ThinkingStage> {
  bool get _expanded => widget.stage.expandedOverride ?? false;

  void _toggle() {
    setState(() => widget.stage.expandedOverride = !_expanded);
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final content = widget.stage.text.toString().trim();
    if (content.isEmpty) return const SliverToBoxAdapter();
    final label = widget.active ? '正在思考…' : '思考过程 · ${content.length} 字';
    final foreground = WidgetStateProperty.resolveWith<Color>(
      (states) =>
          _expanded || states.contains(WidgetState.hovered) ? p.fg : p.muted,
    );

    // Limit pinning to this thought so the next tool or title can push it off.
    return SliverMainAxisGroup(
      slivers: [
        PinnedHeaderSliver(
          child: SelectionContainer.disabled(
            child: FlintFocusRing(
              child: TextButton(
                onPressed: _toggle,
                style: ButtonStyle(
                  animationDuration: FlintMotion.resolve(
                    context,
                    FlintMotion.fast,
                  ),
                  mouseCursor: const WidgetStatePropertyAll(
                    SystemMouseCursors.click,
                  ),
                  minimumSize: const WidgetStatePropertyAll(Size(48, 28)),
                  tapTargetSize: MaterialTapTargetSize.shrinkWrap,
                  visualDensity: VisualDensity.standard,
                  padding: const WidgetStatePropertyAll(
                    EdgeInsets.symmetric(horizontal: 10, vertical: 5),
                  ),
                  shape: WidgetStatePropertyAll(
                    RoundedRectangleBorder(
                      borderRadius: BorderRadius.circular(8),
                    ),
                  ),
                  overlayColor: const WidgetStatePropertyAll(
                    Colors.transparent,
                  ),
                  backgroundColor: WidgetStateProperty.resolveWith((states) {
                    if (states.contains(WidgetState.pressed)) return p.pressed;
                    return states.contains(WidgetState.hovered)
                        ? p.hover
                        : p.surface;
                  }),
                  side: const WidgetStatePropertyAll(BorderSide.none),
                  foregroundColor: foreground,
                  iconColor: foreground,
                ),
                child: Semantics(
                  expanded: _expanded,
                  child: Row(
                    spacing: 6,
                    children: [
                      if (widget.active) _PulseDot(color: p.muted),
                      Flexible(
                        child: Text(
                          label,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: FlintText.style(size: 13),
                        ),
                      ),
                      if (widget.showCount)
                        Text(
                          '1 次思考',
                          style: FlintText.style(size: 12, color: p.muted),
                        ),
                      if (_expanded)
                        ExcludeSemantics(
                          child: Text('收起', style: FlintText.style(size: 13)),
                        ),
                      AnimatedRotation(
                        turns: _expanded ? 0.25 : 0.0,
                        duration: FlintMotion.resolve(
                          context,
                          FlintMotion.fast,
                        ),
                        curve: FlintMotion.easeOut,
                        child: const FlintIcon(
                          FlintGlyph.chevronRight,
                          size: 13,
                        ),
                      ),
                    ],
                  ),
                ),
              ),
            ),
          ),
        ),
        SliverToBoxAdapter(
          child: FlintAccordion(
            expanded: _expanded,
            child: Container(
              margin: const EdgeInsets.only(top: 4, bottom: 4, left: 4),
              padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
              decoration: BoxDecoration(
                color: p.bg,
                borderRadius: BorderRadius.circular(8),
              ),
              child: DefaultTextStyle.merge(
                style: FlintText.style(size: 13, height: 1.55, color: p.muted),
                child: FlintMarkdown(
                  text: content,
                  streaming: widget.active,
                  compact: true,
                ),
              ),
            ),
          ),
        ),
      ],
    );
  }
}

/// Batch summary with individually inspectable calls.
class _ToolBatchStage extends StatefulWidget {
  final _TurnChanges changes;
  const _ToolBatchStage({
    required this.changes,
    required this.session,
    required this.turn,
    required this.live,
    required this.stage,
    required this.isLatest,
    required this.turnTerminal,
    this.onOpenFilePreview,
  });

  final SessionController session;
  final HistoryTurn turn;
  final TurnActivity live;
  final WorkflowStage stage;
  final bool isLatest;
  final bool turnTerminal;
  final ValueChanged<InspectorFilePreview>? onOpenFilePreview;

  @override
  State<_ToolBatchStage> createState() => _ToolBatchStageState();
}

class _ToolBatchStageState extends State<_ToolBatchStage> {
  bool _hovered = false;

  bool get _hasRunning => widget.stage.callIds.any(widget.live.toolIsRunning);

  bool get _waitingForCommand {
    final id = _pendingCommandId(widget.session, widget.live);
    return id != null && widget.stage.callIds.contains(id);
  }

  bool get _expanded =>
      widget.stage.expandedOverride ??
      (_waitingForCommand ||
          (_hasRunning && widget.isLatest && !widget.turnTerminal));

  void _toggle() {
    setState(() => widget.stage.expandedOverride = !_expanded);
  }

  String _summaryTitle() {
    final ids = widget.stage.callIds;
    if (ids.isEmpty) return '工具活动';
    if (_waitingForCommand) return '有命令等待审批';
    var reads = 0;
    final edits = <String>{};
    var searches = 0;
    var commands = 0;
    var skipped = 0;
    var others = 0;
    var running = 0;
    for (final id in ids) {
      if (widget.live.toolIsRunning(id)) running++;
      final kind = _classifyTool(
        widget.live.toolDisplayName(id),
        path: widget.changes.byCall[id]?.path ?? widget.live.toolDetail(id),
      );
      switch (kind) {
        case _ToolCategory.read:
          reads++;
        case _ToolCategory.edit:
        case _ToolCategory.create:
        case _ToolCategory.delete:
          if (widget.live.toolCompletion(id)?.success == true) {
            edits.add(widget.changes.byCall[id]?.path ?? id);
          } else {
            others++;
          }
        case _ToolCategory.search:
          searches++;
        case _ToolCategory.command:
          if (widget.live.toolDisplayName(id) == 'run_workspace_command' &&
              _commandRefusal(widget.live.toolInlineOutput(id)) != null) {
            skipped++;
          } else {
            commands++;
          }
        case _ToolCategory.other:
          others++;
      }
    }
    if (running > 0) {
      return '正在调用 $running 项工具（共 ${ids.length} 项）';
    }
    final parts = <String>[
      if (reads > 0) '已读取 $reads 项',
      if (searches > 0) '已搜索 $searches 次',
      if (edits.isNotEmpty) '已修改 ${edits.length} 个文件',
      if (commands > 0) '已运行 $commands 条命令',
      if (skipped > 0) '$skipped 条命令未运行',
      if (others > 0) '已执行 $others 项工具',
    ];
    return parts.isEmpty ? '已执行 ${ids.length} 项工具' : parts.join(' · ');
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final ids = widget.stage.callIds;
    if (ids.isEmpty) return const SizedBox.shrink();

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        SelectionContainer.disabled(
          child: MouseRegion(
            cursor: SystemMouseCursors.click,
            onEnter: (_) => setState(() => _hovered = true),
            onExit: (_) => setState(() => _hovered = false),
            child: GestureDetector(
              behavior: HitTestBehavior.opaque,
              onTap: _toggle,
              child: AnimatedContainer(
                duration: FlintMotion.resolve(context, FlintMotion.fast),
                curve: FlintMotion.easeOut,
                constraints: const BoxConstraints(minHeight: 28),
                padding: const EdgeInsets.symmetric(
                  horizontal: 10,
                  vertical: 5,
                ),
                decoration: BoxDecoration(
                  color: _hovered ? p.hover : p.elevated,
                  borderRadius: BorderRadius.circular(8),
                ),
                child: Row(
                  mainAxisSize: MainAxisSize.min,
                  spacing: 6,
                  children: [
                    if (_hasRunning && !_waitingForCommand)
                      _PulseDot(color: p.muted),
                    Flexible(
                      child: Text(
                        _summaryTitle(),
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: FlintText.style(
                          size: 13,
                          color: _hovered || _expanded ? p.fg : p.muted,
                        ),
                      ),
                    ),
                    AnimatedRotation(
                      turns: _expanded ? 0.25 : 0.0,
                      duration: FlintMotion.resolve(context, FlintMotion.fast),
                      curve: FlintMotion.easeOut,
                      child: FlintIcon(
                        FlintGlyph.chevronRight,
                        size: 13,
                        color: _hovered || _expanded ? p.fg : p.muted,
                      ),
                    ),
                  ],
                ),
              ),
            ),
          ),
        ),
        FlintAccordion(
          expanded: _expanded,
          child: Padding(
            padding: const EdgeInsets.only(top: 4, bottom: 2),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 5,
              children: [
                for (final callId in ids)
                  _ToolActivityRow(
                    key: ValueKey('call-$callId'),
                    change: widget.changes.byCall[callId],
                    session: widget.session,
                    turn: widget.turn,
                    live: widget.live,
                    callId: callId,
                    onOpenFilePreview: widget.onOpenFilePreview,
                  ),
              ],
            ),
          ),
        ),
      ],
    );
  }
}

String? _commandRefusal(String? output) => switch (output) {
  'Operation refused: ApprovalRejected' => '未获本次授权，命令未运行。',
  'Operation refused: UnknownImpact' => '程序不可用或不符合执行策略，命令未运行。',
  final String reason when reason.startsWith('Operation refused: ') =>
    '当前权限不允许执行这条命令。',
  'invalid workspace-relative path' ||
  'use a workspace directory without links' ||
  'File or directory not found.' => '请选择工作区内已有的目录，不能使用链接。',
  'native read requires a regular non-link file' => '请指定工作区内的普通文件，不能使用链接。',
  'Command requires an authorized executor.' => '当前任务未获执行权限。',
  'Unknown tool or invalid tool arguments.' ||
  'invalid command or execution limits' ||
  'command arguments are too large' => '命令参数或运行时间不符合要求。',
  _ => null,
};

/// Parse only the host's first line. Process output may itself contain
/// status-like text, and the event duration includes human approval time.
final class WorkspaceCommandOutput {
  WorkspaceCommandOutput._(this.exitCode, this.elapsed, this.body);

  final int exitCode;
  final String elapsed;
  final String body;
  static final _header = RegExp(
    r'^exit_code=(-?\d+) elapsed_ms=(\d+)\r?\nstdout:\r?\n',
  );

  static WorkspaceCommandOutput? parse(String? text) {
    if (text == null) return null;
    final match = _header.firstMatch(text);
    if (match == null) return null;
    final code = int.tryParse(match[1]!);
    if (code == null) return null;
    final body = text
        .substring(match.end)
        .replaceAll('\r\n', '\n')
        .replaceAll('[redacted sensitive output]', '〔已隐藏敏感内容〕')
        .replaceAll('[truncated]', '〔输出已截断〕');
    return WorkspaceCommandOutput._(code, match[2]!, body);
  }

  String get status => '退出码 $exitCode · 耗时 $elapsed 毫秒';
  String get streams => '标准输出\n${body.replaceFirst("\nstderr:\n", "\n错误输出\n")}';
  String get details => '$status\n$streams';

  String get summary {
    final lines = const LineSplitter()
        .convert(body)
        .map((s) => s.trim())
        .where((s) => s.isNotEmpty && s != 'stderr:');
    return lines.isEmpty ? '无输出' : lines.take(3).join(' · ');
  }
}

class _ToolActivityRow extends StatefulWidget {
  final _ChangedFile? change;
  const _ToolActivityRow({
    super.key,
    required this.change,
    required this.session,
    required this.turn,
    required this.live,
    required this.callId,
    this.onOpenFilePreview,
    this.summary,
    this.multipleCalls = false,
    this.onExpandGroup,
  });

  final SessionController session;
  final HistoryTurn turn;
  final TurnActivity live;
  final String callId;
  final String? summary;
  final bool multipleCalls;
  final VoidCallback? onExpandGroup;
  final ValueChanged<InspectorFilePreview>? onOpenFilePreview;

  @override
  State<_ToolActivityRow> createState() => _ToolActivityRowState();
}

class _ToolActivityRowState extends State<_ToolActivityRow> {
  bool _expanded = false;
  bool _hovered = false;
  bool _loading = false;
  String? _loadError;

  HistoryArtifact? _matchingArtifact() {
    if (widget.change?.artifact case final diff?) return diff;
    for (final a in widget.turn.artifacts) {
      if (a.callId == widget.callId) return a;
    }
    // During streaming the blob event can precede the history snapshot.
    final blob = widget.live.toolBlob(widget.callId);
    if (blob == null) return null;
    return HistoryArtifact(
      callId: widget.callId,
      kind: ArtifactKind.tool,
      body: HistoryBodyExternal(blob: blob),
    );
  }

  Future<void> _loadMore(HistoryArtifact item) async {
    if (_loading) return;
    setState(() {
      _loading = true;
      _loadError = null;
    });
    try {
      final offset = widget.session.artifactOffset(widget.turn, item);
      final page = await widget.session.readArtifact(
        widget.turn,
        item,
        offset: offset,
      );
      widget.session.cacheArtifactPage(
        widget.turn,
        item,
        offset: offset,
        text: page.text,
        nextOffset: page.nextOffset,
      );
    } on Object {
      if (mounted) _loadError = '读取工具输出失败';
    } finally {
      if (mounted) setState(() => _loading = false);
    }
  }

  void _toggle(HistoryArtifact? artifact) {
    final next = !_expanded;
    setState(() => _expanded = next);
    if (next &&
        artifact != null &&
        artifact.body is HistoryBodyExternal &&
        widget.session.loadedArtifactText(widget.turn, artifact) == null) {
      unawaited(_loadMore(artifact));
    }
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final live = widget.live;
    final name = live.toolDisplayName(widget.callId);
    final path = widget.change?.path;
    final raw = path == widget.callId
        ? null
        : path ?? live.toolDetail(widget.callId);
    final detail = raw == null ? null : _cleanDisplayPath(raw);
    final running = !live.terminal && live.toolIsRunning(widget.callId);
    final completion = live.toolCompletion(widget.callId);
    final inline = live.toolInlineOutput(widget.callId);
    final blob = live.toolBlob(widget.callId);
    final artifact = _matchingArtifact();
    final cat = _classifyTool(name, path: raw);
    final isCommand = cat == _ToolCategory.command;
    final refusal = isCommand ? _commandRefusal(inline) : null;
    final timedOut = isCommand && inline == 'Tool timed out.';
    final result = isCommand
        ? WorkspaceCommandOutput.parse(
            inline ??
                blob?.preview.value ??
                (artifact == null ? null : _previewText(artifact)),
          )
        : null;
    final duration = name == 'run_workspace_command'
        ? result?.elapsed
        : live.toolDurationMs(widget.callId);
    final failed =
        completion != null && !completion.success ||
        result != null && result.exitCode != 0;
    final patchFailure =
        failed && (name == 'apply_patch' || name == 'replace_in_file');
    final canShowDiff =
        !isCommand &&
        !patchFailure &&
        (widget.change != null ||
            artifact?.kind == ArtifactKind.diff ||
            inline?.startsWith('@@ ') == true ||
            inline?.startsWith('diff --git ') == true);
    final routed = name == 'cli_engine' || name == 'delegate_task';
    final failureColor = isCommand || patchFailure || routed
        ? p.fg
        : p.dangerFg;

    final awaitingApproval =
        isCommand && _pendingCommandId(widget.session, live) == widget.callId;
    final verb = awaitingApproval
        ? '等待审批'
        : refusal != null
        ? '未运行'
        : name == 'delegate_task'
        ? (running ? '正在委派' : '委派子任务')
        : _verbFor(cat, running);
    // A single file's delta isn't a total for a batch of calls.
    final delta = widget.multipleCalls
        ? null
        : widget.change?.delta ??
              (canShowDiff && inline != null ? countDiffLines(inline) : null);
    final hasDetails =
        (inline != null && inline.trim().isNotEmpty) ||
        blob != null ||
        artifact != null;
    final displayTarget = switch (name) {
      'run_workspace_command' => detail ?? '工作区命令',
      'set_plan_outline' => '设置计划总纲',
      'summarize_context' => '整理上下文摘要',
      'delegate_task' when detail != null => summarizePlanStep(detail).title,
      _ => _formatToolTarget(name, detail),
    };
    final summary = widget.summary;
    final badge = summary == null && _isFileTool(cat)
        ? fileTypeBadge(detail)
        : null;
    final rowIcon = _iconForTool(name, cat);
    final canOpen =
        widget.onOpenFilePreview != null &&
        (hasDetails || (widget.change != null && detail != null));
    void open() {
      final loaded = artifact == null
          ? null
          : widget.session.loadedArtifactText(widget.turn, artifact);
      final output =
          loaded ??
          (artifact == null ? null : _previewText(artifact)) ??
          inline ??
          blob?.preview.value ??
          '';
      widget.onOpenFilePreview!(
        InspectorFilePreview(
          title: displayTarget,
          path: isCommand ? null : detail,
          languageHint: isCommand ? null : detail,
          text: refusal ?? (isCommand ? output : _cleanDisplayPath(output)),
          isCommand: isCommand,
          isDiff: canShowDiff,
          turn: widget.turn,
          artifact: artifact,
        ),
      );
    }

    final toggle = widget.onExpandGroup ?? () => _toggle(artifact);
    final interactive = canOpen || hasDetails || summary != null;

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        SelectionContainer.disabled(
          child: MouseRegion(
            cursor: interactive
                ? SystemMouseCursors.click
                : SystemMouseCursors.basic,
            onEnter: (_) => setState(() => _hovered = true),
            onExit: (_) => setState(() => _hovered = false),
            child: GestureDetector(
              behavior: HitTestBehavior.opaque,
              onTap: canOpen
                  ? open
                  : interactive
                  ? toggle
                  : null,
              child: AnimatedContainer(
                duration: FlintMotion.resolve(context, FlintMotion.fast),
                padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 6),
                decoration: BoxDecoration(
                  color: _hovered && interactive
                      ? p.hover
                      : summary == null
                      ? p.bg
                      : p.surface,
                  borderRadius: BorderRadius.circular(8),
                ),
                child: Row(
                  spacing: 8,
                  children: [
                    FlintIcon(rowIcon, size: 14, color: p.muted),
                    if (running && !awaitingApproval) _PulseDot(color: p.fg),
                    Text(
                      verb,
                      style: FlintText.style(
                        size: 12.5,
                        color: failed && !isCommand ? failureColor : p.muted,
                      ),
                    ),
                    if (badge != null)
                      Container(
                        padding: const EdgeInsets.symmetric(
                          horizontal: 5,
                          vertical: 1.5,
                        ),
                        decoration: BoxDecoration(
                          color: p.active,
                          borderRadius: BorderRadius.circular(4),
                        ),
                        child: Text(
                          badge,
                          style: FlintText.style(
                            size: 10,
                            weight: FontWeight.w600,
                            color: p.fg,
                            monospace: true,
                          ),
                        ),
                      ),
                    Expanded(
                      child: Tooltip(
                        message: detail ?? name,
                        waitDuration: const Duration(milliseconds: 500),
                        child: Text(
                          displayTarget,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: FlintText.style(
                            size: 12.5,
                            weight: FontWeight.w500,
                            color: failed ? failureColor : p.fg,
                            monospace: true,
                          ),
                        ),
                      ),
                    ),
                    if (delta != null)
                      DiffDeltaBadges(
                        added: delta.added,
                        removed: delta.removed,
                      ),
                    if (failed && refusal == null)
                      Text(
                        timedOut ? '已超时' : '失败',
                        style: FlintText.style(
                          size: 11.5,
                          weight: FontWeight.w500,
                          color: failureColor,
                        ),
                      ),
                    if (blob != null && !isCommand && summary == null)
                      Text(
                        _formatBytes(blob.bytes.value),
                        style: FlintText.style(size: 11.5, color: p.muted),
                      ),
                    if (summary != null)
                      Flexible(
                        child: GestureDetector(
                          behavior: HitTestBehavior.opaque,
                          onTap: toggle,
                          child: Text(
                            summary,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: FlintText.style(size: 12, color: p.muted),
                          ),
                        ),
                      ),
                    if (duration != null &&
                        (summary == null || !summary.contains('用时')))
                      Text(
                        '${duration}ms',
                        style: FlintText.style(size: 11.5, color: p.muted),
                      ),
                    if (hasDetails || summary != null)
                      GestureDetector(
                        behavior: HitTestBehavior.opaque,
                        onTap: toggle,
                        child: SizedBox.square(
                          dimension: 22,
                          child: Center(
                            child: AnimatedRotation(
                              turns: _expanded ? 0.25 : 0.0,
                              duration: FlintMotion.resolve(
                                context,
                                FlintMotion.fast,
                              ),
                              curve: FlintMotion.easeOut,
                              child: FlintIcon(
                                FlintGlyph.chevronRight,
                                size: 13,
                                color: _hovered || _expanded ? p.fg : p.muted,
                              ),
                            ),
                          ),
                        ),
                      ),
                  ],
                ),
              ),
            ),
          ),
        ),
        if (summary == null && refusal != null && !_expanded)
          Padding(
            padding: const EdgeInsets.fromLTRB(8, 0, 8, 4),
            child: Text(
              refusal,
              style: FlintText.style(size: 12, color: p.muted),
            ),
          ),
        if (summary == null && result != null)
          Padding(
            padding: const EdgeInsets.fromLTRB(8, 0, 8, 4),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              spacing: 3,
              children: [
                Text(
                  result.status,
                  style: FlintText.style(
                    size: 12,
                    weight: FontWeight.w500,
                    color: p.fg,
                  ),
                ),
                if (!_expanded)
                  Text(
                    result.summary,
                    maxLines: 2,
                    overflow: TextOverflow.ellipsis,
                    style: FlintText.style(
                      size: 12,
                      color: p.muted,
                      monospace: true,
                    ),
                  ),
              ],
            ),
          ),
        if (summary == null && hasDetails)
          FlintAccordion(
            expanded: _expanded,
            child: Padding(
              padding: const EdgeInsets.only(left: 8, top: 4, bottom: 6),
              child: ListenableBuilder(
                listenable: widget.session.artifactRevision,
                builder: (context, _) {
                  if (artifact != null &&
                      artifact.body is HistoryBodyExternal) {
                    return _ExternalArtifactBody(
                      patchFailure: patchFailure,
                      session: widget.session,
                      turn: widget.turn,
                      item: artifact,
                      isCommand: isCommand,
                      languageHint: detail,
                      loading: _loading,
                      error: _loadError,
                      onLoadMore: () => _loadMore(artifact),
                      onOpenInInspector: canOpen ? open : null,
                    );
                  }
                  if (canShowDiff && artifact?.kind == ArtifactKind.diff) {
                    return Column(
                      crossAxisAlignment: CrossAxisAlignment.stretch,
                      spacing: 6,
                      children: [
                        FlintDiffView(
                          text: _previewText(artifact!),
                          maxHeight: 260,
                        ),
                        if (widget.onOpenFilePreview != null)
                          Align(
                            alignment: Alignment.centerRight,
                            child: FlintButton(
                              size: FlintButtonSize.compact,
                              icon: FlintGlyph.sidebarRight,
                              label: '在变更栏查看',
                              tonal: true,
                              onPressed: open,
                            ),
                          ),
                      ],
                    );
                  }
                  final body =
                      inline ??
                      switch (artifact?.body) {
                        HistoryBodyInline(:final text) => text.value,
                        _ => blob?.preview.value ?? '',
                      };
                  if (canShowDiff && countDiffLines(body) != null) {
                    return FlintDiffView(text: body, maxHeight: 260);
                  }
                  final cleaned =
                      result?.streams ??
                      refusal ??
                      (timedOut ? '命令已超时，相关进程已终止。' : _cleanDisplayPath(body));
                  return _OutputBox(
                    text: cleaned,
                    patchFailure: patchFailure,
                    languageHint: detail,
                    onOpenInInspector: canOpen ? open : null,
                  );
                },
              ),
            ),
          ),
      ],
    );
  }
}

/// Historical tool outputs without corresponding live events.
class _HistoryArtifactsGroup extends StatefulWidget {
  const _HistoryArtifactsGroup({
    required this.session,
    required this.turn,
    required this.items,
    this.onOpenFilePreview,
  });

  final SessionController session;
  final HistoryTurn turn;
  final List<HistoryArtifact> items;
  final ValueChanged<InspectorFilePreview>? onOpenFilePreview;

  @override
  State<_HistoryArtifactsGroup> createState() => _HistoryArtifactsGroupState();
}

class _HistoryArtifactsGroupState extends State<_HistoryArtifactsGroup> {
  bool _expanded = false;
  bool _hovered = false;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final items = widget.items;
    if (items.isEmpty) return const SizedBox.shrink();

    final summary = '已记录 ${items.length} 项工具活动';

    return DecoratedBox(
      decoration: BoxDecoration(
        color: p.surface,
        borderRadius: BorderRadius.circular(12),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          SelectionContainer.disabled(
            child: MouseRegion(
              cursor: SystemMouseCursors.click,
              onEnter: (_) => setState(() => _hovered = true),
              onExit: (_) => setState(() => _hovered = false),
              child: GestureDetector(
                behavior: HitTestBehavior.opaque,
                onTap: () => setState(() => _expanded = !_expanded),
                child: AnimatedContainer(
                  duration: FlintMotion.resolve(context, FlintMotion.fast),
                  curve: FlintMotion.easeOut,
                  padding: const EdgeInsets.symmetric(
                    horizontal: 12,
                    vertical: 9,
                  ),
                  decoration: BoxDecoration(
                    color: _hovered ? p.hover : p.hover.withValues(alpha: 0.0),
                    borderRadius: BorderRadius.circular(12),
                  ),
                  child: Row(
                    spacing: 6,
                    children: [
                      Expanded(
                        child: Text(
                          summary,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: FlintText.style(
                            size: 13,
                            weight: FontWeight.w500,
                            color: _hovered || _expanded ? p.fg : p.muted,
                          ),
                        ),
                      ),
                      AnimatedRotation(
                        turns: _expanded ? 0.25 : 0.0,
                        duration: FlintMotion.resolve(
                          context,
                          FlintMotion.fast,
                        ),
                        curve: FlintMotion.easeOut,
                        child: FlintIcon(
                          FlintGlyph.chevronRight,
                          size: 13,
                          color: _hovered || _expanded ? p.fg : p.muted,
                        ),
                      ),
                    ],
                  ),
                ),
              ),
            ),
          ),
          FlintAccordion(
            expanded: _expanded,
            child: Padding(
              padding: const EdgeInsets.fromLTRB(12, 0, 12, 10),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                spacing: 4,
                children: [
                  for (final item in items)
                    _HistoryArtifactRow(
                      key: ValueKey(
                        'hist-${widget.turn.number}-${item.callId}',
                      ),
                      session: widget.session,
                      turn: widget.turn,
                      item: item,
                      onOpenFilePreview: widget.onOpenFilePreview,
                    ),
                ],
              ),
            ),
          ),
        ],
      ),
    );
  }
}

class _HistoryArtifactRow extends StatefulWidget {
  final _ChangedFile? change;
  const _HistoryArtifactRow({
    super.key,
    this.change,
    required this.session,
    required this.turn,
    required this.item,
    this.onOpenFilePreview,
  });

  final SessionController session;
  final HistoryTurn turn;
  final HistoryArtifact item;
  final ValueChanged<InspectorFilePreview>? onOpenFilePreview;

  @override
  State<_HistoryArtifactRow> createState() => _HistoryArtifactRowState();
}

class _HistoryArtifactRowState extends State<_HistoryArtifactRow> {
  bool _hovered = false;
  bool _loading = false;
  String? _error;

  bool get _expanded =>
      widget.session.artifactExpanded(widget.turn, widget.item);

  Future<void> _loadMore() async {
    if (_loading) return;
    setState(() {
      _loading = true;
      _error = null;
    });
    try {
      final offset = widget.session.artifactOffset(widget.turn, widget.item);
      final page = await widget.session.readArtifact(
        widget.turn,
        widget.item,
        offset: offset,
      );
      widget.session.cacheArtifactPage(
        widget.turn,
        widget.item,
        offset: offset,
        text: page.text,
        nextOffset: page.nextOffset,
      );
    } on Object {
      if (mounted) _error = '读取失败';
    } finally {
      if (mounted) setState(() => _loading = false);
    }
  }

  void _toggle() {
    final next = !_expanded;
    widget.session.setArtifactExpanded(widget.turn, widget.item, next);
    setState(() {});
    if (next &&
        widget.item.body is HistoryBodyExternal &&
        widget.session.loadedArtifactText(widget.turn, widget.item) == null) {
      unawaited(_loadMore());
    }
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final item = widget.item;
    final inlineText = switch (item.body) {
      HistoryBodyInline(:final text) => text.value,
      HistoryBodyExternal() => null,
    };
    final externalBlob = switch (item.body) {
      HistoryBodyExternal(:final blob) => blob,
      HistoryBodyInline() => null,
    };
    final change = widget.change;
    final preview = inlineText ?? externalBlob!.preview.value;
    final isCommand = WorkspaceCommandOutput.parse(preview) != null;
    final isDiff =
        !isCommand &&
        (change != null ||
            item.kind == ArtifactKind.diff ||
            preview.startsWith('@@ ') ||
            preview.startsWith('diff --git '));
    final delta = change?.delta ?? (isDiff ? countDiffDelta(item) : null);
    void open() {
      final text =
          widget.session.loadedArtifactText(widget.turn, item) ?? preview;
      widget.onOpenFilePreview!(
        InspectorFilePreview(
          title: change?.path ?? item.callId,
          path: change?.path,
          languageHint: change?.path,
          text: isCommand ? text : _cleanDisplayPath(text),
          isDiff: isDiff,
          isCommand: isCommand,
          turn: widget.turn,
          artifact: item,
        ),
      );
    }

    final canOpen = widget.onOpenFilePreview != null;
    final badge = fileTypeBadge(change?.path);

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        SelectionContainer.disabled(
          child: MouseRegion(
            cursor: SystemMouseCursors.click,
            onEnter: (_) => setState(() => _hovered = true),
            onExit: (_) => setState(() => _hovered = false),
            child: GestureDetector(
              behavior: HitTestBehavior.opaque,
              onTap: canOpen ? open : _toggle,
              child: AnimatedContainer(
                duration: FlintMotion.resolve(context, FlintMotion.fast),
                constraints: const BoxConstraints(minHeight: 28),
                padding: const EdgeInsets.symmetric(
                  horizontal: 10,
                  vertical: 5,
                ),
                decoration: BoxDecoration(
                  color: _hovered ? p.hover : p.hover.withValues(alpha: 0.0),
                  borderRadius: BorderRadius.circular(8),
                ),
                child: Row(
                  spacing: 8,
                  children: [
                    if (change == null)
                      Text(
                        '输出',
                        style: FlintText.style(size: 12, color: p.muted),
                      )
                    else if (badge != null)
                      Container(
                        padding: const EdgeInsets.symmetric(
                          horizontal: 5,
                          vertical: 2,
                        ),
                        decoration: BoxDecoration(
                          color: p.bg,
                          borderRadius: BorderRadius.circular(4),
                        ),
                        child: Text(
                          badge,
                          style: FlintText.style(
                            size: 10,
                            weight: FontWeight.w600,
                            color: p.fg,
                            monospace: true,
                          ),
                        ),
                      )
                    else
                      FlintIcon(FlintGlyph.fileCode, size: 14, color: p.muted),
                    Expanded(
                      child: Text(
                        change?.path ?? item.callId,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: FlintText.style(
                          size: 12,
                          weight: FontWeight.w500,
                          color: p.fg,
                          monospace: true,
                        ),
                      ),
                    ),
                    if (delta != null)
                      DiffDeltaBadges(
                        added: delta.added,
                        removed: delta.removed,
                      ),
                    if (externalBlob != null)
                      Text(
                        _formatBytes(externalBlob.bytes.value),
                        style: FlintText.style(size: 11, color: p.muted),
                      ),
                    if (canOpen)
                      FlintButton(
                        size: FlintButtonSize.compact,
                        icon: _expanded
                            ? FlintGlyph.chevronDown
                            : FlintGlyph.chevronRight,
                        tooltip: _expanded ? '收起预览' : '展开预览',
                        onPressed: _toggle,
                      )
                    else
                      AnimatedRotation(
                        turns: _expanded ? 0.25 : 0.0,
                        duration: FlintMotion.resolve(
                          context,
                          FlintMotion.fast,
                        ),
                        curve: FlintMotion.easeOut,
                        child: FlintIcon(
                          FlintGlyph.chevronRight,
                          size: 12,
                          color: _hovered || _expanded ? p.fg : p.muted,
                        ),
                      ),
                  ],
                ),
              ),
            ),
          ),
        ),
        FlintAccordion(
          expanded: _expanded,
          child: Padding(
            padding: const EdgeInsets.only(left: 8, top: 4, bottom: 6),
            child: ListenableBuilder(
              listenable: widget.session.artifactRevision,
              builder: (context, _) {
                if (inlineText != null) {
                  return isDiff &&
                          (item.kind == ArtifactKind.diff ||
                              countDiffLines(inlineText) != null)
                      ? FlintDiffView(text: inlineText, maxHeight: 240)
                      : _OutputBox(
                          text: isCommand
                              ? WorkspaceCommandOutput.parse(inlineText)!
                                    .details
                              : _cleanDisplayPath(inlineText),
                          languageHint: change?.path,
                          onOpenInInspector: canOpen ? open : null,
                        );
                }
                return _ExternalArtifactBody(
                  session: widget.session,
                  turn: widget.turn,
                  item: item,
                  isCommand: isCommand,
                  languageHint: change?.path,
                  loading: _loading,
                  error: _error,
                  onLoadMore: _loadMore,
                  onOpenInInspector: canOpen ? open : null,
                );
              },
            ),
          ),
        ),
      ],
    );
  }
}

class _ExternalArtifactBody extends StatelessWidget {
  const _ExternalArtifactBody({
    this.patchFailure = false,
    required this.session,
    required this.turn,
    required this.item,
    this.isCommand = false,
    this.languageHint,
    required this.loading,
    required this.error,
    required this.onLoadMore,
    this.onOpenInInspector,
  });

  final SessionController session;
  final bool patchFailure;
  final HistoryTurn turn;
  final HistoryArtifact item;
  final bool isCommand;
  final String? languageHint;
  final bool loading;
  final String? error;
  final VoidCallback onLoadMore;
  final VoidCallback? onOpenInInspector;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final loaded = session.loadedArtifactText(turn, item);
    final complete = session.artifactComplete(turn, item);
    final full = session.artifactCacheFull(turn, item);
    final blob = (item.body as HistoryBodyExternal).blob;
    final display = loaded ?? blob.preview.value;
    final result = isCommand ? WorkspaceCommandOutput.parse(display) : null;

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 6,
      children: [
        if (!isCommand &&
            !patchFailure &&
            (item.kind == ArtifactKind.diff || countDiffLines(display) != null))
          FlintDiffView(text: display, maxHeight: 240)
        else
          _OutputBox(
            text: result?.streams ?? display,
            patchFailure: patchFailure,
            languageHint: languageHint,
            onOpenInInspector: onOpenInInspector,
          ),
        SelectionContainer.disabled(
          child: Wrap(
            crossAxisAlignment: WrapCrossAlignment.center,
            alignment: WrapAlignment.spaceBetween,
            runSpacing: 6,
            spacing: 10,
            children: [
              Text(
                isCommand
                    ? (full
                          ? '已达预览上限'
                          : complete
                          ? '输出已全部加载'
                          : '已显示部分输出')
                    : full
                    ? '已达单次预览上限（512 KiB）'
                    : complete
                    ? '已加载全部（${_formatBytes(blob.bytes.value)}）'
                    : '总计 ${_formatBytes(blob.bytes.value)}',
                style: FlintText.style(size: 11.5, color: p.muted),
              ),
              if (error != null)
                Text(
                  error!,
                  style: FlintText.style(size: 11.5, color: p.dangerFg),
                ),
              if (!complete && !full)
                FlintButton(
                  size: FlintButtonSize.compact,
                  label: loading ? '读取中…' : '继续读取',
                  tonal: true,
                  onPressed: loading ? null : onLoadMore,
                ),
            ],
          ),
        ),
      ],
    );
  }
}

final _numberedCodeLine = RegExp(r'^\s*(\d+):\s?(.*)$');

/// Renders syntax-highlighted code with a crisp non-wrapping two-column line
/// gutter whenever lines carry `N: code` prefixes (e.g. `read_lines`), plus
/// clean horizontal scrolling so long lines never wrap into line numbers.
Widget buildFlintCodeBody({
  required BuildContext context,
  required String text,
  String? languageHint,
  double fontSize = 12,
}) {
  final p = FlintPalette.of(context);
  final dark = Theme.of(context).brightness == Brightness.dark;
  final lang = inferLanguageFromPath(languageHint);
  if (text.isEmpty) {
    return Text(
      '（无输出）',
      style: FlintText.code.copyWith(fontSize: fontSize, color: p.muted),
    );
  }
  final rawLines = text.split('\n');
  final trimmedEnd = rawLines.length > 1 && rawLines.last.isEmpty
      ? rawLines.length - 1
      : rawLines.length;
  final displayLines = rawLines.sublist(0, trimmedEnd);
  final nonEmpty = displayLines.where((l) => l.trim().isNotEmpty).toList();
  final numbered =
      nonEmpty.isNotEmpty &&
      nonEmpty.every((l) => _numberedCodeLine.hasMatch(l));

  final nums = <String>[];
  final codes = <String>[];
  if (numbered) {
    for (final line in displayLines) {
      final m = _numberedCodeLine.firstMatch(line);
      if (m != null) {
        nums.add(m.group(1)!);
        codes.add(m.group(2)!);
      } else {
        nums.add('');
        codes.add(line);
      }
    }
  } else {
    for (var i = 0; i < displayLines.length; i++) {
      nums.add('${i + 1}');
      codes.add(displayLines[i]);
    }
  }
  final maxDigits = nums.fold<int>(2, (m, n) => n.length > m ? n.length : m);
  final gutterWidth =
      maxDigits * MediaQuery.textScalerOf(context).scale(fontSize) + 12;
  final strut = StrutStyle.fromTextStyle(
    FlintText.code.copyWith(fontSize: fontSize, height: 1.55),
    forceStrutHeight: true,
  );
  final codeJoined = codes.join('\n');
  return Row(
    crossAxisAlignment: CrossAxisAlignment.start,
    children: [
      SelectionContainer.disabled(
        child: Container(
          width: gutterWidth,
          padding: const EdgeInsets.only(right: 10),
          child: Text(
            nums.join('\n'),
            strutStyle: strut,
            textAlign: TextAlign.right,
            style: FlintText.code.copyWith(
              fontSize: fontSize,
              height: 1.55,
              color: p.muted.withValues(alpha: 0.65),
            ),
          ),
        ),
      ),
      Expanded(
        child: SingleChildScrollView(
          scrollDirection: Axis.horizontal,
          primary: false,
          padding: const EdgeInsets.symmetric(horizontal: 12),
          child: lang != null
              ? Text.rich(
                  buildHighlightedCodeSpan(
                    codeJoined,
                    language: lang,
                    dark: dark,
                    palette: p,
                    fontSize: fontSize,
                    height: 1.55,
                  ),
                  strutStyle: strut,
                  softWrap: false,
                )
              : Text(
                  codeJoined,
                  strutStyle: strut,
                  softWrap: false,
                  style: FlintText.code.copyWith(
                    fontSize: fontSize,
                    height: 1.55,
                    color: p.fg,
                  ),
                ),
        ),
      ),
    ],
  );
}

/// Summarize only what the tool returned. In particular, a patch mismatch
/// may supply the expected text and a range, but no actual file contents.
class _PatchDiagnostic extends StatelessWidget {
  const _PatchDiagnostic({required this.text});

  final String text;
  static final _hunk = RegExp(
    r'\bhunk\b"?\s*[:=]?\s*#?(\d+)',
    caseSensitive: false,
  );
  static final _location = RegExp(
    r'\b(target[ _-]+)?line(s)?(?:[ _-]+number)?\b"?\s*[:=#]?\s*'
    r'(\d+(?:-\d+| \(x\d+\))?(?:, *\d+(?:-\d+| \(x\d+\))?)*)',
    caseSensitive: false,
  );
  static final _values = RegExp(
    r'\b(expected first line|expected here|expected|actual|got|(?<!not )found)\b"?'
    r'\s*[:=]?\s*("(?:[^"\\]|\\.)*"|[^,;\r\n}]+?(?=[,;\r\n}]|$| +(?:actual|got|found)\b))',
    caseSensitive: false,
  );
  static final _counts = RegExp(
    r'expected (\d+) replacements, found (\d+) matches|(\d+) matches, expected (\d+)',
    caseSensitive: false,
  );

  @override
  Widget build(BuildContext context) {
    final sample = text.substring(0, math.min(text.length, 4096));
    // Quoted source snippets can themselves contain "line 123" or counts.
    final metadata = sample.replaceAllMapped(
      _values,
      (m) => m[2]!.startsWith('"') ? '' : m[0]!,
    );
    final hunk = _hunk.firstMatch(metadata)?[1];
    final rows = <String, String>{};
    if (hunk != null) rows['补丁块'] = 'Hunk #$hunk';
    for (final match in _location.allMatches(metadata)) {
      final range = match[1] != null && match[2] != null;
      rows[range ? '上下文' : '定位'] ??= '第 ${match[3]} 行';
    }
    final counts = _counts.firstMatch(metadata);
    if (counts != null) {
      rows['预期'] = '${counts[1] ?? counts[4]} 次替换';
      rows['实际'] = '${counts[2] ?? counts[3]} 处匹配';
    } else {
      for (final match in _values.allMatches(sample)) {
        final label = switch (match[1]!.toLowerCase()) {
          'expected first line' => '预期首行',
          'expected here' || 'expected' => '预期',
          _ => '实际',
        };
        final value = match[2]!.trim();
        if (value.isNotEmpty) rows[label] = value;
      }
    }
    if (rows.isEmpty || (rows.length == 1 && rows.containsKey('实际'))) {
      return const SizedBox.shrink();
    }
    final p = FlintPalette.of(context);
    final code = FlintText.code.copyWith(fontSize: 12, color: p.fg);
    return Container(
      key: const ValueKey('patch-diagnostic'),
      padding: const EdgeInsets.all(10),
      decoration: BoxDecoration(color: p.bg),
      child: Column(
        spacing: 5,
        children: [
          for (final row in rows.entries)
            Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                SizedBox(
                  width: 72,
                  child: Text(row.key, style: code.copyWith(color: p.muted)),
                ),
                Expanded(
                  child: Text(
                    row.value,
                    maxLines: 2,
                    overflow: TextOverflow.ellipsis,
                    style: row.key == '定位'
                        ? code.copyWith(fontWeight: FontWeight.w600)
                        : code,
                  ),
                ),
              ],
            ),
        ],
      ),
    );
  }
}

class _OutputBox extends StatefulWidget {
  const _OutputBox({
    required this.text,
    this.patchFailure = false,
    this.languageHint,
    this.onOpenInInspector,
  });
  final String text;
  final bool patchFailure;
  final String? languageHint;
  final VoidCallback? onOpenInInspector;

  @override
  State<_OutputBox> createState() => _OutputBoxState();
}

class _OutputBoxState extends State<_OutputBox> {
  bool _copied = false;

  Future<void> _copy() async {
    await Clipboard.setData(ClipboardData(text: widget.text));
    if (!mounted) return;
    setState(() => _copied = true);
    await Future<void>.delayed(const Duration(milliseconds: 1200));
    if (mounted) setState(() => _copied = false);
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final dark = Theme.of(context).brightness == Brightness.dark;
    final lang = inferLanguageFromPath(widget.languageHint);
    final hint = widget.languageHint?.trim();
    final headerLabel = (hint != null && hint.isNotEmpty)
        ? _formatToolTarget(hint, hint)
        : lang?.toUpperCase();

    return ClipRRect(
      borderRadius: BorderRadius.circular(10),
      child: DecoratedBox(
        decoration: BoxDecoration(
          color: dark ? p.bg : p.popover,
          borderRadius: BorderRadius.circular(10),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          mainAxisSize: MainAxisSize.min,
          children: [
            if (widget.text.isNotEmpty &&
                (headerLabel != null ||
                    lang != null ||
                    widget.onOpenInInspector != null))
              DecoratedBox(
                decoration: BoxDecoration(color: p.elevated),
                child: Padding(
                  padding: const EdgeInsets.symmetric(
                    horizontal: 10,
                    vertical: 5,
                  ),
                  child: Row(
                    spacing: 6,
                    children: [
                      if (lang != null)
                        Flexible(
                          child: Text(
                            lang.toUpperCase(),
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: FlintText.style(
                              size: 10.5,
                              weight: FontWeight.w600,
                              color: p.muted,
                              monospace: true,
                            ),
                          ),
                        ),
                      if (headerLabel != null &&
                          headerLabel.toLowerCase() != lang?.toLowerCase())
                        Expanded(
                          child: Text(
                            headerLabel,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: FlintText.style(
                              size: 11.5,
                              color: p.muted,
                              monospace: true,
                            ),
                          ),
                        )
                      else
                        const Spacer(),
                      if (widget.onOpenInInspector != null)
                        FlintButton(
                          size: FlintButtonSize.compact,
                          icon: FlintGlyph.sidebarRight,
                          label: '侧栏查看',
                          tooltip: '在右侧检查器展开查看完整内容',
                          onPressed: widget.onOpenInInspector,
                        ),
                      FlintButton(
                        size: FlintButtonSize.compact,
                        icon: _copied ? FlintGlyph.check : FlintGlyph.copy,
                        label: _copied ? '已复制' : '复制',
                        onPressed: _copy,
                      ),
                    ],
                  ),
                ),
              ),
            if (widget.patchFailure) _PatchDiagnostic(text: widget.text),
            ConstrainedBox(
              constraints: const BoxConstraints(maxHeight: 260),
              child: SingleChildScrollView(
                padding: EdgeInsets.symmetric(
                  vertical: 10,
                  horizontal: widget.patchFailure ? 10 : 0,
                ),
                child: Align(
                  alignment: Alignment.topLeft,
                  child: widget.patchFailure
                      ? Text(
                          widget.text,
                          style: FlintText.code.copyWith(
                            fontSize: 12,
                            color: p.muted,
                          ),
                        )
                      : buildFlintCodeBody(
                          context: context,
                          text: widget.text,
                          languageHint: widget.languageHint,
                        ),
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }
}

class _ErrorNotice extends StatelessWidget {
  const _ErrorNotice({
    required this.message,
    required this.palette,
    this.onRetry,
  });
  final String message;
  final FlintPalette palette;
  final VoidCallback? onRetry;

  @override
  Widget build(BuildContext context) => DecoratedBox(
    decoration: BoxDecoration(
      color: palette.dangerBg,
      borderRadius: BorderRadius.circular(12),
    ),
    child: Padding(
      padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 10),
      child: Row(
        spacing: 12,
        children: [
          Expanded(
            child: Text(
              message,
              style: FlintText.style(size: 13, color: palette.dangerFg),
            ),
          ),
          if (onRetry != null)
            FlintButton(
              size: FlintButtonSize.compact,
              icon: FlintGlyph.refresh,
              label: '重试',
              tonal: true,
              onPressed: onRetry,
            ),
        ],
      ),
    ),
  );
}

class _QuietLink extends StatefulWidget {
  const _QuietLink({required this.label, required this.onTap, this.icon});
  final String label;
  final FlintGlyph? icon;
  final VoidCallback onTap;

  @override
  State<_QuietLink> createState() => _QuietLinkState();
}

class _QuietLinkState extends State<_QuietLink> {
  bool _hovered = false;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return MouseRegion(
      cursor: SystemMouseCursors.click,
      onEnter: (_) => setState(() => _hovered = true),
      onExit: (_) => setState(() => _hovered = false),
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: widget.onTap,
        child: Container(
          constraints: BoxConstraints(
            minHeight: FlintButtonSize.compact.height,
          ),
          padding: const EdgeInsets.symmetric(horizontal: 10),
          child: Row(
            mainAxisSize: MainAxisSize.min,
            spacing: 6,
            children: [
              if (widget.icon case final g?)
                FlintIcon(g, size: 14, color: _hovered ? p.fg : p.muted),
              Flexible(
                child: Text(
                  widget.label,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: FlintText.style(
                    size: 12,
                    color: _hovered ? p.fg : p.muted,
                  ),
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

class _PulseDot extends StatefulWidget {
  const _PulseDot({required this.color});
  final Color color;

  @override
  State<_PulseDot> createState() => _PulseDotState();
}

class _PulseDotState extends State<_PulseDot>
    with SingleTickerProviderStateMixin {
  late final _ctrl = AnimationController(
    vsync: this,
    duration: const Duration(milliseconds: 1100),
  );

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (MediaQuery.disableAnimationsOf(context)) {
      _ctrl.stop();
      _ctrl.value = 1;
    } else if (!_ctrl.isAnimating) {
      _ctrl.repeat(reverse: true);
    }
  }

  @override
  void dispose() {
    _ctrl.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => AnimatedBuilder(
    animation: _ctrl,
    builder: (context, _) => Container(
      width: 6,
      height: 6,
      decoration: BoxDecoration(
        color: widget.color.withValues(alpha: 0.35 + 0.65 * _ctrl.value),
        shape: BoxShape.circle,
      ),
    ),
  );
}

/// Shared borderless approval card used both inline in the transcript and in
/// the right-hand Approvals inspector. Enforces full §05 disclosure and
/// single-use authorization with inline semantic diff preview.
class FlintApprovalCard extends StatefulWidget {
  const FlintApprovalCard({
    super.key,
    required this.session,
    required this.request,
    this.onOpenInspector,
  });

  final SessionController session;
  final PayloadApprovalRequested request;
  final VoidCallback? onOpenInspector;

  @override
  State<FlintApprovalCard> createState() => _FlintApprovalCardState();
}

class _FlintApprovalCardState extends State<FlintApprovalCard> {
  bool _showChanges = false;
  bool _loadingChanges = false;
  String? _changesError;
  List<FileChange> _files = const [];
  final Set<String> _expandedFiles = {};
  final Map<String, String> _externalDiffs = {};
  final Map<String, int?> _externalOffsets = {};
  final Set<String> _loadingDiffs = {};

  Future<void> _toggleChanges() async {
    final next = !_showChanges;
    setState(() => _showChanges = next);
    if (!next || _files.isNotEmpty || _loadingChanges) return;
    setState(() {
      _loadingChanges = true;
      _changesError = null;
    });
    try {
      final reply = await widget.session.loadChanges();
      if (!mounted) return;
      if (widget.session.approval != widget.request) return;
      final headTurnId = widget.session.terminalTurn;
      setState(
        () => _files = reply.files
            .where((file) => file.turnId == headTurnId)
            .toList(growable: false),
      );
    } on Object {
      if (mounted) setState(() => _changesError = '无法读取当前变更');
    } finally {
      if (mounted) setState(() => _loadingChanges = false);
    }
  }

  Future<void> _loadExternalDiff(FileChange file) async {
    final key = '${file.turnId}:${file.diff.callId}';
    if (_loadingDiffs.contains(key)) return;
    setState(() => _loadingDiffs.add(key));
    try {
      final offset = _externalOffsets[key] ?? 0;
      final page = await widget.session.readDiff(file, offset);
      if (!mounted) return;
      setState(() {
        _externalDiffs[key] = '${_externalDiffs[key] ?? ''}${page.text}';
        _externalOffsets[key] = page.nextOffset;
      });
    } on PipeDisconnected {
      // Ignore transient disconnect
    } on Object {
      // Keep existing state
    } finally {
      if (mounted) setState(() => _loadingDiffs.remove(key));
    }
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final req = widget.request;
    final notice = widget.session.approvalNotice;
    final busy = notice != null || widget.session.approval != req;
    final cli = req.operation.startsWith('cli_');
    final command = req.operation == 'run_workspace_command';
    final highRisk =
        !command &&
        req.operation != 'cli_engine' &&
        (req.risk.toLowerCase().contains('high') ||
            req.risk.contains('高') ||
            req.operation.contains('delete') ||
            req.operation.contains('remove'));

    return SelectionContainer.disabled(
      child: DecoratedBox(
        decoration: BoxDecoration(
          color: highRisk ? p.dangerBg : p.surface,
          borderRadius: BorderRadius.circular(FlintButtonSize.radius + 14),
        ),
        child: Padding(
          padding: const EdgeInsets.all(14),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            spacing: 10,
            children: [
              Row(
                spacing: 8,
                children: [
                  FlintIcon(
                    FlintGlyph.shield,
                    size: 16,
                    color: highRisk ? p.dangerFg : p.fg,
                  ),
                  Expanded(
                    child: Text(
                      switch (req.operation) {
                        'cli_engine' => '启动本地 CLI · 仅此一次',
                        'run_workspace_command' => '允许运行这条命令吗？',
                        'cli_ask' => '启动只读问答',
                        'cli_prepare' => '准备工作树 · 第一步',
                        'cli_review' => '启动工作树审阅 · 第二步',
                        'cli_codex' => '启动 Codex 本机问答 · 第二步',
                        _ => '需要单次审批 · ${req.operation}',
                      },
                      style: FlintText.style(
                        size: 14,
                        weight: FontWeight.w600,
                        color: highRisk ? p.dangerFg : p.fg,
                      ),
                    ),
                  ),
                  if (widget.onOpenInspector != null)
                    _QuietLink(
                      label: '在检查器中查看',
                      onTap: widget.onOpenInspector!,
                    ),
                ],
              ),
              if (command)
                _CommandDisclosure(request: req)
              else ...[
                _ApprovalField(
                  label: '目标',
                  value: _cleanDisplayPath(req.target),
                  mono: true,
                ),
                if (cli && req.arguments.isNotEmpty)
                  _CliArguments(request: req)
                else if (req.arguments.isNotEmpty)
                  _ApprovalField(
                    label: '参数',
                    value: req.arguments.join(' '),
                    mono: true,
                  ),
                _ApprovalField(
                  label: '影响',
                  value: _localizeApprovalText(req.impact),
                ),
                _ApprovalField(
                  label: '风险',
                  value: _localizeApprovalText(approvalRiskLabel(req.risk)),
                  color: highRisk ? p.dangerFg : null,
                ),
              ],
              if (!cli && widget.session.changesReady)
                Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    Align(
                      alignment: Alignment.centerLeft,
                      child: _QuietLink(
                        icon: _showChanges
                            ? FlintGlyph.chevronDown
                            : FlintGlyph.chevronRight,
                        label: _showChanges ? '收起本轮变更' : '查看本轮变更',
                        onTap: _toggleChanges,
                      ),
                    ),
                    FlintAccordion(
                      expanded: _showChanges,
                      child: Padding(
                        padding: const EdgeInsets.only(top: 6),
                        child: _loadingChanges
                            ? Text(
                                '正在读取变更…',
                                style: FlintText.style(
                                  size: 12,
                                  color: p.muted,
                                ),
                              )
                            : _changesError != null
                            ? Text(
                                _changesError!,
                                style: FlintText.style(
                                  size: 12,
                                  color: p.dangerFg,
                                ),
                              )
                            : _files.isEmpty
                            ? Text(
                                '当前暂无已记录的文件变更',
                                style: FlintText.style(
                                  size: 12,
                                  color: p.muted,
                                ),
                              )
                            : ConstrainedBox(
                                constraints: const BoxConstraints(
                                  maxHeight: 280,
                                ),
                                child: ListView.builder(
                                  shrinkWrap: true,
                                  itemCount: _files.length,
                                  itemBuilder: (context, i) =>
                                      _approvalFileRow(_files[i], p),
                                ),
                              ),
                      ),
                    ),
                  ],
                ),
              if (notice != null)
                Text(notice, style: FlintText.style(size: 12, color: p.muted)),
              Wrap(
                runSpacing: FlintButtonSize.actionGap,
                alignment: WrapAlignment.end,
                spacing: FlintButtonSize.actionGap,
                children: [
                  FlintButton(
                    label: '拒绝',
                    danger: highRisk,
                    tonal: !highRisk,
                    disabledTooltip: notice ?? '请先处理当前审批请求',
                    onPressed: busy
                        ? null
                        : () => unawaited(widget.session.respond(req, false)),
                  ),
                  FlintButton(
                    label: command ? '允许本次' : '仅允许一次',
                    primary: true,
                    disabledTooltip: notice ?? '请先处理当前审批请求',
                    onPressed: busy
                        ? null
                        : () => unawaited(widget.session.respond(req, true)),
                  ),
                ],
              ),
            ],
          ),
        ),
      ),
    );
  }

  Widget _approvalFileRow(FileChange file, FlintPalette p) {
    final key = '${file.turnId}:${file.diff.callId}';
    final expanded = _expandedFiles.contains(key);
    final inline = switch (file.diff.body) {
      HistoryBodyInline(:final text) => text.value,
      HistoryBodyExternal() => null,
    };
    final external = _externalDiffs[key];
    final body = inline ?? external;
    final delta = body != null ? countDiffLines(body) : null;
    final hasMore =
        file.diff.body is HistoryBodyExternal &&
        (_externalOffsets.containsKey(key)
            ? _externalOffsets[key] != null
            : true);

    return Padding(
      padding: const EdgeInsets.only(bottom: 4),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          MouseRegion(
            cursor: SystemMouseCursors.click,
            child: GestureDetector(
              behavior: HitTestBehavior.opaque,
              onTap: () {
                setState(() {
                  if (expanded) {
                    _expandedFiles.remove(key);
                  } else {
                    _expandedFiles.add(key);
                  }
                });
                if (!expanded &&
                    file.diff.body is HistoryBodyExternal &&
                    !_externalDiffs.containsKey(key)) {
                  unawaited(_loadExternalDiff(file));
                }
              },
              child: Container(
                padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 6),
                decoration: BoxDecoration(
                  color: p.bg,
                  borderRadius: BorderRadius.circular(8),
                ),
                child: Row(
                  spacing: 8,
                  children: [
                    FlintIcon(
                      expanded
                          ? FlintGlyph.chevronDown
                          : FlintGlyph.chevronRight,
                      size: 12,
                      color: p.muted,
                    ),
                    Expanded(
                      child: Text(
                        file.path,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: FlintText.style(
                          size: 12,
                          color: p.fg,
                          monospace: true,
                        ),
                      ),
                    ),
                    if (delta != null)
                      DiffDeltaBadges(
                        added: delta.added,
                        removed: delta.removed,
                      ),
                  ],
                ),
              ),
            ),
          ),
          FlintAccordion(
            expanded: expanded,
            child: Padding(
              padding: const EdgeInsets.only(top: 4),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                spacing: 4,
                children: [
                  FlintDiffView(
                    text:
                        body ??
                        (file.diff.body is HistoryBodyExternal
                            ? (file.diff.body as HistoryBodyExternal)
                                  .blob
                                  .preview
                                  .value
                            : ''),
                    maxHeight: 180,
                  ),
                  if (hasMore)
                    Align(
                      alignment: Alignment.centerRight,
                      child: FlintButton(
                        size: FlintButtonSize.compact,
                        label: _loadingDiffs.contains(key) ? '读取中…' : '继续读取',
                        tonal: true,
                        onPressed: _loadingDiffs.contains(key)
                            ? null
                            : () => unawaited(_loadExternalDiff(file)),
                      ),
                    ),
                ],
              ),
            ),
          ),
        ],
      ),
    );
  }
}

class _TurnWorktree extends StatefulWidget {
  const _TurnWorktree({required this.tree});

  final PayloadWorktreeUpdated tree;

  @override
  State<_TurnWorktree> createState() => _TurnWorktreeState();
}

class _TurnWorktreeState extends State<_TurnWorktree> {
  bool _copied = false;
  Timer? _copyTimer;

  @override
  void dispose() {
    _copyTimer?.cancel();
    super.dispose();
  }

  Future<void> _copy() async {
    await Clipboard.setData(ClipboardData(text: widget.tree.path));
    if (!mounted) return;
    _copyTimer?.cancel();
    setState(() => _copied = true);
    _copyTimer = Timer(const Duration(milliseconds: 1100), () {
      if (mounted) setState(() => _copied = false);
    });
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final tree = widget.tree;
    return DecoratedBox(
      decoration: BoxDecoration(
        color: p.surface,
        borderRadius: BorderRadius.circular(10),
      ),
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
        child: Row(
          spacing: 8,
          children: [
            FlintIcon(FlintGlyph.branch, size: 14, color: p.muted),
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 2,
                children: [
                  Text(
                    '工作树 · ${tree.branch} · ${tree.dirty ? '有未提交内容' : '干净'}',
                    style: FlintText.style(
                      size: 12,
                      weight: FontWeight.w500,
                      color: p.fg,
                    ),
                  ),
                  Text(
                    tree.path,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: FlintText.style(
                      size: 12,
                      color: p.muted,
                      monospace: true,
                    ),
                  ),
                ],
              ),
            ),
            FlintButton(
              size: FlintButtonSize.compact,
              icon: _copied ? FlintGlyph.check : FlintGlyph.copy,
              tooltip: _copied ? '已复制工作树路径' : '复制工作树路径',
              onPressed: _copy,
            ),
          ],
        ),
      ),
    );
  }
}

class _CliArguments extends StatefulWidget {
  const _CliArguments({required this.request});

  final PayloadApprovalRequested request;

  @override
  State<_CliArguments> createState() => _CliArgumentsState();
}

class _CliArgumentsState extends State<_CliArguments> {
  bool _expanded = false;
  bool _copied = false;
  Timer? _copyTimer;

  @override
  void dispose() {
    _copyTimer?.cancel();
    super.dispose();
  }

  Future<void> _copyArgs() async {
    await Clipboard.setData(
      ClipboardData(text: jsonEncode(widget.request.arguments)),
    );
    if (!mounted) return;
    _copyTimer?.cancel();
    setState(() => _copied = true);
    _copyTimer = Timer(const Duration(milliseconds: 1100), () {
      if (mounted) setState(() => _copied = false);
    });
  }

  @override
  Widget build(BuildContext context) {
    final req = widget.request;
    final args = req.arguments;
    if (req.operation == 'cli_prepare' && args.length == 3) {
      return Column(
        spacing: 8,
        children: [
          _ApprovalField(label: '来源', value: args[0], mono: true),
          _ApprovalField(label: '分支', value: args[1], mono: true),
          _ApprovalField(label: '基准', value: args[2], mono: true),
        ],
      );
    }
    if (req.operation == 'cli_review' && args.length == 1) {
      return _ApprovalField(label: '目录', value: args.single, mono: true);
    }
    // JSON preserves argument boundaries, including spaces, quotes and empty
    // values. This is a disclosure, never an executable command line.
    final p = FlintPalette.of(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 6,
      children: [
        if (req.operation == 'cli_codex')
          Text(
            '参数中的端口用于本轮临时通道。请在「影响」中核对模型和服务地址。',
            style: FlintText.style(size: 12, color: p.muted),
          ),
        Row(
          spacing: 6,
          children: [
            Expanded(
              child: Text(
                '参数 · ${args.length} 项',
                style: FlintText.style(
                  size: 12,
                  weight: FontWeight.w500,
                  color: p.fg,
                ),
              ),
            ),
            FlintButton(
              size: FlintButtonSize.compact,
              label: _expanded ? '收起' : '展开',
              onPressed: () => setState(() => _expanded = !_expanded),
            ),
            FlintButton(
              size: FlintButtonSize.compact,
              icon: _copied ? FlintGlyph.check : FlintGlyph.copy,
              tooltip: '按顺序复制全部参数（JSON）',
              onPressed: _copyArgs,
            ),
          ],
        ),
        AnimatedContainer(
          duration: FlintMotion.resolve(context, FlintMotion.accordionOpen),
          curve: FlintMotion.easeOut,
          constraints: BoxConstraints(maxHeight: _expanded ? 320 : 112),
          padding: const EdgeInsets.all(8),
          decoration: BoxDecoration(
            color: p.bg,
            borderRadius: BorderRadius.circular(8),
          ),
          child: SingleChildScrollView(
            primary: false,
            child: Text(
              args.map(jsonEncode).join('\n'),
              style: FlintText.style(size: 12, color: p.fg, monospace: true),
            ),
          ),
        ),
      ],
    );
  }
}

class _CommandDisclosure extends StatelessWidget {
  const _CommandDisclosure({required this.request});
  final PayloadApprovalRequested request;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    // The approval binds the resolved image, ordered argv and a fixed
    // metadata suffix. Older records don't have the original program name.
    final fields = request.arguments;
    final image = fields.isEmpty ? '未提供程序路径' : _cleanDisplayPath(fields.first);
    var end = fields.length;
    String? program;
    int? timeout;
    int? maxBytes;
    final hasProgram = end > 1 && fields.last.startsWith('program=');
    final limitsEnd = hasProgram ? end - 1 : end;
    // Only hide a complete, valid host suffix. Preserve every other argument.
    if (limitsEnd >= 3 &&
        fields[limitsEnd - 1].startsWith('max_output_bytes=') &&
        fields[limitsEnd - 2].startsWith('timeout_ms=')) {
      final ms = int.tryParse(
        fields[limitsEnd - 2].substring('timeout_ms='.length),
      );
      final bytes = int.tryParse(
        fields[limitsEnd - 1].substring('max_output_bytes='.length),
      );
      if (ms != null && ms > 0 && bytes != null && bytes > 0) {
        timeout = ms;
        maxBytes = bytes;
        if (hasProgram) program = fields.last.substring('program='.length);
        end = limitsEnd - 2;
      }
    }
    final args = fields.take(end).skip(1);
    final name = (program ?? image.split(RegExp(r'[/\\]')).last).toLowerCase();
    final risk = name == 'where' || name == 'where.exe'
        ? '仅查询指定文件，结果可能包含本机路径。'
        : request.risk == 'high-risk system operation' || request.risk.isEmpty
        ? '可能执行项目代码、修改文件或访问网络。仅在信任此项目时允许。'
        : approvalRiskLabel(request.risk);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 10,
      children: [
        _ApprovalField(
          label: '命令程序',
          value: program == null ? image : '$program\n$image',
          mono: true,
        ),
        Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          spacing: 16,
          children: [
            SizedBox(
              width: 56,
              child: Text(
                '参数列表',
                style: FlintText.style(size: 12, color: p.muted),
              ),
            ),
            Expanded(
              child: Wrap(
                spacing: 5,
                runSpacing: 5,
                children: [
                  if (args.isEmpty)
                    Text('无', style: FlintText.style(size: 12, color: p.muted)),
                  for (final arg in args)
                    DecoratedBox(
                      decoration: BoxDecoration(
                        color: p.active,
                        borderRadius: BorderRadius.circular(5),
                      ),
                      child: Padding(
                        padding: const EdgeInsets.symmetric(
                          horizontal: 6,
                          vertical: 2,
                        ),
                        child: Text(
                          arg,
                          style: FlintText.style(
                            size: 12,
                            color: p.fg,
                            monospace: true,
                          ),
                        ),
                      ),
                    ),
                ],
              ),
            ),
          ],
        ),
        _ApprovalField(
          label: '工作目录',
          value: _cleanDisplayPath(request.target),
          mono: true,
        ),
        if (timeout != null)
          _ApprovalField(
            label: '最长运行',
            value: timeout % 1000 == 0 ? '${timeout ~/ 1000} 秒' : '$timeout 毫秒',
          ),
        if (maxBytes != null)
          _ApprovalField(label: '输出上限', value: '$maxBytes 字节'),
        _ApprovalField(label: '风险说明', value: risk),
      ],
    );
  }
}

class _ApprovalField extends StatelessWidget {
  const _ApprovalField({
    required this.label,
    required this.value,
    this.mono = false,
    this.color,
  });

  final String label;
  final String value;
  final bool mono;
  final Color? color;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 16,
      children: [
        if (label.length > 2)
          SizedBox(
            width: 56,
            child: Text(
              label,
              style: FlintText.style(size: 12, color: p.muted),
            ),
          )
        else
          Text(label, style: FlintText.style(size: 12, color: p.muted)),
        Expanded(
          child: Text(
            value,
            style: FlintText.style(
              size: 12,
              color: color ?? p.fg,
              monospace: mono,
            ),
          ),
        ),
      ],
    );
  }
}

enum _ToolCategory { read, edit, create, delete, search, command, other }

_ToolCategory _classifyTool(String raw, {String? path}) {
  final name = raw.toLowerCase();
  // Only screenshot mode supplies a PNG target. DOM inspection is read-only.
  if (name == 'browser_inspect' &&
      path != null &&
      path.toLowerCase().endsWith('.png')) {
    return _ToolCategory.edit;
  }
  if (name.contains('read') ||
      name.contains('view') ||
      name.contains('cat') ||
      name.contains('inspect')) {
    return _ToolCategory.read;
  }
  if (name.contains('delete') ||
      name.contains('remove') ||
      name.contains('rm')) {
    return _ToolCategory.delete;
  }
  if (name.contains('create') || name.contains('write_new')) {
    return _ToolCategory.create;
  }
  if (name.contains('patch') ||
      name.contains('edit') ||
      name.contains('write') ||
      name.contains('replace')) {
    return _ToolCategory.edit;
  }
  if (name.contains('grep') ||
      name.contains('glob') ||
      name.contains('search') ||
      name.contains('find') ||
      name.contains('list')) {
    return _ToolCategory.search;
  }
  if (name.contains('shell') ||
      name.contains('exec') ||
      name.contains('run') ||
      name.contains('bash') ||
      name.contains('pwsh') ||
      name.contains('cmd') ||
      name.contains('test') ||
      name.contains('verify')) {
    return _ToolCategory.command;
  }
  return _ToolCategory.other;
}

String _verbFor(_ToolCategory cat, bool running) => switch (cat) {
  _ToolCategory.read => running ? '正在读取' : '已读取',
  _ToolCategory.edit => running ? '正在编辑' : '已编辑',
  _ToolCategory.create => running ? '正在创建' : '已创建',
  _ToolCategory.delete => running ? '正在删除' : '已删除',
  _ToolCategory.search => running ? '正在搜索' : '已搜索',
  _ToolCategory.command => running ? '正在运行' : '已运行',
  _ToolCategory.other => running ? '正在执行' : '已执行',
};

String? _formatDuration(String? msRaw) {
  if (msRaw == null) return null;
  final ms = int.tryParse(msRaw);
  if (ms == null || ms < 0) return null;
  if (ms < 1000) return '${ms}ms';
  final totalSec = ms ~/ 1000;
  if (totalSec < 60) return '$totalSec秒';
  final mins = totalSec ~/ 60;
  final secs = totalSec % 60;
  return secs == 0 ? '$mins分' : '$mins分$secs秒';
}

String _formatBytes(String raw) {
  final bytes = int.tryParse(raw);
  if (bytes == null) return '$raw B';
  if (bytes < 1024) return '$bytes B';
  if (bytes < 1024 * 1024) {
    return '${(bytes / 1024).toStringAsFixed(1)} KiB';
  }
  return '${(bytes / (1024 * 1024)).toStringAsFixed(1)} MiB';
}

String? _friendlyAskStateError(AskState? state) => switch (state) {
  AskState.failed => '本轮任务执行失败，可重试或调整提示后重新发送。',
  AskState.timedOut => '请求超时，可重试或更换响应更快的模型。',
  AskState.interrupted => '服务已中断，本轮未继续执行。',
  AskState.cancelled => '本轮已停止。',
  _ => null,
};

String? _friendlyError(
  PayloadError? error,
  TaskState? state,
  AskState? askState,
) {
  if (error != null) {
    final msg = error.message.trim();
    if (msg == 'Ask did not produce a complete answer' ||
        msg.contains('did not produce a complete answer')) {
      return '模型未返回完整回答，可重试或更换模型。';
    }
    return msg.isEmpty ? '执行出错（${error.code}）' : msg;
  }
  if (state == TaskState.budgetExceeded) {
    return '已达到本轮预算上限，任务已停止。';
  }
  if (state == TaskState.cancelled) {
    return '本轮已停止。';
  }
  if (state == TaskState.failed) {
    return _friendlyAskStateError(askState) ?? '本轮任务执行失败。';
  }
  return null;
}

/// Extracts a crisp one-line title and optional expandable detail from a
/// potentially verbose orchestrated plan step description.
({String title, String? detail}) summarizePlanStep(String raw) {
  final trimmed = raw.trim();
  if (trimmed.isEmpty) return (title: '执行步骤', detail: null);

  String cleanHeading(String line) {
    var s = line.trim();
    s = s.replaceFirst(RegExp(r'^#{1,4}\s+'), '');
    s = s.replaceFirst(RegExp(r'^(?:[-*•]|\d+[.)、])\s+'), '');
    if (s.startsWith('**') && s.endsWith('**') && s.length > 4) {
      s = s.substring(2, s.length - 2).trim();
    }
    return s;
  }

  final lines = [
    for (final l in trimmed.split('\n'))
      if (l.trim().isNotEmpty) l.trim(),
  ];
  if (lines.length > 1) {
    final first = cleanHeading(lines.first);
    final rest = lines.sublist(1).join('\n');
    return (
      title: first.isEmpty ? cleanHeading(trimmed) : first,
      detail: rest.isEmpty ? null : trimmed,
    );
  }

  final single = cleanHeading(trimmed);
  if (single.runes.length <= 80) {
    return (title: single, detail: null);
  }

  // Split at the first natural sentence/clause boundary inside [10, 56].
  final breaks = ['。', '；', '：', '. ', '; ', ': '];
  var best = -1;
  for (final sep in breaks) {
    final idx = single.indexOf(sep);
    if (idx >= 10 && idx <= 56 && (best < 0 || idx < best)) {
      best = idx;
    }
  }
  if (best > 0) {
    final head = single.substring(0, best).trim();
    if (head.length >= 8 && head.length < single.length - 4) {
      return (title: head, detail: single);
    }
  }
  return (title: single, detail: single);
}

/// One row per plan step, with the executor's reports available on demand.
class FlintPlanCard extends StatefulWidget {
  const FlintPlanCard({
    super.key,
    required this.steps,
    this.activity,
    this.executorName,
    this.toolCount = 0,
    this.durationLabel,
    this.running = false,
    this.initiallyExpanded,
  });

  final List<PayloadPlanUpdated> steps;
  final TurnActivity? activity;
  final String? executorName;
  final int toolCount;
  final String? durationLabel;
  final bool running;
  final bool? initiallyExpanded;

  bool get complete =>
      steps.isNotEmpty && steps.every((s) => s.state == StepState.completed);

  @override
  State<FlintPlanCard> createState() => _FlintPlanCardState();
}

class _FlintPlanCardState extends State<FlintPlanCard> {
  bool? _userExpanded;
  bool _headerHovered = false;
  final Set<String> _expandedSteps = {};

  @override
  void didUpdateWidget(FlintPlanCard oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (!oldWidget.complete && widget.complete) {
      _userExpanded = false;
      _expandedSteps.clear();
    }
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final steps = widget.steps;
    if (steps.isEmpty) return const SizedBox.shrink();

    final done = steps.where((s) => s.state == StepState.completed).length;
    final total = steps.length;
    final progress = done / total;
    final pct = (progress * 100).round();
    final allDone = done == total;
    final active =
        widget.running || steps.any((s) => s.state == StepState.running);
    final expanded =
        _userExpanded ?? (!allDone && (widget.initiallyExpanded ?? true));

    return SelectionContainer.disabled(
      child: DecoratedBox(
        decoration: BoxDecoration(
          color: p.surface,
          borderRadius: BorderRadius.circular(12),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          mainAxisSize: MainAxisSize.min,
          children: [
            MouseRegion(
              cursor: SystemMouseCursors.click,
              onEnter: (_) => setState(() => _headerHovered = true),
              onExit: (_) => setState(() => _headerHovered = false),
              child: GestureDetector(
                behavior: HitTestBehavior.opaque,
                onTap: () => setState(() => _userExpanded = !expanded),
                child: Container(
                  padding: const EdgeInsets.symmetric(
                    horizontal: 14,
                    vertical: 10,
                  ),
                  decoration: BoxDecoration(
                    color: _headerHovered ? p.hover : null,
                    borderRadius: BorderRadius.circular(12),
                  ),
                  child: Row(
                    spacing: 8,
                    children: [
                      if (active && !allDone)
                        FlintSpinner(
                          size: 15,
                          strokeWidth: 1.6,
                          color: p.fg,
                          dashed: true,
                        )
                      else
                        Container(
                          width: 18,
                          height: 18,
                          decoration: BoxDecoration(
                            color: allDone ? p.active : p.hover,
                            shape: BoxShape.circle,
                          ),
                          alignment: Alignment.center,
                          child: FlintIcon(
                            allDone ? FlintGlyph.check : FlintGlyph.plan,
                            size: 11,
                            color: p.fg,
                          ),
                        ),
                      Text(
                        '任务进度',
                        style: FlintText.style(
                          size: 13,
                          weight: FontWeight.w600,
                          color: p.fg,
                        ),
                      ),
                      Container(
                        padding: const EdgeInsets.symmetric(
                          horizontal: 6,
                          vertical: 1.5,
                        ),
                        decoration: BoxDecoration(
                          color: p.active,
                          borderRadius: BorderRadius.circular(5),
                        ),
                        child: Text(
                          '$done/$total',
                          style: FlintText.style(
                            size: 11.5,
                            weight: FontWeight.w600,
                            color: p.fg,
                            monospace: true,
                          ),
                        ),
                      ),
                      Expanded(
                        child: Text(
                          !expanded ? widget.durationLabel ?? '' : '',
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          textAlign: TextAlign.end,
                          style: FlintText.style(
                            size: 11.5,
                            color: p.muted,
                            monospace: true,
                          ),
                        ),
                      ),
                      Text(
                        '$pct%',
                        style: FlintText.style(
                          size: 12,
                          weight: FontWeight.w600,
                          color: p.muted,
                          monospace: true,
                        ),
                      ),
                      AnimatedRotation(
                        turns: expanded ? 0.25 : 0.0,
                        duration: FlintMotion.resolve(
                          context,
                          FlintMotion.fast,
                        ),
                        curve: FlintMotion.easeOut,
                        child: FlintIcon(
                          FlintGlyph.chevronRight,
                          size: 12,
                          color: p.muted,
                        ),
                      ),
                    ],
                  ),
                ),
              ),
            ),
            Padding(
              padding: const EdgeInsets.fromLTRB(14, 0, 14, 0),
              child: ClipRRect(
                borderRadius: BorderRadius.circular(2),
                child: SizedBox(
                  height: 2,
                  child: Stack(
                    fit: StackFit.expand,
                    children: [
                      ColoredBox(color: p.elevated),
                      FractionallySizedBox(
                        alignment: Alignment.centerLeft,
                        widthFactor: progress.clamp(0.0, 1.0),
                        child: ColoredBox(color: p.fg),
                      ),
                    ],
                  ),
                ),
              ),
            ),
            FlintAccordion(
              expanded: expanded,
              child: Padding(
                padding: const EdgeInsets.fromLTRB(12, 8, 12, 10),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  spacing: 4,
                  children: [
                    for (final step in steps)
                      _PlanStepRow(
                        key: ValueKey('plan-step-${step.stepId}'),
                        step: step,
                        activity: widget.activity,
                        executorName: widget.executorName,
                        expanded: _expandedSteps.contains(step.stepId),
                        onToggle: () => setState(() {
                          if (!_expandedSteps.remove(step.stepId)) {
                            _expandedSteps.add(step.stepId);
                          }
                        }),
                      ),
                    if (widget.toolCount > 0 || widget.durationLabel != null)
                      Padding(
                        padding: const EdgeInsets.fromLTRB(4, 6, 4, 0),
                        child: Row(
                          children: [
                            if (widget.toolCount > 0)
                              Text(
                                '工具调用 ${widget.toolCount}',
                                style: FlintText.style(
                                  size: 11.5,
                                  color: p.muted,
                                ),
                              ),
                            const Spacer(),
                            if (widget.durationLabel != null)
                              Text(
                                '用时 ${widget.durationLabel}',
                                style: FlintText.style(
                                  size: 11.5,
                                  color: p.muted,
                                  monospace: true,
                                ),
                              ),
                          ],
                        ),
                      ),
                  ],
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }
}

class _PlanStepRow extends StatefulWidget {
  const _PlanStepRow({
    super.key,
    required this.step,
    required this.activity,
    this.executorName,
    required this.expanded,
    required this.onToggle,
  });

  final PayloadPlanUpdated step;
  final TurnActivity? activity;
  final String? executorName;
  final bool expanded;
  final VoidCallback onToggle;

  @override
  State<_PlanStepRow> createState() => _PlanStepRowState();
}

class _PlanStepRowState extends State<_PlanStepRow> {
  bool _hovered = false;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final step = widget.step;
    final parsed = summarizePlanStep(step.description);
    final calls = widget.activity?.stepCalls(step.stepId) ?? const <String>[];
    final hasDetail = parsed.detail != null || calls.isNotEmpty;

    final row = Container(
      padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 5),
      decoration: BoxDecoration(
        color: hasDetail && _hovered ? p.hover : null,
        borderRadius: BorderRadius.circular(7),
      ),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.center,
        spacing: 8,
        children: [
          switch (step.state) {
            StepState.running => FlintSpinner(
              size: 13,
              strokeWidth: 1.5,
              color: p.fg,
            ),
            StepState.completed => Container(
              width: 14,
              height: 14,
              decoration: BoxDecoration(
                color: p.active,
                shape: BoxShape.circle,
              ),
              alignment: Alignment.center,
              child: FlintIcon(FlintGlyph.check, size: 9, color: p.fg),
            ),
            StepState.failed => FlintIcon(
              FlintGlyph.close,
              size: 13,
              color: p.fg,
            ),
            StepState.pending || StepState.skipped => Container(
              width: 12,
              height: 12,
              margin: const EdgeInsets.all(1),
              decoration: BoxDecoration(color: p.hover, shape: BoxShape.circle),
            ),
          },
          Expanded(
            child: Text(
              parsed.title,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: FlintText.style(
                size: 13,
                weight: step.state == StepState.running
                    ? FontWeight.w600
                    : FontWeight.w400,
                color:
                    step.state == StepState.running ||
                        step.state == StepState.failed
                    ? p.fg
                    : p.muted,
                height: 1.35,
              ),
            ),
          ),
          if (hasDetail)
            AnimatedRotation(
              turns: widget.expanded ? 0.25 : 0.0,
              duration: FlintMotion.resolve(context, FlintMotion.fast),
              curve: FlintMotion.easeOut,
              child: FlintIcon(
                FlintGlyph.chevronRight,
                size: 11,
                color: _hovered ? p.fg : p.muted,
              ),
            ),
        ],
      ),
    );

    if (!hasDetail) return row;

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      mainAxisSize: MainAxisSize.min,
      children: [
        MouseRegion(
          cursor: SystemMouseCursors.click,
          onEnter: (_) => setState(() => _hovered = true),
          onExit: (_) => setState(() => _hovered = false),
          child: GestureDetector(
            behavior: HitTestBehavior.opaque,
            onTap: widget.onToggle,
            child: row,
          ),
        ),
        FlintAccordion(
          expanded: widget.expanded,
          child: Padding(
            padding: const EdgeInsets.fromLTRB(22, 4, 4, 6),
            child: SelectionArea(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                spacing: 8,
                children: [
                  if (parsed.detail case final detail?)
                    DecoratedBox(
                      decoration: BoxDecoration(
                        color: p.bg,
                        borderRadius: BorderRadius.circular(8),
                      ),
                      child: Padding(
                        padding: const EdgeInsets.fromLTRB(10, 8, 10, 8),
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.stretch,
                          spacing: 4,
                          children: [
                            Text(
                              '任务说明',
                              style: FlintText.style(
                                size: 11,
                                weight: FontWeight.w600,
                                color: p.muted,
                              ),
                            ),
                            FlintMarkdown(text: detail, compact: true),
                          ],
                        ),
                      ),
                    ),
                  for (final id in calls)
                    _ExecutionRecord(
                      activity: widget.activity!,
                      callId: id,
                      executorName: widget.executorName,
                    ),
                ],
              ),
            ),
          ),
        ),
      ],
    );
  }
}

class _ExecutionRecord extends StatelessWidget {
  const _ExecutionRecord({
    required this.activity,
    required this.callId,
    this.executorName,
  });

  final String? executorName;

  final TurnActivity activity;
  final String callId;

  // Delegation reports are bounded inline JSON. External bodies stay in the
  // workflow viewer, where they are fetched only on an explicit request.
  String? _summary() {
    final output = activity.toolInlineOutput(callId);
    if (output == null || !output.startsWith('{')) return output;
    try {
      return switch (jsonDecode(output)) {
        {'summary': final String summary} => summary,
        _ => null,
      };
    } on FormatException {
      return null;
    }
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final completion = activity.toolCompletion(callId);
    final statusLabel = switch (completion?.success) {
      true => '完成',
      false => '失败',
      null => activity.terminal ? '已停止' : '运行中',
    };
    final duration = _formatDuration(activity.toolDurationMs(callId));
    final label = [
      '执行模型',
      ?(executorName ?? activity.executorModel),
      statusLabel,
      ?duration,
    ].join(' · ');
    final summary = _summary();

    return DecoratedBox(
      decoration: BoxDecoration(
        color: p.bg,
        borderRadius: BorderRadius.circular(8),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(10, 6, 10, 6),
            child: Wrap(
              spacing: 6,
              runSpacing: 4,
              crossAxisAlignment: WrapCrossAlignment.center,
              children: [
                Text(
                  label,
                  style: FlintText.style(
                    size: 11.5,
                    weight: FontWeight.w500,
                    color: p.fg,
                    monospace: true,
                  ),
                ),
              ],
            ),
          ),
          if (summary != null || activity.toolBlob(callId) != null) ...[
            Padding(
              padding: const EdgeInsets.fromLTRB(10, 8, 10, 8),
              child: summary != null
                  ? FlintMarkdown(text: summary, compact: true)
                  : Text(
                      '完整报告见工作流详情',
                      style: FlintText.style(size: 12, color: p.muted),
                    ),
            ),
          ],
        ],
      ),
    );
  }
}

class _TurnChangesCard extends StatelessWidget {
  const _TurnChangesCard({
    required this.changes,
    required this.session,
    required this.turn,
    this.onReview,
    this.onOpenFilePreview,
  });

  final _TurnChanges changes;
  final SessionController session;
  final HistoryTurn turn;
  final VoidCallback? onReview;
  final ValueChanged<InspectorFilePreview>? onOpenFilePreview;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final files = changes.files.values;
    return ListenableBuilder(
      listenable: Listenable.merge([
        session.reviewRevision,
        session.artifactRevision,
      ]),
      builder: (context, _) {
        final liveFiles = session.liveChangesFor(turn);
        final firstLive = liveFiles.isNotEmpty ? liveFiles.first : null;
        final undone = liveFiles.isNotEmpty && liveFiles.every((f) => f.undone);
        final canRedo = undone && liveFiles.any((f) => f.canRedo == true);

        return DecoratedBox(
          decoration: BoxDecoration(
            color: p.surface,
            borderRadius: BorderRadius.circular(12),
          ),
          child: Padding(
            padding: const EdgeInsets.fromLTRB(6, 6, 6, 8),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                SelectionContainer.disabled(
                  child: Padding(
                    padding: const EdgeInsets.only(left: 8, bottom: 4),
                    child: Row(
                      spacing: 6,
                      children: [
                        FlintIcon(FlintGlyph.diff, size: 16, color: p.muted),
                        Expanded(
                          child: Row(
                            spacing: 6,
                            children: [
                              Flexible(
                                child: Text(
                                  undone
                                      ? '已撤销 ${files.length} 个文件'
                                      : '已更改 ${files.length} 个文件',
                                  maxLines: 1,
                                  overflow: TextOverflow.ellipsis,
                                  style: FlintText.style(
                                    size: 13,
                                    weight: FontWeight.w500,
                                    color: undone ? p.muted : p.fg,
                                  ),
                                ),
                              ),
                              if (undone)
                                Container(
                                  padding: const EdgeInsets.symmetric(
                                    horizontal: 6,
                                    vertical: 1.5,
                                  ),
                                  decoration: BoxDecoration(
                                    color: p.active,
                                    borderRadius: BorderRadius.circular(5),
                                  ),
                                  child: Text(
                                    '已还原磁盘',
                                    style: FlintText.style(
                                      size: 10.5,
                                      weight: FontWeight.w500,
                                      color: p.muted,
                                    ),
                                  ),
                                ),
                            ],
                          ),
                        ),
                        if (firstLive != null && !undone)
                          FlintButton(
                            size: FlintButtonSize.compact,
                            key: ValueKey('turn-undo-${turn.number}'),
                            disabledTooltip: session.generating.value != null
                                ? runningHint('撤销更改')
                                : '请等待更改同步完成',
                            label: '撤销',
                            tonal: true,
                            onPressed: session.canUndo
                                ? () => unawaited(
                                    session.undoTurn(
                                      firstLive,
                                      session.changesVersion,
                                    ),
                                  )
                                : null,
                          )
                        else if (firstLive != null && canRedo)
                          FlintButton(
                            size: FlintButtonSize.compact,
                            key: ValueKey('turn-redo-${turn.number}'),
                            disabledTooltip: session.generating.value != null
                                ? runningHint('恢复更改')
                                : '请等待更改同步完成',
                            label: '恢复更改',
                            tonal: true,
                            onPressed: session.canUndo
                                ? () => unawaited(
                                    session.redoTurn(
                                      firstLive,
                                      session.changesVersion,
                                    ),
                                  )
                                : null,
                          ),
                        if (onReview != null)
                          FlintButton(
                            size: FlintButtonSize.compact,
                            key: const ValueKey('turn-review-changes'),
                            icon: FlintGlyph.fileCode,
                            label: '审查',
                            tonal: true,
                            onPressed: onReview,
                          ),
                      ],
                    ),
                  ),
                ),
                Opacity(
                  opacity: undone ? 0.62 : 1.0,
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: [
                      for (final file in files)
                        if (file.artifact case final item?)
                          _HistoryArtifactRow(
                            key: ValueKey(
                              'change-${turn.number}-${item.callId}',
                            ),
                            session: session,
                            turn: turn,
                            item: item,
                            change: file,
                            onOpenFilePreview: onOpenFilePreview,
                          )
                        else
                          MouseRegion(
                            cursor: onOpenFilePreview == null
                                ? SystemMouseCursors.basic
                                : SystemMouseCursors.click,
                            child: GestureDetector(
                              onTap: onOpenFilePreview == null
                                  ? null
                                  : () => onOpenFilePreview!(
                                      InspectorFilePreview(
                                        title: file.path,
                                        path: file.path,
                                        text: '',
                                        turn: turn,
                                        isDiff: true,
                                      ),
                                    ),
                              child: Padding(
                                padding: const EdgeInsets.symmetric(
                                  horizontal: 8,
                                  vertical: 6,
                                ),
                                child: Text(
                                  file.path,
                                  maxLines: 1,
                                  overflow: TextOverflow.ellipsis,
                                  style: FlintText.style(
                                    size: 12.5,
                                    color: undone ? p.muted : p.fg,
                                    monospace: true,
                                  ),
                                ),
                              ),
                            ),
                          ),
                    ],
                  ),
                ),
              ],
            ),
          ),
        );
      },
    );
  }
}

/// Formats raw high-precision decimal cost strings (e.g. `预估 USD 0.1123016`)
/// into a clean, readable 4-decimal maximum caption for end-of-turn footers.
String _compactCostCaption(String raw) {
  return raw.replaceFirstMapped(RegExp(r'(\d+)\.(\d{5,})'), (m) {
    final whole = m.group(1)!;
    final frac = m.group(2)!;
    final value = double.tryParse('$whole.$frac');
    if (value == null) return m.group(0)!;
    final fixed = value.toStringAsFixed(4);
    final trimmed = fixed.replaceFirst(RegExp(r'\.?0+$'), '');
    return trimmed;
  });
}

/// Subtle end-of-message cost & token caption.
class _TurnCostFooter extends StatelessWidget {
  const _TurnCostFooter({required this.live});
  final TurnActivity live;

  @override
  Widget build(BuildContext context) {
    final summary = live.summary;
    if (summary == null) return const SizedBox.shrink();
    final p = FlintPalette.of(context);
    final parts = <String>[
      if (summary.cost.isNotEmpty && !summary.cost.contains('未知'))
        _compactCostCaption(summary.cost),
      if (summary.output.isNotEmpty && !summary.output.contains('未知'))
        summary.output,
    ];
    if (parts.isEmpty) return const SizedBox.shrink();
    return SelectionContainer.disabled(
      child: Padding(
        padding: const EdgeInsets.only(top: 2),
        child: Text(
          parts.join(' · '),
          style: FlintText.style(size: 11.5, color: p.muted, monospace: true),
        ),
      ),
    );
  }
}

bool _isFileTool(_ToolCategory cat) =>
    cat == _ToolCategory.read ||
    cat == _ToolCategory.edit ||
    cat == _ToolCategory.create ||
    cat == _ToolCategory.delete;

FlintGlyph _iconForTool(String name, _ToolCategory cat) {
  final lower = name.toLowerCase();
  if (lower == 'list_dir') return FlintGlyph.folder;
  if (lower.startsWith('git_')) return FlintGlyph.branch;
  return switch (cat) {
    _ToolCategory.read ||
    _ToolCategory.edit ||
    _ToolCategory.create ||
    _ToolCategory.delete => FlintGlyph.fileCode,
    _ToolCategory.search => FlintGlyph.search,
    _ToolCategory.command => FlintGlyph.terminal,
    _ToolCategory.other => FlintGlyph.spark,
  };
}

String _formatToolTarget(String toolName, String? detail) {
  if (detail == null || detail.trim().isEmpty) return toolName;
  final clean = _cleanDisplayPath(detail.trim());
  // Extract crisp basename + optional line range (#L...) for file paths while
  // keeping full path in Tooltip.
  final hashIdx = clean.indexOf(' #L');
  final pathPart = hashIdx > 0 ? clean.substring(0, hashIdx) : clean;
  final suffix = hashIdx > 0 ? clean.substring(hashIdx) : '';
  if (pathPart.contains('/') || pathPart.contains(r'\')) {
    final segments = pathPart.split(RegExp(r'[/\\]'));
    final tail = segments.last.isEmpty && segments.length > 1
        ? segments[segments.length - 2]
        : segments.last;
    if (tail.isNotEmpty) return '$tail$suffix';
  }
  return clean;
}

String _previewText(HistoryArtifact item) => switch (item.body) {
  HistoryBodyInline(:final text) => text.value,
  HistoryBodyExternal(:final blob) => blob.preview.value,
};

String _cleanDisplayPath(String raw) =>
    raw.replaceAll(r'\\?\UNC\', r'\\').replaceAll(r'\\?\', '');

String _pathLabel(String raw) =>
    _cleanDisplayPath(raw.trim())
        .replaceAll(r'\', '/')
        .replaceFirst(RegExp(r'^(?:\./)+'), '');

final _diffHeader = RegExp(r'^(?:\+\+\+ b/|--- a/)([^\r\n]+)', multiLine: true);
final _editResult = RegExp(r'^(?:Wrote \d+ bytes to |Deleted )(.+)$');
final _replacementResult = RegExp(
  r'^Replaced \d+ occurrence\(s\) in (.+) \(\+(\d+) -(\d+)\)$',
);
final _hunkCounts = RegExp(r'^@@ -\d+,(\d+) \+\d+,(\d+) @@', multiLine: true);

String? _diffPath(String text) => _diffHeader.firstMatch(text)?.group(1);

String? _screenshotPath(String output) {
  if (!output.startsWith('{')) return null;
  try {
    return switch (jsonDecode(output)) {
      {'screenshot': {'path': final String path}} => path,
      _ => null,
    };
  } on FormatException {
    // An external preview may end mid-object. Never infer a file from page text.
    return null;
  }
}

class _ChangedFile {
  _ChangedFile(this.path, this.artifact);
  final String path;
  final HistoryArtifact? artifact;

  // Flint stores one cumulative hunk with unchanged edges trimmed. Its header
  // has full counts even when the preview contains only the first 20 lines.
  late final ({int added, int removed})? delta = _counts();
  ({int added, int removed})? _counts() {
    final item = artifact;
    if (item == null) return null;
    final text = _previewText(item);
    if (_replacementResult.firstMatch(text) case final match?
        when item.kind == ArtifactKind.tool) {
      final added = int.tryParse(match[2]!);
      final removed = int.tryParse(match[3]!);
      if (added == null || removed == null) return null;
      return (added: added, removed: removed);
    }
    if (item.body is HistoryBodyInline) return countDiffLines(text);
    final hunk = _hunkCounts.firstMatch(text);
    if (hunk == null) return null;
    final added = int.tryParse(hunk[2]!);
    final removed = int.tryParse(hunk[1]!);
    if (added == null || removed == null) return null;
    return (added: added, removed: removed);
  }
}

/// Snapshot IDs and tool IDs are independent. Join their paths once per tool
/// update and use the same file for both the activity row and the review card.
class _TurnChanges {
  final files = <String, _ChangedFile>{};
  final byCall = <String, _ChangedFile>{};
  final extraTools = <HistoryArtifact>[];

  _TurnChanges(
    HistoryTurn turn, [
    TurnActivity? live,
    List<FileChange> liveChanges = const [],
  ]) {
    final toolArtifacts = <String, HistoryArtifact>{};
    for (final change in liveChanges) {
      final path = _pathLabel(change.path);
      final file = _ChangedFile(path, change.diff);
      files[path.toLowerCase()] = file;
      byCall[change.diff.callId] = file;
    }
    for (final item in turn.artifacts) {
      if (item.kind == ArtifactKind.tool) {
        toolArtifacts[item.callId] = item;
        if (live?.tools.containsKey(item.callId) != true) extraTools.add(item);
        continue;
      }
      final raw = _diffPath(_previewText(item));
      final path = raw == null ? item.callId : _pathLabel(raw);
      final file = _ChangedFile(path, item);
      files.putIfAbsent(path.toLowerCase(), () => file);
      byCall.putIfAbsent(item.callId, () => file);
    }
    if (live == null) return;
    for (final id in live.tools.keys) {
      final completion = live.toolCompletion(id);
      if (completion == null || !completion.success) continue;
      final name = live.toolDisplayName(id);
      final tool = toolArtifacts[id];
      final inline = completion.output;
      final output =
          inline?.value ??
          (tool == null
              ? live.toolBlob(id)?.preview.value ?? ''
              : _previewText(tool));
      final detail = live.toolDetail(id);
      var target = detail != null && !detail.endsWith('…') ? detail : null;
      if (name == 'browser_inspect') target ??= _screenshotPath(output);
      final category = _classifyTool(name, path: target);
      if (category != _ToolCategory.edit &&
          category != _ToolCategory.create &&
          category != _ToolCategory.delete) {
        continue;
      }
      final path = _pathLabel(
        target ??
            _replacementResult.firstMatch(output)?.group(1) ??
            _editResult.firstMatch(output)?.group(1) ??
            _diffPath(output) ??
            id,
      );
      final key = path.toLowerCase();
      final existing = byCall[id] ?? _match(key);
      if (existing != null) {
        byCall[id] = existing;
        continue;
      }
      final artifact =
          tool ??
          (inline == null
              ? null
              : HistoryArtifact(
                  callId: id,
                  kind: ArtifactKind.tool,
                  body: HistoryBodyInline(text: inline),
                ));
      final file = _ChangedFile(path, artifact);
      files[key] = file;
      byCall[id] = file;
    }
  }

  _ChangedFile? _match(String key) {
    final exact = files[key];
    if (exact != null) return exact;
    // Older tool outputs carry absolute Windows paths. Prefer the longest
    // complete relative suffix so src/a.txt stays distinct from a.txt.
    if (!key.startsWith('/') && !key.contains(':/')) return null;
    for (var i = key.indexOf('/'); i >= 0; i = key.indexOf('/', i + 1)) {
      final file = files[key.substring(i + 1)];
      if (file != null) return file;
    }
    return null;
  }
}

String _localizeApprovalText(String raw) {
  final lower = raw.trim().toLowerCase();
  if (lower == 'the operation deletes a file') {
    return '删除工作区内的指定文件';
  }
  if (lower.startsWith('irreversible deletion')) {
    return '高风险：不可逆删除（已自动保留本轮快照，可随时撤销）';
  }
  if (lower.contains('executes a shell') || lower.contains('shell command')) {
    return '在工作区内执行本地命令';
  }
  if (lower.contains('outside workspace')) {
    return '访问工作区外部路径';
  }
  return raw;
}
