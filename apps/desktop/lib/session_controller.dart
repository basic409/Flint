import 'dart:async';
import 'dart:collection';
import 'dart:convert';
import 'dart:io' show Platform;

import 'package:flutter/foundation.dart';

import 'budget_monitor.dart';
import 'generated/protocol.dart';
import 'ipc/history_pipe.dart';
import 'ipc/session_feed.dart';
import 'ipc/terminal_tail.dart';
import 'markdown_blocks.dart';
import 'row_trace.dart';
import 'usage_summary.dart';

/// A launcher supplies the only selectable sources. Parse the entire list
/// before opening any connections, including when two stores use the same ID.
List<SessionController> launchSessions(
  List<String> args, {
  void Function(String)? rowLog,
}) {
  const invalid = FormatException('Invalid session arguments');
  if (args.length % 4 != 0 || args.length > 8 * 4) throw invalid;
  final sources = <(String, String)>{};
  final sessions = <SessionController>[];
  for (var i = 0; i < args.length; i += 4) {
    final endpoint = args[i + 1];
    final id = args[i + 2];
    final label = args[i + 3];
    if (Platform.isWindows) {
      HistoryPipe.validateEndpoint(endpoint);
    } else {
      HistoryPipe.validateUnixEndpoint(endpoint);
    }
    if (args[i] != '--history' || !sources.add((endpoint, id))) throw invalid;
    for (final value in [id, label]) {
      if (value.trim().isEmpty ||
          utf8.encode(value).length > 256 ||
          value.contains(RegExp(r'[\x00-\x1f\x7f]'))) {
        throw invalid;
      }
    }
    sessions.add(
      SessionController(
        label,
        SessionFeed(endpoint, SessionCursor(sessionId: id)),
        trace: rowLog == null ? null : RowTrace(sessions.length, rowLog),
      ),
    );
  }
  return sessions;
}

enum SessionStatus {
  connecting,
  online,
  reconnecting,
  rejected,
  invalid,
  failed,
}

/// Projection of the durable journal, scoped to a single task/turn pair.
/// Consumption is synchronous. Frozen blocks stay immutable once closed while
/// only [activeBlock] updates on intra-block deltas.
enum WorkflowStageKind { thinking, tools, text }

final class WorkflowStage {
  WorkflowStage.thinking({this.role, this.model})
    : kind = WorkflowStageKind.thinking;
  WorkflowStage.tools({this.role, this.model}) : kind = WorkflowStageKind.tools;
  WorkflowStage.text({this.role, this.model}) : kind = WorkflowStageKind.text;

  final WorkflowStageKind kind;
  final ModelRole? role;
  final String? model;
  final StringBuffer text = StringBuffer();
  final List<String> callIds = [];
  bool? expandedOverride;

  bool sameActor(ModelRole? otherRole, String? otherModel) =>
      role == otherRole && model == otherModel;
}

final class TurnActivity extends ChangeNotifier {
  final _answer = StringBuffer();
  var _blocks = IncrementalBlockBuffer();
  final _thinking = StringBuffer();
  final List<WorkflowStage> stages = [];
  final List<WorkflowStage> timeline = [];
  final activeBlock = ValueNotifier<ContentBlock?>(null);
  final metaRevision = ValueNotifier<int>(0);
  final usage = <String, Usage>{};
  UsageSummary? _summary;
  UsageSummary? get summary =>
      usage.isEmpty ? null : _summary ??= UsageSummary(usage);
  Usage? latestUsage;
  ModelRole? _activeRole;
  String? _activeModel;
  ModelRole? get activeRole => _activeRole;
  String? get activeModel => _activeModel;
  int? _turnNumber;
  WireU64? _usageSequence;
  bool _hasExternalTool = false;
  bool _trimming = false;
  String? trimNotice;
  final approvals = <String, PayloadApprovalRequested>{};
  String? lastDecision;
  final tools = <String, Payload>{};
  final _toolNames = <String, String>{};
  final _toolDetails = <String, String>{};
  final _blobRefs = <String, BlobRef>{};
  final _toolCompletions = <String, PayloadToolCompleted>{};
  final _toolStartedAt = <String, BigInt>{};
  final _toolCompletedAt = <String, BigInt>{};
  BigInt? _workflowStartedAt;
  BigInt? _workflowCompletedAt;
  BigInt? _firstOutputAt;
  BigInt? _firstAnswerAt;
  BigInt? _lastOutputAt;
  final steps = <String, PayloadPlanUpdated>{};
  final _stepCalls = <String, List<String>>{};
  String? _pendingDelegation;
  String? _executorModel;
  String? get executorModel => _executorModel;
  List<String> stepCalls(String stepId) => _stepCalls[stepId] ?? const [];
  bool _started = false;
  bool? expandWorkflow;
  bool get workflowExpanded => expandWorkflow ?? !terminal;
  PayloadWorktreeUpdated? worktree;
  PayloadCheckpointSaved? checkpoint;
  PayloadError? error;
  TaskState? _state;
  AskState? _saved;
  bool _published = false;

  String get text => _answer.toString();
  String get thinking => _thinking.toString();
  List<ContentBlock> get frozenBlocks => _blocks.frozen;
  bool get hasActiveBlock => activeBlock.value != null;
  bool get hasWorkflow =>
      _thinking.isNotEmpty || tools.isNotEmpty || steps.isNotEmpty;
  bool get terminal => const {
    TaskState.completed,
    TaskState.failed,
    TaskState.cancelled,
    TaskState.budgetExceeded,
  }.contains(state);
  String toolLineFor(String callId) {
    final name = _toolNames[callId] ?? callId;
    final blob = _blobRefs[callId];
    if (blob != null) {
      final completion = _toolCompletions[callId];
      final duration = toolDurationMs(callId);
      return [
        name,
        if (completion != null) completion.success ? '完成' : '失败',
        '${blob.bytes.value} 字节',
        if (duration != null) '耗时 $duration ms',
      ].join(' · ');
    }
    return switch (tools[callId]) {
      PayloadToolCompleted(:final success, :final output) => [
        name,
        success ? '完成' : '失败',
        if (output != null) output.value,
        if (toolDurationMs(callId) case final duration?) '耗时 $duration ms',
      ].join(' · '),
      _ => '$name · 运行中',
    };
  }

  String toolDisplayName(String callId) => _toolNames[callId] ?? callId;
  String? toolDetail(String callId) => _toolDetails[callId];

  bool toolIsRunning(String callId) =>
      !_toolCompletions.containsKey(callId) &&
      tools[callId] is! PayloadToolCompleted;

  BlobRef? toolBlob(String callId) => _blobRefs[callId];

  PayloadToolCompleted? toolCompletion(String callId) =>
      _toolCompletions[callId];

  String? toolInlineOutput(String callId) {
    final completed = _toolCompletions[callId];
    if (completed?.output case final out?) return out.value;
    final entry = tools[callId];
    if (entry is PayloadToolCompleted && entry.output != null) {
      return entry.output!.value;
    }
    return null;
  }

  Iterable<String> get toolLines sync* {
    for (final callId in tools.keys) {
      yield toolLineFor(callId);
    }
  }

  String? toolDurationMs(String callId) {
    final start = _toolStartedAt[callId];
    final end = _toolCompletedAt[callId];
    if (start == null || end == null || end < start) return null;
    return (end - start).toString();
  }

  String? get workflowDurationMs {
    final start = _workflowStartedAt;
    final end = _workflowCompletedAt;
    if (start == null || end == null || end < start) return null;
    return (end - start).toString();
  }

  /// Time to first streamed output token (thinking or answer) in milliseconds.
  int? get ttftMs {
    final start = _workflowStartedAt;
    final first = _firstOutputAt;
    if (start == null || first == null || first < start) return null;
    return (first - start).toInt();
  }

  /// Time to first visible answer token in milliseconds (distinct when reasoning precedes text).
  int? get firstAnswerMs {
    final start = _workflowStartedAt;
    final first = _firstAnswerAt;
    if (start == null || first == null || first < start) return null;
    return (first - start).toInt();
  }

  /// End-to-end elapsed duration for this turn in milliseconds.
  int? get totalDurationMs {
    final start = _workflowStartedAt;
    final end = _workflowCompletedAt ?? _lastOutputAt;
    if (start == null || end == null || end < start) return null;
    return (end - start).toInt();
  }

  /// Active generation window (from first token to last token / completion).
  int? get generationDurationMs {
    final first = _firstOutputAt;
    final last = _lastOutputAt ?? _workflowCompletedAt;
    if (first != null && last != null && last > first) {
      return (last - first).toInt();
    }
    return totalDurationMs;
  }

  /// Output throughput (tokens/second) based on reported/estimated output tokens
  /// over the observed generation window. Returns null when data is insufficient.
  double? get tokensPerSecond {
    final out = summary?.outputTokens;
    final durMs = generationDurationMs;
    if (out == null || out <= 0 || durMs == null || durMs < 50) return null;
    return out * 1000.0 / durMs;
  }

  bool get hasMeta =>
      state != null ||
      usage.isNotEmpty ||
      approvals.isNotEmpty ||
      steps.isNotEmpty ||
      worktree != null ||
      error != null;

  TaskState? get state => switch (_saved) {
    AskState.answered => TaskState.completed,
    AskState.cancelled => TaskState.cancelled,
    AskState.failed when _state == TaskState.budgetExceeded => _state,
    AskState.timedOut ||
    AskState.failed ||
    AskState.interrupted => TaskState.failed,
    _ => _state,
  };

  /// Returns true when the turn's virtualized row layout changed.
  bool bind(HistoryTurn turn) {
    final before = _layoutSignature();
    _turnNumber = turn.number;
    _saved = turn.askState;
    if (terminal) approvals.clear();
    // The Ask writer commits the answer and terminal state atomically. A
    // streaming snapshot contains no answer, even after acknowledged deltas.
    _published = turn.assistantText.isNotEmpty || _saved == AskState.answered;
    if (_published) {
      _answer.clear();
      _blocks.clear();
      activeBlock.value = null;
    }
    metaRevision.value++;
    return _layoutSignature() != before;
  }

  /// Returns true when the turn's virtualized row count changed.
  bool apply(Payload payload, {BigInt? timestampMs}) {
    final before = _layoutSignature();
    switch (payload) {
      case PayloadTextDelta(:final text):
        if (text.isNotEmpty) {
          if (timestampMs != null) {
            _firstOutputAt ??= timestampMs;
            _firstAnswerAt ??= timestampMs;
            _lastOutputAt = timestampMs;
          }
          if (timeline.isEmpty ||
              timeline.last.kind != WorkflowStageKind.text) {
            timeline.add(
              WorkflowStage.text(role: _activeRole, model: _activeModel),
            );
          }
          timeline.last.text.write(text);
        }
        if (_published) {
          metaRevision.value++;
          return false;
        }
        _answer.write(text);
        _blocks.push(text);
        activeBlock.value = _blocks.currentActive();
      case PayloadThinkingDelta(:final text):
        _thinking.write(text);
        if (text.isNotEmpty) {
          if (timestampMs != null) {
            _firstOutputAt ??= timestampMs;
            _lastOutputAt = timestampMs;
          }
          if (stages.isEmpty ||
              stages.last.kind != WorkflowStageKind.thinking ||
              !stages.last.sameActor(_activeRole, _activeModel)) {
            stages.add(
              WorkflowStage.thinking(role: _activeRole, model: _activeModel),
            );
          }
          stages.last.text.write(text);
          if (timeline.isEmpty ||
              timeline.last.kind != WorkflowStageKind.thinking ||
              !timeline.last.sameActor(_activeRole, _activeModel)) {
            timeline.add(
              WorkflowStage.thinking(role: _activeRole, model: _activeModel),
            );
          }
          timeline.last.text.write(text);
        }
        metaRevision.value++;
      case PayloadUsageUpdated(:final usage):
        this.usage[usage.requestId] = usage;
        // Both routes are fixed for the lifetime of this turn.
        if (usage.role == ModelRole.executor) _executorModel = usage.model;
        // The primary request can be reserved before a summarizer runs.
        // Context belongs to the latest event, not the last inserted key.
        latestUsage = usage;
        if (usage.role != ModelRole.summarizer) {
          _activeRole = usage.role;
          _activeModel = usage.model;
        }
        _summary = null;
        metaRevision.value++;
      case PayloadApprovalRequested():
        if (!terminal) approvals[payload.requestId] = payload;
        metaRevision.value++;
      case PayloadApprovalResolved(:final requestId, :final approved):
        final request = approvals.remove(requestId);
        if (request != null) {
          lastDecision =
              '${request.operation} · ${approved ? '已批准一次' : '未获批准'}';
        }
        metaRevision.value++;
      case PayloadTaskStateChanged(:final state):
        _state = state;
        if (state == TaskState.running &&
            timestampMs != null &&
            _workflowStartedAt == null) {
          _workflowStartedAt = timestampMs;
        }
        if (terminal && timestampMs != null) _workflowCompletedAt = timestampMs;
        if (terminal) approvals.clear();
        metaRevision.value++;
      case PayloadError():
        // Older journals may follow a specific workspace or verification
        // failure with a generic Ask terminal diagnostic.
        if (payload.code != 'ask_failed' || error == null) error = payload;
        metaRevision.value++;
      case PayloadToolStarted(:final callId) ||
          PayloadToolCompleted(:final callId) ||
          PayloadBlobRef(:final callId):
        if (!tools.containsKey(callId)) {
          if (stages.isEmpty ||
              stages.last.kind != WorkflowStageKind.tools ||
              !stages.last.sameActor(_activeRole, _activeModel)) {
            stages.add(
              WorkflowStage.tools(role: _activeRole, model: _activeModel),
            );
          }
          stages.last.callIds.add(callId);
          if (timeline.isEmpty ||
              timeline.last.kind != WorkflowStageKind.tools ||
              !timeline.last.sameActor(_activeRole, _activeModel)) {
            timeline.add(
              WorkflowStage.tools(role: _activeRole, model: _activeModel),
            );
          }
          timeline.last.callIds.add(callId);
        }
        if (payload case PayloadToolStarted(:final tool, :final detail)) {
          _toolNames[callId] = tool;
          if (tool == 'delegate_task') _pendingDelegation = callId;
          if (detail != null && detail.trim().isNotEmpty) {
            _toolDetails[callId] = detail.trim();
          }
          if (timestampMs != null) _toolStartedAt[callId] = timestampMs;
          if (!_blobRefs.containsKey(callId)) tools[callId] = payload;
        } else if (payload case PayloadBlobRef(:final blob)) {
          _hasExternalTool = true;
          _blobRefs[callId] = blob;
          // A completion may have arrived first during replay. Keep its
          // status while retaining the external body's metadata.
          tools[callId] = payload;
        } else if (payload case PayloadToolCompleted()) {
          if (_pendingDelegation == callId) _pendingDelegation = null;
          _toolCompletions[callId] = payload;
          if (timestampMs != null) _toolCompletedAt[callId] = timestampMs;
          if (!_blobRefs.containsKey(callId)) tools[callId] = payload;
        }
        metaRevision.value++;
      case PayloadPlanUpdated():
        // The coordinator starts one delegation at a time. It may finish the
        // previous step between ToolStarted and the new Running event.
        final delegation = _pendingDelegation;
        if (payload.state == StepState.running && delegation != null) {
          final calls = _stepCalls.putIfAbsent(payload.stepId, () => []);
          if (!calls.contains(delegation)) calls.add(delegation);
          _pendingDelegation = null;
        }
        steps[payload.stepId] = payload;
        metaRevision.value++;
      case PayloadWorktreeUpdated():
        worktree = payload;
        metaRevision.value++;
      case PayloadCheckpointSaved():
        checkpoint = payload;
        metaRevision.value++;
    }
    final changed = _layoutSignature() != before;
    if (changed) notifyListeners();
    return changed;
  }

  (int, bool, bool, bool) _layoutSignature() =>
      (_blocks.frozen.length, activeBlock.value != null, hasWorkflow, hasMeta);

  @override
  void dispose() {
    activeBlock.dispose();
    metaRevision.dispose();
    super.dispose();
  }
}

typedef _ContextSamples = ({UsageEntry latest, UsageEntry? reading});

final class CompactionFeedback {
  CompactionFeedback(this.state, {this.reason, this.automatic = false})
    : timestamp = DateTime.now();

  final CompactionState state;
  final String? reason;
  final bool automatic;
  final DateTime timestamp;

  String get message => switch (state) {
    CompactionState.running => '正在压缩上下文…',
    CompactionState.completed => '已压缩上下文，保留历史原文',
    CompactionState.partial => '已保存部分摘要，可再次压缩继续',
    CompactionState.empty => '当前暂无需要压缩的已完成对话',
    CompactionState.failed => reason ?? '压缩未完成，已保留原文，请稍后重试',
  };
}

extension CompressionLabel on CompressionConfig {
  String get thresholdLabel {
    final tokens = thresholdTokens;
    if (tokens == null) return '${thresholdPercent ?? 75}%';
    return tokens % 1000 == 0 ? '${tokens ~/ 1000}K' : '$tokens';
  }

  String get ruleLabel => thresholdTokens == null
      ? '达到上下文窗口的 $thresholdLabel'
      : '达到 $thresholdLabel Token';
}

final class SessionController extends ChangeNotifier {
  SessionController(
    this._label,
    this.feed, {
    this.trace,
    this.command,
    this.onUsageChanged,
    FlintSessionBudget? budget,
  }) : _budget = budget ?? FlintSessionBudget();

  final RowTrace? trace;
  final Future<DesktopReply> Function(DesktopCommand)? command;
  final VoidCallback? onUsageChanged;
  String _label;
  String get label => _label;
  // A fresh view must replay the current turn, including partial text, but
  // can start just after the preceding turn's acknowledged terminal event.
  WireU64? replayAfter;
  final SessionFeed feed;
  final generating = ValueNotifier<String?>(null);
  // The inspector follows the head, independently of transcript layout and
  // token deltas. Both approval surfaces share this one dispatch latch.
  final reviewRevision = ValueNotifier<int>(0);
  // The newest row may be outside the transcript's virtualized viewport.
  final streamRevision = ValueNotifier<int>(0);
  final meterRevision = ValueNotifier<int>(0);
  final FlintSessionBudget _budget;
  double? _sessionCostUsd;
  int _costRevision = 0;
  int get _budgetTurn => _turns.firstOrNull?.number ?? 0;
  double? get costLimitUsd => _budget.limitUsd;

  void setCostLimit(double? amount) {
    _budget.limitUsd = amount;
    _budget.dismissedTurn = null;
    _sessionCostUsd = null;
    meterRevision.value++;
    unawaited(_refreshCost());
  }

  Future<void> _refreshCost() async {
    final revision = ++_costRevision;
    // A prior total no longer describes the ledger once a request is added.
    _sessionCostUsd = null;
    if (costLimitUsd == null || !desktopReady) return;
    double? cost;
    try {
      cost = completeCostUsd(await loadUsageTotals());
    } on Object {
      // An unavailable or incomplete ledger must not trigger a cost alert.
    }
    if (_closed || revision != _costRevision || cost == null) return;
    _sessionCostUsd = cost;
    meterRevision.value++;
  }

  FlintBudgetAlert? budgetAlert(
    ContextMeter meter, {
    String? contextRole,
    BudgetConfig? budget,
    BudgetSummary? summary,
    bool beforeSend = false,
  }) {
    if (!beforeSend && _budget.dismissedTurn == _budgetTurn) return null;
    final alert = evaluateBudgetAlert(
      config: FlintBudgetConfig(sessionCostCapUsd: costLimitUsd),
      budget: budget,
      summary: summary,
      contextRole: contextRole,
      meter: _budget.compactedTurn == _budgetTurn
          ? const ContextMeter()
          : meter,
      sessionCostUsd: desktopReady ? _sessionCostUsd : null,
    );
    return alert.severity == FlintBudgetSeverity.none ? null : alert;
  }

  void dismissBudgetAlert() {
    _budget.dismissedTurn = _budgetTurn;
    meterRevision.value++;
  }

  FlintBudgetAlert? nextTurnCostAlert(
    BudgetConfig budget,
    BudgetSummary? summary,
  ) => budgetAlert(
    const ContextMeter(),
    budget: budget,
    summary: summary,
    beforeSend: true,
  );

  final compactionFeedback = ValueNotifier<CompactionFeedback?>(null);
  bool get compacting =>
      compactionFeedback.value?.state == CompactionState.running;
  bool get canCompact =>
      !_closed && command != null && !compacting && generating.value == null;
  Timer? _pollTimer;
  Completer<void>? _pollDelay;

  void dismissCompaction() {
    if (!_closed && !compacting) compactionFeedback.value = null;
  }

  void _cancelPolling() {
    _pollTimer?.cancel();
    _pollTimer = null;
    final delay = _pollDelay;
    _pollDelay = null;
    if (delay != null && !delay.isCompleted) delay.complete();
  }

  Future<void> compactContext() async {
    if (!canCompact) return;
    final id = feed.cursor.sessionId;
    final job = CompactionFeedback(CompactionState.running);
    bool current() => !_closed && identical(compactionFeedback.value, job);
    compactionFeedback.value = job;
    CompactionFeedback result;
    try {
      var reply = await command!(DesktopCommandCompactContext(sessionId: id));
      while (current() &&
          reply is DesktopReplyContextCompaction &&
          reply.state == CompactionState.running) {
        final delay = _pollDelay = Completer<void>();
        _pollTimer = Timer(const Duration(milliseconds: 400), delay.complete);
        await delay.future;
        if (!current()) return;
        _pollDelay = null;
        _pollTimer = null;
        reply = await command!(DesktopCommandCompactionStatus(sessionId: id));
      }
      result = CompactionFeedback(
        reply is DesktopReplyContextCompaction
            ? reply.state
            : CompactionState.failed,
      );
    } on BackendErrorRejected catch (error) {
      result = CompactionFeedback(CompactionState.failed, reason: error.reason);
    } on Object {
      result = CompactionFeedback(
        CompactionState.failed,
        reason: '暂时无法获取压缩状态，请检查连接后重试',
      );
    }
    if (!current()) return;
    if (result.state == CompactionState.completed) {
      _budget.compactedTurn = _budgetTurn;
    }
    // Manual summaries are billed outside the event stream, even on failure.
    onUsageChanged?.call();
    if (costLimitUsd != null) unawaited(_refreshCost());
    compactionFeedback.value = result;
    meterRevision.value++;
  }

  // The daemon journals automatic summaries as a tool pair. Never revive
  // progress while replaying already finished turns.
  void _trackSummary(Payload payload, TurnActivity live) {
    final feedback = compactionFeedback.value;
    if (feedback?.automatic == true && compacting) {
      if (payload case PayloadToolCompleted(
        callId: 'context-summary',
        :final success,
        :final output,
      )) {
        final status = output?.value;
        if (success && status?.contains('部分摘要') != true) {
          _budget.compactedTurn = _budgetTurn;
        }
        compactionFeedback.value = CompactionFeedback(
          !success
              ? CompactionState.failed
              : status?.contains('部分摘要') == true
              ? CompactionState.partial
              : CompactionState.completed,
          reason: success ? null : status,
          automatic: true,
        );
      } else if (live.terminal) {
        compactionFeedback.value = CompactionFeedback(
          CompactionState.failed,
          automatic: true,
        );
      }
    } else if (!live.terminal &&
        payload is PayloadToolStarted &&
        payload.callId == 'context-summary' &&
        payload.tool == 'summarize_context') {
      _cancelPolling();
      compactionFeedback.value = CompactionFeedback(
        CompactionState.running,
        automatic: true,
      );
    }
  }

  // Keep the reservation and measurement separate. A delayed history page
  // can supply a missing count without replacing the current turn's window.
  final _contextByRoute = <(String, String, ModelRole), _ContextSamples>{};
  Object? _contextLookup;
  bool _historyUnavailable = false;
  bool get contextHistoryUnavailable => _historyUnavailable;
  // A disconnect and a new subscription can both occur before the next frame.
  Object _connection = Object();
  Object get connection => _connection;
  HistoryPipe? _terminalPipe;
  final artifactRevision = ValueNotifier<int>(0);
  final _liveChanges = <String, List<FileChange>>{};
  final _liveChangesByNumber = <int, List<FileChange>>{};
  bool _refreshingLiveChanges = false;
  bool _liveChangesQueued = false;

  List<FileChange> liveChangesFor(HistoryTurn turn) {
    if (turn.turnId case final id?) {
      final byId = _liveChanges[id];
      if (byId != null && byId.isNotEmpty) return byId;
    }
    return _liveChangesByNumber[turn.number] ?? const [];
  }

  Future<void> refreshLiveChanges() async {
    if (_closed || !changesReady) return;
    if (_refreshingLiveChanges) {
      _liveChangesQueued = true;
      return;
    }
    _refreshingLiveChanges = true;
    try {
      do {
        _liveChangesQueued = false;
        final reply = await loadChanges();
        if (_closed) return;
        _liveChanges.clear();
        _liveChangesByNumber.clear();
        for (final file in reply.files) {
          _liveChanges.putIfAbsent(file.turnId, () => []).add(file);
          _liveChangesByNumber.putIfAbsent(file.number, () => []).add(file);
        }
        artifactRevision.value++;
      } while (_liveChangesQueued && !_closed && changesReady);
    } on Object {
      // Best-effort live diff hydration; never disrupt live streaming.
    } finally {
      _refreshingLiveChanges = false;
    }
  }

  bool _caughtUp = false;
  PayloadApprovalRequested? _submitted;
  String? _notice;
  String? _stopping;
  final _turns = ListQueue<HistoryTurn>();
  final _activity = <(String, String), TurnActivity>{};
  static const _artifactCacheLimit = 512 * 1024;
  final _artifactCache = <String, _ArtifactCache>{};
  final _expandedArtifacts = <String, String>{};
  final _parsedBlocks = Expando<List<ContentBlock>>();
  final _previews = Expando<List<ContentBlock>>();
  final _rowRevisions = Expando<Object>();
  final _continuations =
      Expando<({int offset, IncrementalBlockBuffer buffer})>();
  final _parseQueue = LinkedHashSet<HistoryTurn>.identity();
  List<HistoryTurn> _inFlight = const [];
  MarkdownBatch? _batch;
  bool _scheduled = false;
  bool _displaced = false;
  Expando<bool> _parseFailures = Expando<bool>();
  // Relative boundaries. The first can move in either direction when the
  // newest turn grows or shrinks, leaving every older boundary untouched.
  final _rowOffsets = <int>[0];
  TurnActivity? _exclusiveHead;
  SessionStatus status = SessionStatus.connecting;
  bool _closed = false;
  bool _paging = false;
  bool pageFailed = false;
  int? _before;
  HistoryPipe? _reader;
  // Pixel coordinates alone force a variable-height list to measure every
  // intervening turn on re-entry. Keep the measured origin of one row too.
  ({int number, int rowFromTop, double offset})? readingAnchor;
  Object historyKey = Object();

  int get length => _turns.length;
  int get rowCount => _rowOffsets.last - _rowOffsets.first;
  HistoryTurn operator [](int index) => _turns.elementAt(index);

  // Turns with attachments already have separate rows. Give the leading
  // text its own slot so publishing the rest cannot resize that paragraph.
  // Count and build use the same bounded split, including for a cold jump.
  static final _blankLine = RegExp(r'\r?\n\r?\n');

  static RegExpMatch? _previewGap(HistoryTurn turn) {
    final text = turn.assistantText;
    if (turn.artifacts.isEmpty ||
        text.length > IncrementalBlockBuffer.maxActiveChars) {
      return null;
    }
    final gap = _blankLine.firstMatch(text);
    if (gap == null || gap.start == 0 || gap.end == text.length) return null;
    return gap;
  }

  static List<ContentBlock> _preview(HistoryTurn turn) {
    final text = turn.assistantText;
    if (text.length > IncrementalBlockBuffer.maxActiveChars) {
      return const [ContentBlock(kind: BlockKind.paragraph, text: '正在解析…')];
    }
    // A terminal line ending closes the last line. Leave the original
    // source intact for worker parsing, selection and failure recovery.
    var end = text.length;
    if (text.endsWith('\n')) end -= text.endsWith('\r\n') ? 2 : 1;
    final gap = _previewGap(turn);
    final start = gap?.end ?? 0;
    return [
      if (gap != null)
        ContentBlock(
          kind: BlockKind.paragraph,
          text: text.substring(0, gap.start),
        ),
      ContentBlock(
        kind: BlockKind.paragraph,
        text: text.substring(start, end),
        sourceStart: start,
      ),
    ];
  }

  // Only a row requested by the viewport can schedule work. Row indexing
  // uses the same provisional count without allocating or parsing previews.
  List<ContentBlock> blocksFor(HistoryTurn turn, {bool scheduleParse = true}) {
    final text = turn.assistantText;
    if (text.isEmpty) return const [];
    final cached = _parsedBlocks[turn];
    if (cached != null) return cached;
    if (scheduleParse &&
        !_closed &&
        _parseFailures[turn] != true &&
        !_inFlight.contains(turn) &&
        _currentIndex(turn) != null) {
      // Keep one active and one pending batch. Fast scrolling displaces
      // older requests. Still-visible rows request again on publication.
      if (_parseQueue.add(turn) &&
          _parseQueue.length > MarkdownBatch.capacity) {
        _parseQueue.remove(_parseQueue.first);
        _displaced = true;
      }
      _scheduleParse();
    }
    final preview = _previews[turn];
    if (preview != null) return preview;
    final blocks = _preview(turn);
    if (scheduleParse) _previews[turn] = blocks;
    return blocks;
  }

  int? _currentIndex(HistoryTurn turn) {
    final index = indexOfTurn(turn.number);
    return index != null && identical(this[index], turn) ? index : null;
  }

  void _scheduleParse() {
    if (_scheduled || _batch != null || _parseQueue.isEmpty) return;
    _scheduled = true;
    scheduleMicrotask(() {
      _scheduled = false;
      if (!_closed && _parseQueue.isNotEmpty && _batch == null) {
        unawaited(_parseVisible());
      }
    });
  }

  Future<void> _parseVisible() async {
    // Bound aggregate work as well as turn count. A single larger answer
    // travels alone and is already bounded by the history frame limit.
    final turns = <HistoryTurn>[];
    var chars = 0;
    while (_parseQueue.isNotEmpty) {
      final next = _parseQueue.first;
      chars += next.assistantText.length;
      if (turns.isNotEmpty && chars > 65536) break;
      turns.add(next);
      _parseQueue.remove(next);
    }
    _inFlight = turns;
    final continuations = <int, IncrementalBlockBuffer>{};
    final texts = <String>[];
    for (final (i, turn) in turns.indexed) {
      final tail = _continuations[turn];
      if (tail != null) continuations[i] = tail.buffer;
      texts.add(turn.assistantText.substring(tail?.offset ?? 0));
    }
    final job = _batch = MarkdownBatch(texts, continuations: continuations);
    var changed = false;
    try {
      final parsed = await job.result;
      if (parsed == null || !identical(job, _batch)) return;
      final changes = <(int, int)>[];
      for (final (i, turn) in turns.indexed) {
        final index = _currentIndex(turn);
        if (index == null) continue;
        final before = _rowOffsets[index + 1] - _rowOffsets[index];
        final preview = _previews[turn]!;
        final resumed = continuations.containsKey(i);
        if (resumed || !listEquals(preview, parsed[i])) {
          _rowRevisions[turn] = Object();
          changed = true;
        }
        _parsedBlocks[turn] = resumed
            ? [...preview.take(preview.length - 1), ...parsed[i]]
            : parsed[i];
        _continuations[turn] = null;
        _previews[turn] = null;
        final delta = _rowCountFor(turn) - before;
        if (delta != 0) changes.add((index, delta));
      }
      if (changes.isNotEmpty) _applyParsedCounts(changes);
    } on StateError catch (error, stack) {
      if (!identical(job, _batch)) return;
      changed = true;
      final changes = <(int, int)>[];
      for (final turn in turns) {
        final index = _currentIndex(turn);
        if (index == null) continue;
        final before = _rowCountFor(turn);
        _continuations[turn] = null;
        _parseFailures[turn] = true;
        _rowRevisions[turn] = Object();
        _previews[turn] = [
          ContentBlock(kind: BlockKind.paragraph, text: turn.assistantText),
        ];
        final delta = _rowCountFor(turn) - before;
        if (delta != 0) changes.add((index, delta));
      }
      if (changes.isNotEmpty) _applyParsedCounts(changes);
      FlutterError.reportError(
        FlutterErrorDetails(
          exception: error,
          stack: stack,
          library: 'Flint Markdown',
        ),
      );
    } finally {
      if (identical(job, _batch)) {
        _batch = null;
        _inFlight = const [];
        final refresh = changed || _displaced;
        _displaced = false;
        if (refresh) notifyListeners();
        _scheduleParse();
      }
    }
  }

  // A snapshot or selection change invalidates work, never the durable
  // event cursor. A late reply cannot publish into a newer batch.
  void cancelParsing() {
    _parseQueue.clear();
    _displaced = false;
    _inFlight = const [];
    _batch?.cancel();
    _batch = null;
    _parseFailures = Expando<bool>();
  }

  int _publishedCount(HistoryTurn turn) =>
      _parsedBlocks[turn]?.length ??
      _previews[turn]?.length ??
      (turn.assistantText.isEmpty
          ? 0
          : _previewGap(turn) == null
          ? 1
          : 2);

  // The last preview slot is still the streaming row until the worker
  // finishes the open paragraph or fence from the authoritative suffix.
  bool hasPendingTail(HistoryTurn turn) => _continuations[turn] != null;

  // A preview is measurable until its rendered content changes. Keep its
  // identity when parsing yields the same paragraph, even after recycling.
  Object? rowMeasurementKey(HistoryTurn turn) =>
      activity(turn) == null ? _rowRevisions[turn] ?? turn : null;

  bool isCompactTurn(HistoryTurn turn) {
    final live = activity(turn);
    if (live != null || turn.artifacts.isNotEmpty) return false;
    final published = _parsedBlocks[turn];
    return published == null ||
        published.length <= 1 &&
            (published.isEmpty || published.first.kind == BlockKind.paragraph);
  }

  int _rowCountFor(HistoryTurn turn) {
    if (isCompactTurn(turn)) return 1;
    final live = activity(turn);
    var count = 1; // Turn header (userText).
    if (live != null && live.hasWorkflow) count++;
    count += _publishedCount(turn);
    if (live != null) {
      count += live.frozenBlocks.length;
      if (live.hasActiveBlock) count++;
    }
    if (turn.artifacts.isNotEmpty) count++;
    if ((live != null && live.hasMeta) ||
        (live == null && turn.askState != null)) {
      count++;
    }
    return count;
  }

  // A batch can finish out of display order. Keep the middle boundary fixed
  // and shift each affected range once, without inspecting unrelated turns.
  void _applyParsedCounts(List<(int, int)> changes) {
    final start = trace?.begin('Flint.offsets');
    changes.sort((a, b) => a.$1.compareTo(b.$1));
    var shift = 0;
    for (final (index, delta) in changes) {
      if (index < length ~/ 2) shift -= delta;
    }
    var first = 0;
    var visited = 0;
    void through(int last) {
      if (shift != 0) {
        for (var i = first; i <= last; i++) {
          _rowOffsets[i] += shift;
        }
        visited += last - first + 1;
      }
      first = last + 1;
    }

    for (final (index, delta) in changes) {
      through(index);
      shift += delta;
    }
    through(length);
    trace?.offsets(start!, OffsetCause.parse, length, rowCount, visited);
  }

  void _rebuildRowOffsets(
    OffsetCause cause, {
    TurnActivity? changed,
    bool append = false,
  }) {
    final start = trace?.begin('Flint.offsets');
    if (changed != null && identical(changed, _exclusiveHead)) {
      _rowOffsets[0] = _rowOffsets[1] - _rowCountFor(_turns.first);
      trace?.offsets(start!, cause, length, rowCount, 1);
      return;
    }
    if (!append) {
      _rowOffsets
        ..clear()
        ..add(0);
      _exclusiveHead = _turns.isEmpty ? null : activity(_turns.first);
    }
    final first = _rowOffsets.length - 1;
    for (var i = first; i < length; i++) {
      final turn = this[i];
      // A journal identity shared by multiple records must update them all.
      if (i != 0 &&
          _exclusiveHead != null &&
          turn.taskId == _turns.first.taskId &&
          turn.turnId == _turns.first.turnId) {
        _exclusiveHead = null;
      }
      _rowOffsets.add(_rowOffsets.last + _rowCountFor(turn));
    }
    trace?.offsets(start!, cause, length, rowCount, length - first);
  }

  ({int turnIndex, int rowFromTop, int turnRowCount}) locateRow(
    int sliverIndex,
  ) {
    final target = sliverIndex + _rowOffsets.first;
    var low = 0;
    var high = length - 1;
    while (low < high) {
      final mid = (low + high + 1) >> 1;
      if (_rowOffsets[mid] <= target) {
        low = mid;
      } else {
        high = mid - 1;
      }
    }
    final turnRowCount = _rowOffsets[low + 1] - _rowOffsets[low];
    final offsetInTurn = target - _rowOffsets[low];
    return (
      turnIndex: low,
      rowFromTop: turnRowCount - 1 - offsetInTurn,
      turnRowCount: turnRowCount,
    );
  }

  ({int index, int top, int bottom})? turnRows(int turnNumber) {
    final turnIndex = indexOfTurn(turnNumber);
    if (turnIndex == null) return null;
    return (
      index: turnIndex,
      top: _rowOffsets[turnIndex + 1] - _rowOffsets.first - 1,
      bottom: _rowOffsets[turnIndex] - _rowOffsets.first,
    );
  }

  int? indexOfAnchor(int turnNumber, int rowFromTop) {
    final rows = turnRows(turnNumber);
    if (rows == null) return null;
    return (rows.top - rowFromTop).clamp(rows.bottom, rows.top);
  }

  int? indexOfTurn(int number) {
    var low = 0;
    var high = length - 1;
    while (low <= high) {
      final mid = (low + high) ~/ 2;
      final candidate = this[mid].number;
      if (candidate == number) return mid;
      if (candidate > number) {
        low = mid + 1;
      } else {
        high = mid - 1;
      }
    }
    return null;
  }

  TurnActivity? activity(HistoryTurn turn) =>
      _activity[(turn.taskId, turn.turnId)];

  TurnActivity? get head => _turns.isEmpty ? null : activity(_turns.first);

  bool get meterCurrent =>
      status == SessionStatus.online &&
      _caughtUp &&
      (generating.value == null ||
          generating.value == _turns.firstOrNull?.taskId);

  static bool _hasReading(Usage usage) =>
      usage.confidence != Confidence.unknown &&
      usage.contextUsed != null &&
      usage.contextUsed! >= 0;

  static int? _capacity(int? value) =>
      value != null && value > 0 ? value : null;

  bool _rememberContext(UsageEntry entry) {
    final usage = entry.usage;
    if (usage.provider == 'local-cli') return false;
    final key = (usage.provider, usage.model, usage.role);
    final old = _contextByRoute[key];
    final measured = _hasReading(usage);
    if (!measured && _capacity(usage.contextLimit) == null) return false;
    bool newerThan(UsageEntry? prior) =>
        prior == null ||
        entry.turnNo > prior.turnNo ||
        (entry.turnNo == prior.turnNo &&
            entry.sequence.compareTo(prior.sequence) > 0);
    final latest = old == null || newerThan(old.latest) ? entry : old.latest;
    final reading = measured && newerThan(old?.reading) ? entry : old?.reading;
    if (old?.latest == latest && old?.reading == reading) return false;
    _contextByRoute.remove(key);
    _contextByRoute[key] = (latest: latest, reading: reading);
    if (_contextByRoute.length > 16) {
      _contextByRoute.remove(_contextByRoute.keys.first);
    }
    return true;
  }

  ContextMeter contextMeter({
    ModelRef? model,
    ModelRole role = ModelRole.executor,
    int? configuredLimit,
    bool useCli = false,
  }) {
    if (useCli) return const ContextMeter();
    final latest = head?.latestUsage;
    final provider = model?.providerId ?? latest?.provider;
    final id = model?.modelId ?? latest?.model;
    final matching =
        latest != null &&
            latest.provider == provider &&
            latest.model == id &&
            latest.role == role &&
            latest.provider != 'local-cli'
        ? latest
        : null;
    final current = matching != null && _hasReading(matching) ? matching : null;
    final saved = _contextByRoute[(provider, id, role)];
    final number = _turns.firstOrNull?.number;
    final last =
        saved != null && number != null && saved.latest.turnNo <= number
        ? saved
        : null;
    final reading = current ?? last?.reading?.usage;
    final window = _capacity(last?.latest.usage.contextLimit);
    // A child request can be the latest event while the selected planner
    // still has its own pinned window for this turn.
    final pinned =
        _capacity(matching?.contextLimit) ??
        (last?.latest.turnNo == number ? window : null);
    final configured = _capacity(configuredLimit);
    return ContextMeter(
      used: reading?.contextUsed,
      limit: pinned ?? configured ?? window,
      confidence: reading?.confidence ?? Confidence.unknown,
      previous: reading != null && (current == null || !meterCurrent),
      configured: pinned == null && configured != null,
    );
  }

  bool get _needsContextHistory {
    final latest = head?.latestUsage;
    if (latest == null) return true;
    if (latest.provider == 'local-cli') return false;
    final saved = _contextByRoute[(latest.provider, latest.model, latest.role)];
    if (latest.role != ModelRole.summarizer &&
        (_hasReading(latest) || saved?.reading != null)) {
      return false;
    }
    // A secondary request can follow a measured primary in the same turn.
    return !_contextByRoute.values.any(
      (samples) =>
          samples.reading?.turnNo == _turns.first.number &&
          (samples.latest.usage.role == ModelRole.planner ||
              (latest.role == ModelRole.summarizer &&
                  samples.latest.usage.role == ModelRole.executor)),
    );
  }

  // A resumed feed may start after the previous turn. Read at most one
  // bounded page of its ledger, never adding these rows to the turn bill.
  Future<void> _restoreContext() async {
    final lookup = _contextLookup = Object();
    _historyUnavailable = false;
    final after = feed.cursor.after;
    final number = _turns.first.number;
    try {
      final page = await loadUsage();
      if (_closed || lookup != _contextLookup) return;
      var changed = false;
      for (final row in page.records.reversed) {
        if (row.turnNo > number ||
            (after != null && row.sequence.compareTo(after) > 0)) {
          continue;
        }
        if (_rememberContext(row)) changed = true;
      }
      if (changed) meterRevision.value++;
    } on Object catch (error) {
      if (error is! BackendError &&
          error is! PipeDisconnected &&
          error is! FormatException &&
          error is! StateError) {
        rethrow;
      }
      if (_closed || lookup != _contextLookup) return;
      _historyUnavailable = true;
      meterRevision.value++;
    }
  }

  bool canTrimTools(TurnActivity live) =>
      !_closed &&
      command != null &&
      meterCurrent &&
      identical(live, head) &&
      !live.terminal &&
      live._hasExternalTool &&
      !live._trimming &&
      _stopping == null &&
      generating.value != null &&
      _turns.first.askState == AskState.streaming;

  Future<void> trimTools(TurnActivity live) async {
    if (!canTrimTools(live)) return;
    live._trimming = true;
    live.trimNotice = '正在请求裁剪…';
    meterRevision.value++;
    String notice;
    try {
      final reply = await command!(
        DesktopCommandTrimTools(sessionId: feed.cursor.sessionId),
      );
      if (reply is! DesktopReplyTrimmed) throw const FormatException();
      notice = reply.count == 0
          ? '当前没有可裁剪的工具输出'
          : '已标记 ${reply.count} 项，后续请求将使用摘要';
    } on BackendErrorRejected {
      notice = '服务拒绝了本次裁剪';
    } on Object catch (error) {
      if (error is! BackendError &&
          error is! PipeDisconnected &&
          error is! FormatException &&
          error is! StateError) {
        rethrow;
      }
      notice = '未收到裁剪确认，不会自动重发';
    } finally {
      live._trimming = false;
    }
    if (_closed || !identical(live, head)) return;
    live.trimNotice = notice;
    meterRevision.value++;
  }

  PayloadApprovalRequested? get approval {
    final live = head;
    if (_closed ||
        command == null ||
        !_caughtUp ||
        status != SessionStatus.online ||
        live == null ||
        live.terminal ||
        _turns.first.askState != AskState.streaming ||
        generating.value != _turns.first.taskId) {
      return null;
    }
    final request = live.approvals.values.singleOrNull;
    if (request == null) return null;
    final waiting = request.operation == 'approve_plan'
        ? TaskState.awaitingPlanApproval
        : TaskState.awaitingApproval;
    return live.state == waiting ? request : null;
  }

  // The daemon has one approval slot per active task. Replay, resolution and
  // a submission in flight are not actionable items.
  int get pendingCount =>
      approval == null || approvalNotice != null ? 0 : head!.approvals.length;

  String? get approvalNotice {
    if (_stopping != null) return '正在停止任务…';
    return identical(_submitted, approval) ? _notice : null;
  }

  void _updateReview() {
    if (_closed) return;
    if (_stopping != generating.value) _stopping = null;
    if (_submitted != null &&
        !identical(head?.approvals[_submitted!.requestId], _submitted)) {
      _submitted = null;
      _notice = null;
    }
    reviewRevision.value++;
    meterRevision.value++;
  }

  void setCaughtUp(bool value) {
    if (_closed || value == _caughtUp) return;
    _caughtUp = value;
    if (value) onUsageChanged?.call();
    if (costLimitUsd != null) unawaited(_refreshCost());
    if (!value) {
      _changesVersion++;
      _connection = Object();
      _contextLookup = null;
      closeTerminal();
    } else if (desktopReady &&
        _turns.isNotEmpty &&
        (_turns.first.number > 1 || head?.terminal == true) &&
        _needsContextHistory) {
      unawaited(_restoreContext());
    }
    _updateReview();
  }

  // Claim synchronously, before opening the pipe. Only a journal resolution
  // or a new request can replace the claim, even after a lost acknowledgement.
  Future<void> respond(PayloadApprovalRequested request, bool approved) async {
    if (!identical(request, approval) || approvalNotice != null) return;
    _submitted = request;
    _notice = '正在提交…';
    _updateReview();
    String notice;
    try {
      final reply = await command!(
        DesktopCommandControl(
          sessionId: feed.cursor.sessionId,
          command: BackendControlReply(
            taskId: _turns.first.taskId!,
            requestId: request.requestId,
            approved: approved,
          ),
        ),
      );
      if (reply is! DesktopReplyAccepted) throw const FormatException();
      notice = '已提交，等待服务确认';
    } on BackendErrorRejected {
      notice = '审批已失效或被服务拒绝';
    } on Object catch (error) {
      if (error is! BackendError &&
          error is! PipeDisconnected &&
          error is! FormatException &&
          error is! StateError) {
        rethrow;
      }
      notice = '未收到确认，请核对任务状态。不会自动重发。';
    }
    if (!_closed && identical(_submitted, request)) {
      _notice = notice;
      _updateReview();
    }
  }

  Future<void> cancel(String task) async {
    if (_closed ||
        command == null ||
        task != generating.value ||
        _stopping == task) {
      return;
    }
    _stopping = task;
    _updateReview();
    try {
      final reply = await command!(
        DesktopCommandCancel(sessionId: feed.cursor.sessionId, taskId: task),
      );
      if (reply is! DesktopReplyAccepted) throw const FormatException();
    } catch (_) {
      if (!_closed && _stopping == task) {
        _stopping = null;
        if (approval case final request?) {
          _submitted = request;
          _notice = '未确认停止，请再次停止任务或核对状态';
        }
        _updateReview();
      }
      rethrow;
    }
  }

  void disconnected() => _setStatus(SessionStatus.reconnecting);

  Future<void> follow({
    void Function(HistoryPage, Duration)? onSnapshot,
    Future<void> Function()? onReconnect,
  }) async {
    try {
      await feed.follow(
        synchronize: (page) async {
          if (status == SessionStatus.reconnecting) await onReconnect?.call();
          synchronize(page);
        },
        accept: accept,
        refreshHistory: needsSnapshot,
        onSnapshot: onSnapshot,
        disconnected: disconnected,
        onCaughtUp: setCaughtUp,
      );
    } on BackendError {
      _setStatus(SessionStatus.rejected);
    } on FormatException {
      _setStatus(SessionStatus.invalid);
    } on StateError {
      _setStatus(SessionStatus.failed);
    }
  }

  void _setStatus(SessionStatus value) {
    if (_closed || status == value) return;
    unawaited(_reader?.close());
    _reader = null;
    status = value;
    _caughtUp = false;
    _contextLookup = null;
    _historyUnavailable = false;
    _connection = Object();
    closeTerminal();
    _changesVersion++;
    final live = head;
    if (live != null && live.approvals.isNotEmpty) {
      live.lastDecision = '连接中断，原审批已失效';
      live.approvals.clear();
      if (!live.hasMeta) _rebuildRowOffsets(OffsetCause.stream, changed: live);
      live.metaRevision.value++;
    }
    _updateReview();
    notifyListeners();
  }

  bool needsSnapshot(EventPage page) => page.events.any((event) {
    final current = _activity[(event.taskId, event.turnId)];
    if (current == null) return true;
    // Snapshots can contain edits even if the next model request failed or
    // the user stopped the turn before an answer was published.
    if (event.payload case PayloadTaskStateChanged(
      state: TaskState.completed ||
          TaskState.failed ||
          TaskState.cancelled ||
          TaskState.budgetExceeded,
    )) {
      return current._saved == AskState.streaming;
    }
    return false;
  });

  void accept(EventDelta event) {
    if (_closed) return;
    if (event.sessionId != feed.cursor.sessionId) {
      throw const FormatException('Unexpected event session');
    }
    final key = (event.taskId, event.turnId);
    final current = _activity.putIfAbsent(key, TurnActivity.new);
    var contextChanged = false;
    if (event.payload case PayloadUsageUpdated(:final usage)) {
      final previous = current._usageSequence;
      if (previous != null && previous.compareTo(event.sequence) >= 0) return;
      current._usageSequence = event.sequence;
      if (current._turnNumber case final number?) {
        contextChanged = _rememberContext(
          UsageEntry(sequence: event.sequence, turnNo: number, usage: usage),
        );
      }
    }
    final layoutChanged = current.apply(
      event.payload,
      timestampMs: BigInt.parse(event.timestamp.value),
    );
    final payload = event.payload;
    if (identical(current, head)) {
      _trackSummary(payload, current);
      if (payload is PayloadTextDelta && payload.text.isNotEmpty ||
          payload is PayloadThinkingDelta && payload.text.isNotEmpty ||
          payload is PayloadToolStarted ||
          payload is PayloadToolCompleted ||
          payload is PayloadPlanUpdated) {
        streamRevision.value++;
      }
      if (!current._started) {
        // Returning to Running after an approval is still the same turn.
        current._started = true;
        replayAfter = feed.cursor.after;
      }
      if (payload is PayloadTaskStateChanged) {
        if (generating.value != null && current.terminal) {
          _changesVersion++;
          unawaited(refreshLiveChanges());
        }
        generating.value = current.terminal ? null : event.taskId;
      }
      if (payload case PayloadToolCompleted(:final callId, success: true)) {
        final name = current.toolDisplayName(callId).toLowerCase();
        if (name == 'apply_patch' ||
            name == 'replace_in_file' ||
            name == 'write_file' ||
            name == 'create_file' ||
            name == 'delete_file') {
          _changesVersion++;
          reviewRevision.value++;
          unawaited(refreshLiveChanges());
        }
      }
      if (payload is PayloadTaskStateChanged ||
          payload is PayloadApprovalRequested ||
          payload is PayloadApprovalResolved ||
          payload is PayloadPlanUpdated) {
        _updateReview();
      } else if (payload is PayloadWorktreeUpdated) {
        reviewRevision.value++;
      } else if (payload is PayloadUsageUpdated || payload is PayloadBlobRef) {
        if (payload is PayloadUsageUpdated) {
          if (_caughtUp) onUsageChanged?.call();
          if (payload.usage.role != ModelRole.summarizer &&
              _hasReading(payload.usage)) {
            _budget.compactedTurn = null;
          }
          if (costLimitUsd != null) unawaited(_refreshCost());
        }
        meterRevision.value++;
      }
    } else if (contextChanged) {
      meterRevision.value++;
    }
    if (layoutChanged && _turns.isNotEmpty) {
      _rebuildRowOffsets(OffsetCause.stream, changed: current);
      notifyListeners();
    }
  }

  bool _bind(HistoryTurn turn) {
    if (turn case HistoryTurn(taskId: final task?, turnId: final id?)) {
      final existing = _activity[(task, id)];
      if (existing != null) {
        if (existing._turnNumber == null &&
            existing._usageSequence != null &&
            existing.latestUsage != null) {
          _rememberContext(
            UsageEntry(
              sequence: existing._usageSequence!,
              turnNo: turn.number,
              usage: existing.latestUsage!,
            ),
          );
        }
        return existing.bind(turn);
      }
      _activity[(task, id)] = TurnActivity()..bind(turn);
    }
    return false;
  }

  // A terminal snapshot may arrive before its last deltas. Reuse only a
  // verified prefix. The worker receives a copy of the unfinished parser,
  // so a cancelled batch can resume again from the same source offset.
  void _keepFrozenPrefix(HistoryTurn turn, TurnActivity live) {
    final answer = turn.assistantText;
    if (live.frozenBlocks.isEmpty ||
        live._answer.length > answer.length ||
        !answer.startsWith(live.text)) {
      return;
    }
    final buffer = live._blocks;
    live._blocks = IncrementalBlockBuffer();
    _continuations[turn] = (offset: live._answer.length, buffer: buffer);
    _previews[turn] = buffer.takeFrozen()
      ..add(
        live.activeBlock.value ??
            const ContentBlock(kind: BlockKind.paragraph, text: '正在解析…'),
      );
  }

  void synchronize(HistoryPage page) {
    if (_closed) return;
    if (page.sessionId != feed.cursor.sessionId) {
      throw const FormatException('Unexpected history session');
    }
    final next = page.turns.firstOrNull;
    final previous = _turns.firstOrNull;
    if (next == null ||
        (previous != null &&
            (next.number < previous.number ||
                (next.number == previous.number &&
                    (next.taskId, next.turnId) !=
                        (previous.taskId, previous.turnId))))) {
      _contextByRoute.clear();
      _contextLookup = null;
      _historyUnavailable = false;
    }
    _changesVersion++;
    if ((next?.number, next?.taskId, next?.turnId) !=
        (previous?.number, previous?.taskId, previous?.turnId)) {
      _undoNotice = null;
      // A delayed control reply belongs to the old head. The very first
      // snapshot can also be loading when the user starts a manual job.
      if (previous != null || next?.askState == AskState.streaming) {
        _cancelPolling();
        compactionFeedback.value = null;
      }
    } else if (compactionFeedback.value?.automatic == true &&
        compacting &&
        next?.askState != AskState.streaming) {
      // A reconnect may deliver the final snapshot without the tool result.
      compactionFeedback.value = null;
    }
    cancelParsing();
    // Keep the already paged tail only when the old head overlaps. A long
    // outage can otherwise splice two disjoint ranges and hide a missing page.
    final overlap = _turns.isEmpty
        ? -1
        : page.turns.indexWhere((turn) => turn.number == _turns.first.number);
    // A snapshot re-decodes even the unchanged overlap. Only the answer
    // determines the Markdown. Keep the new turn's prompt and artifacts.
    if (overlap >= 0) {
      for (final turn in page.turns.skip(overlap)) {
        final index = indexOfTurn(turn.number);
        if (index == null) continue;
        final old = this[index];
        final parsed = _parsedBlocks[old];
        if (turn.assistantText == old.assistantText) {
          if (parsed != null) _parsedBlocks[turn] = parsed;
          if (_continuations[old] case final tail?
              when identical(activity(turn), activity(old))) {
            _continuations[turn] = tail;
            _previews[turn] = _previews[old];
          }
        } else if (activity(turn) case final live?
            when identical(live, activity(old))) {
          _keepFrozenPrefix(turn, live);
        }
      }
    }
    final replaced = page.turns.length - overlap;
    if (overlap < 0 || replaced >= _turns.length) {
      _turns.clear();
      _before = page.nextBefore;
    } else {
      for (var i = 0; i < replaced; i++) {
        _turns.removeFirst();
      }
    }
    for (final turn in page.turns.reversed) {
      _bind(turn);
      _turns.addFirst(turn);
    }
    _rebuildRowOffsets(OffsetCause.snapshot);
    if (readingAnchor case final anchor?
        when indexOfTurn(anchor.number) == null) {
      readingAnchor = null;
      historyKey = Object();
    }
    pageFailed = false;
    final head = _turns.firstOrNull;
    if (feed.endpoint == HistoryPipe.desktop && head?.number == 1) {
      final title = String.fromCharCodes(head!.userText.runes.take(32)).trim();
      if (title.isNotEmpty) _label = title;
    }
    generating.value =
        head?.askState == AskState.streaming && this.head?.terminal != true
        ? head?.taskId
        : null;
    status = SessionStatus.online;
    _updateReview();
    notifyListeners();
  }

  // Keep the long poll independent of scrolling. Admit one page at a time,
  // discard obsolete replies, and never borrow another session's cursor.
  Future<void> older() async {
    final before = _before;
    if (_closed ||
        _paging ||
        before == null ||
        status != SessionStatus.online) {
      return;
    }
    _paging = true;
    final connection = _connection;
    bool current() =>
        !_closed && connection == _connection && _before == before;
    try {
      final pipe = _reader ?? await feed.connect();
      if (!current()) {
        await pipe.close();
        return;
      }
      _reader = pipe;
      final page = await pipe.page(feed.cursor.sessionId, before: before);
      if (!current()) return;
      var append = true;
      for (final turn in page.turns) {
        // Rebinding a shared activity can also change a previously loaded row.
        if (_bind(turn)) append = false;
        _turns.addLast(turn);
      }
      _rebuildRowOffsets(OffsetCause.page, append: append);
      _before = page.nextBefore;
      pageFailed = false;
      notifyListeners();
    } catch (error) {
      if (error is! PipeDisconnected &&
          error is! BackendError &&
          error is! FormatException &&
          error is! StateError) {
        rethrow;
      }
      await _reader?.close();
      _reader = null;
      if (current()) {
        pageFailed = true;
        notifyListeners();
      }
    } finally {
      _paging = false;
    }
  }

  @override
  void dispose() {
    _closed = true;
    _cancelPolling();
    compactionFeedback.dispose();
    reviewRevision.dispose();
    streamRevision.dispose();
    meterRevision.dispose();
    artifactRevision.dispose();
    generating.dispose();
    cancelParsing();
    unawaited(feed.close());
    unawaited(_reader?.close());
    closeTerminal();
    for (final activity in _activity.values) {
      activity.dispose();
    }
    super.dispose();
  }

  String _artifactKey(int turnNumber, String callId) =>
      '$turnNumber\u0000$callId';

  String _artifactIdentity(HistoryArtifact item) => switch (item.body) {
    HistoryBodyInline(:final text) => 'inline:${text.value}',
    HistoryBodyExternal(:final blob) =>
      'external:${blob.hash}:${blob.bytes.value}',
  };

  _ArtifactCache? _cacheFor(HistoryTurn turn, HistoryArtifact item) {
    final key = _artifactKey(turn.number, item.callId);
    final cache = _artifactCache[key];
    if (cache != null && cache.identity != _artifactIdentity(item)) {
      _artifactCache.remove(key);
      return null;
    }
    return cache;
  }

  /// Returns only pages explicitly fetched by the user. A null result means
  /// that no body bytes have been loaded yet.
  String? loadedArtifactText(HistoryTurn turn, HistoryArtifact item) =>
      _cacheFor(turn, item)?.text;

  int artifactOffset(HistoryTurn turn, HistoryArtifact item) =>
      _cacheFor(turn, item)?.nextOffset ?? 0;

  bool artifactCacheFull(HistoryTurn turn, HistoryArtifact item) =>
      _cacheFor(turn, item)?.truncated ?? false;

  bool artifactExpanded(HistoryTurn turn, HistoryArtifact item) {
    final key = _artifactKey(turn.number, item.callId);
    return _expandedArtifacts[key] == _artifactIdentity(item);
  }

  void setArtifactExpanded(
    HistoryTurn turn,
    HistoryArtifact item,
    bool expanded,
  ) {
    final key = _artifactKey(turn.number, item.callId);
    if (expanded) {
      _expandedArtifacts[key] = _artifactIdentity(item);
    } else {
      _expandedArtifacts.remove(key);
    }
  }

  bool artifactComplete(HistoryTurn turn, HistoryArtifact item) {
    final cache = _cacheFor(turn, item);
    return cache != null && cache.fetched && cache.nextOffset == null;
  }

  bool cacheArtifactPage(
    HistoryTurn turn,
    HistoryArtifact item, {
    required int offset,
    required String text,
    required int? nextOffset,
  }) {
    final key = _artifactKey(turn.number, item.callId);
    var cache = _cacheFor(turn, item);
    if (cache == null) {
      cache = _ArtifactCache(_artifactIdentity(item));
      _artifactCache[key] = cache;
    }
    if (cache.fetched && cache.nextOffset != offset) return false;
    final bytes = utf8.encode(text).length;
    if (cache.bytes + bytes > _artifactCacheLimit) {
      cache.truncated = true;
      cache.nextOffset = null;
      artifactRevision.value++;
      return false;
    }
    cache.text += text;
    cache.bytes += bytes;
    cache.nextOffset = nextOffset;
    cache.fetched = true;
    artifactRevision.value++;
    return true;
  }

  Future<DesktopReplyArtifactPage> readArtifact(
    HistoryTurn turn,
    HistoryArtifact item, {
    required int offset,
  }) => _readArtifact(turnId: turn.turnId ?? '', item: item, offset: offset);

  Future<DesktopReplyArtifactPage> readDiff(FileChange file, int offset) =>
      _readArtifact(turnId: file.turnId, item: file.diff, offset: offset);

  Future<DesktopReplyArtifactPage> _readArtifact({
    required String turnId,
    required HistoryArtifact item,
    required int offset,
  }) async {
    final request = DesktopCommandReadArtifact(
      sessionId: feed.cursor.sessionId,
      turnId: turnId,
      callId: item.callId,
      offset: offset,
    );
    final reply =
        await (command ??
            ((request) =>
                HistoryPipe.commandAt(feed.endpoint, request)))(request);
    if (reply is! DesktopReplyArtifactPage) {
      throw const FormatException('Unexpected artifact page');
    }
    final bytes = utf8.encode(reply.text).length;
    if (bytes > 16 * 1024) {
      throw const FormatException('Artifact page exceeds the byte limit');
    }
    if (reply.text.isEmpty && reply.nextOffset == offset) {
      throw const FormatException('Artifact page made no progress');
    }
    if (reply.nextOffset != null && reply.nextOffset != offset + bytes) {
      throw const FormatException('Invalid artifact byte cursor');
    }
    if (reply.nextOffset != null && reply.nextOffset! <= offset) {
      throw const FormatException('Invalid artifact cursor');
    }
    if ((item.kind, item.body) case (
      ArtifactKind.diff,
      HistoryBodyExternal(:final blob),
    )) {
      final total = BigInt.parse(blob.bytes.value);
      final end = BigInt.from(offset + bytes);
      if (end > total || (reply.nextOffset == null) != (end == total)) {
        throw const FormatException('Invalid diff length');
      }
    }
    return reply;
  }

  // Invalidate the entire review, including an open confirmation, on a
  // resync. The undo latch outlives the inspector tab and its async reads.
  int _changesVersion = 0;
  int get changesVersion => _changesVersion;
  bool _undoing = false;
  String? _undoNotice;
  String? get undoNotice => _undoing ? '正在撤销…' : _undoNotice;
  bool get desktopReady =>
      !_closed &&
      command != null &&
      status == SessionStatus.online &&
      _caughtUp;
  bool get changesReady => desktopReady;
  bool get canUndo => changesReady && generating.value == null && !_undoing;

  Future<SessionUsageTotals> loadUsageTotals() async {
    if (!desktopReady) throw const PipeDisconnected();
    final connection = _connection;
    final id = feed.cursor.sessionId;
    final reply = await command!(DesktopCommandReadUsageTotals(sessionId: id));
    if (!desktopReady || connection != _connection) {
      throw const PipeDisconnected();
    }
    if (reply is! DesktopReplyUsageTotals || reply.sessionId != id) {
      throw const FormatException('Unexpected usage totals');
    }
    return reply.totals..validate();
  }

  Future<DesktopReplyUsagePage> loadUsage({WireU64? before}) async {
    if (!desktopReady) throw const PipeDisconnected();
    final connection = _connection;
    const limit = 12;
    final id = feed.cursor.sessionId;
    final reply = await command!(
      DesktopCommandReadUsage(
        sessionId: id,
        beforeSequence: before,
        limit: limit,
      ),
    );
    if (!desktopReady || connection != _connection) {
      throw const PipeDisconnected();
    }
    const invalid = FormatException('Invalid usage page');
    if (reply is! DesktopReplyUsagePage ||
        reply.sessionId != id ||
        reply.records.length > limit) {
      throw invalid;
    }
    final ids = <String>{};
    var upper = before;
    for (final row in reply.records) {
      if (row.turnNo < 1 ||
          row.sequence.value == '0' ||
          (upper != null && row.sequence.compareTo(upper) >= 0) ||
          row.usage.requestId.trim().isEmpty ||
          !ids.add(row.usage.requestId)) {
        throw invalid;
      }
      upper = row.sequence;
    }
    final next = reply.nextBeforeSequence;
    if (next != null &&
        (reply.records.length != limit || next != upper || next.value == '1')) {
      throw invalid;
    }
    return reply;
  }

  String? get terminalTurn => _turns.firstOrNull?.turnId;

  void closeTerminal() {
    final pipe = _terminalPipe;
    _terminalPipe = null;
    if (pipe != null) unawaited(pipe.close());
  }

  Future<TerminalBatch?> readTerminal(
    String turn,
    WireU64 after, {
    required bool Function() visible,
  }) async {
    final connection = _connection;
    final id = feed.cursor.sessionId;
    bool current() =>
        desktopReady &&
        connection == _connection &&
        id == feed.cursor.sessionId &&
        turn == terminalTurn &&
        visible();
    if (!current()) throw const PipeDisconnected();
    final request = DesktopCommandReadTerminal(
      sessionId: id,
      turnId: turn,
      after: after,
    );
    final TerminalBatch? result;
    if (feed.openPipe != null || command == HistoryPipe.command) {
      // A dedicated worker lives only while this particular view is reading.
      final pipe = _terminalPipe ?? await feed.connect();
      if (!current()) {
        await pipe.close();
        throw const PipeDisconnected();
      }
      _terminalPipe = pipe;
      result = await pipe.terminal(request);
    } else {
      result = await TerminalBatch.read(request, (query) {
        if (!current()) throw const PipeDisconnected();
        return command!(query);
      });
    }
    if (!current()) throw const PipeDisconnected();
    return result;
  }

  Future<DesktopReplySessionSnapshots> loadSnapshots() async {
    if (!desktopReady) throw const PipeDisconnected();
    final connection = _connection;
    final sessionId = feed.cursor.sessionId;
    final reply = await command!(
      DesktopCommandListSessionSnapshots(sessionId: sessionId),
    );
    if (!desktopReady || connection != _connection) {
      throw const PipeDisconnected();
    }
    final ids = <String>{};
    if (reply is! DesktopReplySessionSnapshots ||
        reply.snapshots.length > 1024 ||
        reply.snapshots.any(
          (row) =>
              row.sessionId != sessionId ||
              row.snapshotId.isEmpty ||
              !ids.add(row.snapshotId) ||
              row.relativePath.isEmpty ||
              row.relativePath.startsWith('/') ||
              row.relativePath.contains(r'\') ||
              row.relativePath.contains(':') ||
              row.relativePath.split('/').contains('..'),
        )) {
      throw const FormatException('Invalid session snapshots');
    }
    return reply;
  }

  Future<SnapshotDiffPreview> previewSnapshot(SnapshotEntry row) async {
    if (!desktopReady || row.sessionId != feed.cursor.sessionId) {
      throw const PipeDisconnected();
    }
    final connection = _connection;
    final reply = await command!(
      DesktopCommandPreviewSnapshotDiff(
        sessionId: row.sessionId,
        snapshotId: row.snapshotId,
      ),
    );
    if (!desktopReady || connection != _connection) {
      throw const PipeDisconnected();
    }
    if (reply is! DesktopReplySnapshotDiff ||
        reply.preview.snapshotId != row.snapshotId ||
        reply.preview.relativePath != row.relativePath) {
      throw const FormatException('Unexpected snapshot preview');
    }
    return reply.preview;
  }

  Future<String?> restoreSnapshot(SnapshotEntry row, int version) async {
    if (!canUndo ||
        compacting ||
        pendingCount != 0 ||
        version != _changesVersion ||
        row.sessionId != feed.cursor.sessionId) {
      throw const PipeDisconnected();
    }
    final connection = _connection;
    _undoing = true;
    reviewRevision.value++;
    try {
      final reply = await command!(
        DesktopCommandRestoreSnapshot(
          sessionId: row.sessionId,
          snapshotId: row.snapshotId,
        ),
      );
      if (!desktopReady || connection != _connection) {
        throw const PipeDisconnected();
      }
      if (reply is! DesktopReplySnapshotRestored) throw const FormatException();
      return reply.backupSnapshotId;
    } finally {
      _undoing = false;
      if (!_closed) {
        _changesVersion++;
        reviewRevision.value++;
        unawaited(refreshLiveChanges());
      }
    }
  }

  Future<DesktopReplyChanges> loadChanges({int? before}) async {
    if (!changesReady) throw const PipeDisconnected();
    final reply = await command!(
      DesktopCommandChanges(sessionId: feed.cursor.sessionId, before: before),
    );
    const invalid = FormatException('Invalid changes page');
    if (reply is! DesktopReplyChanges || reply.files.length > 96) throw invalid;
    // The daemon pages whole turns, newest first. Never offer to restore
    // an ambiguous turn or disclose the same path twice in a confirmation.
    final turns = <String>{};
    final paths = <String>{};
    final calls = <String>{};
    FileChange? last;
    for (final file in reply.files) {
      if (file.number == 0 ||
          (before != null && file.number >= before) ||
          file.turnId.isEmpty ||
          file.path.isEmpty ||
          file.diff.kind != ArtifactKind.diff ||
          file.diff.callId.isEmpty) {
        throw invalid;
      }
      if (last == null || file.number < last.number) {
        if (!turns.add(file.turnId)) throw invalid;
        paths.clear();
        calls.clear();
      } else if (file.number != last.number ||
          file.turnId != last.turnId ||
          file.undone != last.undone ||
          (file.canRedo ?? false) != (last.canRedo ?? false)) {
        throw invalid;
      }
      if (!paths.add(file.path) ||
          !calls.add(file.diff.callId) ||
          paths.length > 32) {
        throw invalid;
      }
      last = file;
    }
    if (reply.nextBefore != null &&
        (reply.nextBefore != last?.number || reply.nextBefore! <= 1)) {
      throw invalid;
    }
    // Each registered checkout belongs to exactly one turn on this page.
    // Old replies and turns without a Git checkout omit the binding.
    for (final tree in reply.worktrees ?? const <TurnWorktree>[]) {
      if (!turns.remove(tree.turnId) ||
          tree.path.trim().isEmpty ||
          tree.branch.trim().isEmpty ||
          tree.baseCommit.trim().isEmpty) {
        throw invalid;
      }
    }
    return reply;
  }

  Future<List<WorktreeFileCheck>> checkWorktree(
    TurnWorktree tree,
    List<FileChange> files,
    int version,
  ) async {
    if (!canUndo || version != _changesVersion) throw const PipeDisconnected();
    const invalid = FormatException('Invalid worktree check');
    if (tree.verified == false ||
        files.isEmpty ||
        files.length > 32 ||
        files.any((file) => file.turnId != tree.turnId || file.undone)) {
      throw invalid;
    }
    final id = feed.cursor.sessionId;
    final reply = await command!(
      DesktopCommandCheckWorktree(sessionId: id, turnId: tree.turnId),
    );
    if (!canUndo || version != _changesVersion) throw const PipeDisconnected();
    // Both queries use the journal's path order. Never attach a partial
    // result or a check from a different checkout to the displayed diffs.
    if (reply is! DesktopReplyWorktreeCheck ||
        reply.sessionId != id ||
        reply.number != files.first.number ||
        reply.worktree.verified != true ||
        reply.worktree.turnId != tree.turnId ||
        reply.worktree.path != tree.path ||
        reply.worktree.branch != tree.branch ||
        reply.worktree.baseCommit != tree.baseCommit ||
        reply.files.length != files.length) {
      throw invalid;
    }
    for (var i = 0; i < files.length; i++) {
      if (reply.files[i].path != files[i].path) throw invalid;
    }
    return reply.files;
  }

  Future<void> undoTurn(FileChange file, int version) async {
    if (!canUndo || file.undone || version != _changesVersion) return;
    _undoing = true;
    reviewRevision.value++;
    String notice;
    try {
      final reply = await command!(
        DesktopCommandUndo(
          sessionId: feed.cursor.sessionId,
          turnId: file.turnId,
        ),
      );
      if (reply is! DesktopReplyAccepted) throw const FormatException();
      notice = '已撤销第 ${file.number} 轮';
    } on BackendErrorRejected catch (error) {
      notice = error.reason;
    } on Object catch (error) {
      if (error is! BackendError &&
          error is! PipeDisconnected &&
          error is! FormatException &&
          error is! StateError) {
        rethrow;
      }
      notice = '未收到撤销确认，请核对变更。不会自动重发。';
    } finally {
      _undoing = false;
    }
    if (_closed) return;
    _undoNotice = notice;
    _changesVersion++;
    reviewRevision.value++;
    unawaited(refreshLiveChanges());
  }

  Future<void> redoTurn(FileChange file, int version) async {
    if (!canUndo ||
        !file.undone ||
        file.canRedo != true ||
        version != _changesVersion) {
      return;
    }
    _undoing = true;
    reviewRevision.value++;
    String notice;
    try {
      final reply = await command!(
        DesktopCommandRedo(
          sessionId: feed.cursor.sessionId,
          turnId: file.turnId,
        ),
      );
      if (reply is! DesktopReplyAccepted) throw const FormatException();
      notice = '已恢复第 ${file.number} 轮的更改';
    } on BackendErrorRejected catch (error) {
      notice = error.reason;
    } on Object catch (error) {
      if (error is! BackendError &&
          error is! PipeDisconnected &&
          error is! FormatException &&
          error is! StateError) {
        rethrow;
      }
      notice = '未收到恢复确认，请核对变更。不会自动重发。';
    } finally {
      _undoing = false;
    }
    if (_closed) return;
    _undoNotice = notice;
    _changesVersion++;
    reviewRevision.value++;
    unawaited(refreshLiveChanges());
  }
}

final class _ArtifactCache {
  _ArtifactCache(this.identity);
  final String identity;
  String text = '';
  int bytes = 0;
  int? nextOffset;
  bool fetched = false;
  bool truncated = false;
}
