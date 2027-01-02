import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:math' as math;

import 'package:flutter/physics.dart';
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart' hide StepState;

import '../budget_monitor.dart';
import '../generated/protocol.dart';
import '../ipc/connection_supervisor.dart';
import '../ipc/daemon_transport.dart';
import '../ipc/history_pipe.dart';
import '../ipc/remote_profiles.dart';
import '../ipc/session_feed.dart';
import '../session_controller.dart';
import 'budget_banner.dart';
import 'choice_prompt.dart';
import 'composer.dart';
import 'desktop_shortcuts.dart';
import 'display_prefs.dart';
import 'follow_up_tray.dart';
import 'goal_card.dart';
import 'line_delta.dart';
import 'inspector.dart';
import 'primitives.dart';
import 'prompt_snippets.dart';
import 'search_palette.dart';
import 'sent_images.dart';
import 'session_export.dart';
import 'session_tags.dart';
import 'settings.dart';
import 'shortcuts_overlay.dart';
import 'sidebar.dart';
import 'tokens.dart';
import 'transcript.dart';
import 'updates.dart';
import 'workspace_launchpad.dart';

const _windowChannel = MethodChannel('flint/window');

/// Clean-sheet 3-pane Flint desktop workbench shell with:
/// - Gesture-locked 0ms resize handles (`200..360` left, `260..520` right)
/// - Interruptible critically damped `drawerSpring` sidebars
/// - Seamless borderless top bar with ONE single Inspector toggle button
/// - Spacious borderless `WorkspaceLaunchpad` <-> `FlintTranscript` via `FlintFadeIn`
/// - Full keyboard shortcuts (`Ctrl+N`, `Ctrl+K`, `Ctrl+B`, `Ctrl+Alt+B`,
///   `Ctrl+,`, `Ctrl+/`, `Ctrl+1..9`, `Alt+Up/Down`, `Esc`)
class FlintShell extends StatefulWidget {
  const FlintShell({
    super.key,
    required this.dark,
    required this.onToggleTheme,
    this.command,
    this.feedFactory,
    this.pickWorkspace,
    this.profiles,
    this.displayFile,
    this.snippetStore = const PromptSnippetStore(),
  });

  final bool dark;
  final VoidCallback onToggleTheme;
  final PromptSnippetStore snippetStore;
  final Future<DesktopReply> Function(DesktopCommand)? command;
  final SessionFeed Function(ChatSession)? feedFactory;
  final Future<String?> Function()? pickWorkspace;
  final DaemonProfileStore? profiles;
  final File? displayFile;

  @override
  State<FlintShell> createState() => _FlintShellState();
}

typedef _TurnSelection = ({
  bool cli,
  String? engineId,
  bool planner,
  ModelRef? model,
  AgentMode? mode,
});

class _FlintShellState extends State<FlintShell> {
  late DaemonProfileStore _profiles;
  // A connection switch replaces the workbench, but reading preferences and
  // their pending file writes belong to the window.
  late final _display = DisplayPrefs(
    file: widget.displayFile,
    onSaveError: () => _key.currentState?._showNotice('阅读偏好已生效，但未能保存到本机。'),
  );
  var _key = GlobalKey<_WorkbenchState>();
  DaemonEndpointProfile? _active;
  bool _showConnections = false;
  bool _hideToTray = true;

  @override
  void initState() {
    super.initState();
    _windowChannel.setMethodCallHandler(
      (call) async => _key.currentState?._handleWindowCall(call),
    );
    _attachProfiles();
  }

  @override
  void didUpdateWidget(FlintShell oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.profiles != oldWidget.profiles) {
      _resetWorkbench();
      _profiles.removeListener(_selectionChanged);
      if (oldWidget.profiles == null) _profiles.dispose();
      _attachProfiles();
    } else if ((widget.command == null) != (oldWidget.command == null)) {
      _resetWorkbench();
    }
  }

  void _attachProfiles() {
    _active = null;
    final store = _profiles = widget.profiles ?? DaemonProfileStore.memory();
    // Do not start the native daemon while a saved selection is loading.
    if (widget.profiles == null) {
      _listen();
    } else {
      unawaited(
        store.ready.then((_) {
          if (mounted && store == _profiles && _active == null) {
            setState(_listen);
          }
        }),
      );
    }
  }

  void _listen() {
    _active = _profiles.active;
    _profiles.addListener(_selectionChanged);
  }

  void _selectionChanged() {
    final next = _profiles.active;
    final old = _active!;
    if (identical(old, next)) return;
    final sameEndpoint =
        old.id == next.id &&
        old.kind == next.kind &&
        old.host == next.host &&
        old.port == next.port &&
        old.socketPath == next.socketPath;
    if (!sameEndpoint) _resetWorkbench();
    setState(() => _active = next);
  }

  void _resetWorkbench() {
    // Session IDs, drafts and approvals are scoped to one destination.
    // Stop I/O immediately, even before Flutter unmounts the old subtree.
    final previous = _key.currentState;
    previous?._transport.dispose();
    _showConnections = previous?._showSettings ?? _showConnections;
    _hideToTray = previous?._hideToTray ?? _hideToTray;
    _key = GlobalKey<_WorkbenchState>();
  }

  @override
  void dispose() {
    _windowChannel.setMethodCallHandler(null);
    _display.dispose();
    _profiles.removeListener(_selectionChanged);
    if (widget.profiles == null) _profiles.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => _active == null
      ? const SizedBox.shrink()
      : _Workbench(
          key: _key,
          shell: widget,
          display: _display,
          profiles: _profiles,
          profile: _active!,
          showConnections: _showConnections,
          hideToTray: _hideToTray,
        );
}

class _Workbench extends StatefulWidget {
  const _Workbench({
    super.key,
    required this.shell,
    required this.display,
    required this.profiles,
    required this.profile,
    required this.showConnections,
    required this.hideToTray,
  });

  final FlintShell shell;
  final DisplayPrefs display;
  final DaemonProfileStore profiles;
  final DaemonEndpointProfile profile;
  final bool showConnections;
  final bool hideToTray;

  @override
  State<_Workbench> createState() => _WorkbenchState();
}

class _WorkbenchState extends State<_Workbench> with TickerProviderStateMixin {
  FlintShell get shell => widget.shell;
  DaemonProfileStore get _profiles => widget.profiles;
  bool get _local => widget.profile.kind == DaemonEndpointKind.localDefault;
  late final _transport = DaemonTransport(
    widget.profile,
    commandOverride: shell.command == null
        ? null
        : (cmd) => shell.command!(cmd),
    startDaemon: Platform.isWindows || shell.command != null
        ? null
        : _startDaemon,
    onChanged: _connectionChanged,
  );
  HistoryPipeOpener? get _openPipe =>
      shell.command == null ? _transport.openPipe : null;

  static const _minLeft = 200.0;
  static const _maxLeft = 360.0;
  static const _minRight = 260.0;
  static const _maxRight = 520.0;

  final _composerCtrl = TextEditingController();
  final _composerKey = GlobalKey();
  final _composerHeight = ValueNotifier<double>(224);
  final _composerFocus = FocusNode();
  final _searchCtrl = TextEditingController();
  final _searchFocus = FocusNode();
  final _sidebarKey = GlobalKey<FlintSidebarState>();
  DisplayPrefs get _display => widget.display;
  final _topTitleCtrl = TextEditingController();
  final _topTitleFocus = FocusNode();

  late final _leftDrawer = AnimationController.unbounded(
    vsync: this,
    value: 1.0,
  );
  late final _rightDrawer = AnimationController.unbounded(
    vsync: this,
    value: 0.0,
  );
  late final AnimationController _settingsAnim =
      AnimationController.unbounded(vsync: this, value: 0.0)
        ..addStatusListener((_) {
          if (!_showSettings &&
              !_settingsAnim.isAnimating &&
              _settingsAnim.value <= 0.002 &&
              mounted) {
            _settingsAnim.value = 0.0;
            setState(() {});
          }
        });

  late final Animation<double> _settingsOpacity = ClampedAnimation(
    _settingsAnim,
  );
  bool _leftOpen = true;
  bool _rightOpen = false;
  static const _defaultLeft = 268;
  static const _defaultRight = 380;

  late final _leftWidth = AnimationController(
    vsync: this,
    lowerBound: _minLeft,
    upperBound: _maxLeft,
    value: _defaultLeft.toDouble(),
  );
  late final _rightWidth = AnimationController(
    vsync: this,
    lowerBound: _minRight,
    upperBound: _maxRight,
    value: _defaultRight.toDouble(),
  );
  int _inspectorTab = 0;
  final List<InspectorFilePreview> _openedFiles = [];
  int _activeFileIndex = 0;
  String? _focusChangePath;
  bool _showSettings = false;
  SettingsPage _settingsPage = SettingsPage.providers;
  bool _goalEditing = false;
  final _goalFocus = FocusNode();
  final _failedGoalDrafts = <String, SessionGoal>{};
  int _shortcutRequest = 0;
  late final _updates = FlintUpdates(
    (command) => _local
        ? _exec(command)
        : Future.error(const BackendErrorRejected(reason: '请切换到本机内置服务后检查更新。')),
    () => _hasActiveTasks,
    () => _confirmQuit(stopDaemon: false),
  );
  bool _showSearchPalette = false;
  bool _hideToTray = true;
  bool _confirmingQuit = false;
  bool _checkingQuit = false;
  int? _quitActiveTasks;

  DesktopShortcuts _shortcuts = DesktopShortcuts(null);
  DesktopSettings get _settings => _currentSettings;
  set _settings(DesktopSettings next) {
    if (next.shortcuts != _currentSettings.shortcuts) {
      _shortcuts = DesktopShortcuts(next.shortcuts);
    }
    final changed = !_currentSettings.budget.sameAs(next.budget);
    _currentSettings = next;
    if (changed) {
      for (final state in _budgets.values) {
        state.dismissedTurn = null;
      }
      _resetBudget();
    }
  }

  DesktopSettings _currentSettings = const DesktopSettings(
    providers: [],
    models: [],
    routing: RoleRouting(),
    leftWidth: _defaultLeft,
    rightWidth: _defaultRight,
  );
  List<Workspace> _workspaces = const [];
  int _aliasRevision = 0;
  List<ChatSession> _sessions = const [];
  int? _nextSessionsBefore;
  bool _loadingMoreSessions = false;

  List<ChatSession> _archivedSessions = const [];
  int? _nextArchivedBefore;
  bool _archivedExpanded = false;
  bool _loadingArchived = false;
  bool _loadingMoreArchived = false;
  int _tagRevision = 0;
  List<String> _sessionTags = const [];
  String? _selectedSessionTag;

  bool _renamingTopTitle = false;
  String? _notice;
  int? _aliasNoticeFor;
  String _lastNotice = '';
  Timer? _noticeTimer;

  String? get _statusMessage {
    // Keep the native launch diagnostics. Forwarded connections are managed
    // entirely from Settings, including manual retries after protocol errors.
    if (!_local || _transport.status.phase != ConnectionPhase.disconnected) {
      return null;
    }
    return switch (_transport.status.reason) {
      DesktopDaemonMismatch() =>
        '检测到另一目录的旧版 Flint 后台仍在运行，请先从右下角系统托盘完全退出旧版 Flint 后点击重试。',
      DesktopDaemonPermissionDenied() =>
        '无法访问本地服务，请检查 ~/.flint 目录（0700）和 history.sock（0600）的所有者与权限后重试。',
      DesktopDaemonMissing() =>
        Platform.isWindows
            ? '未找到同目录的 flint-daemon.exe，请确认完整解压安装包后点击重试。'
            : '无法启动同目录的 flint-daemon，请检查安装包和执行权限后重试。',
      _ => '无法读取会话，请检查服务版本和连接设置。',
    };
  }

  String? _lastStatusMessage;

  // Draft & active session state
  // Refreshing page one can evict the selected session from the sidebar.
  final _activeSession = ValueNotifier<ChatSession?>(null);
  ChatSession? get _activeMeta => _activeSession.value;
  String? get _selectedSessionId => _activeMeta?.sessionId;
  double _switchDir = 1.0;
  Workspace? _draftWorkspace;
  ModelRef? _draftModel;
  bool _draftCli = false;
  String? _draftEngineId;
  final _plannerSessions = <String?>{};
  final _readingPositions = <String, TranscriptPosition>{};
  final _drafts = <String?, TextEditingValue>{};
  final _draftImages = <String?, List<PendingImage>>{};
  final _draftQuotes = <String?, List<PendingQuote>>{};
  AgentMode _draftApprovalMode = AgentMode.sandboxAuto;
  final _selections = <String, ({int revision, ChatSession session})>{};
  int _selectionRevision = 0;
  int _imageSeq = 0;
  int _quoteSeq = 0;
  final _sending = <String?>{};
  final _selecting = <String>{};
  final _needsSync = <String>{};
  final _selectionErrors = <String, String>{};
  bool _savingRoute = false;
  bool get _changing => _savingRoute || _selecting.contains(_selectedSessionId);
  bool get _sendingHere => _sending.contains(_selectedSessionId);
  final _followUps = Expando<FollowUps>();
  bool get _selectionBlocked =>
      _sendBlocked || _activeController?.generating.value != null;
  bool get _sendBlocked =>
      _changing ||
      _sendingHere ||
      _needsSync.contains(_selectedSessionId) ||
      _activeController?.compacting == true;
  bool get _orchestrating => _plannerSessions.contains(_selectedSessionId);
  String? _sendError;
  String? _lastSendError;
  int _lastPending = 0;
  final Set<String> _dismissedChoices = {};
  String? _cachedChoiceKey;
  AiChoicePrompt? _cachedChoice;

  final Map<int, String?> _branches = {};
  final Map<int, bool> _directWorkspaces = {};
  final _renamingWorkspaces = <int>{};
  List<PromptTemplate> _promptTemplates = const [];
  int? _promptTemplatesWsId;
  int _templateRequest = 0;
  bool _promptTemplatesLoaded = false;
  final Map<String, SessionController> _controllers = {};
  final _budgets = <String, FlintSessionBudget>{};
  BudgetSummary? _budgetSummary;
  int _budgetRequest = 0;
  Timer? _budgetRefresh;
  Timer? _budgetMidnight;
  final List<String> _recentIds = [];
  static const _maxIdleControllers = 2;

  Future<DesktopReply> _exec(DesktopCommand cmd) => _transport.command(cmd);

  bool get _needsBudget =>
      _showSettings || _settings.budget.appliesTo(_selectedSessionId);

  void _resetBudget() {
    _budgetRequest++;
    _budgetSummary = null;
    _budgetRefresh?.cancel();
    if (_needsBudget) unawaited(_refreshBudget());
  }

  // Usage from a background conversation also changes today's spend.
  void _usageChanged() {
    if (!mounted || !_needsBudget || _budgetRefresh?.isActive == true) return;
    _budgetRefresh = Timer(const Duration(milliseconds: 120), () {
      if (mounted && _needsBudget) unawaited(_refreshBudget());
    });
  }

  Future<BudgetSummary?> _refreshBudget({bool beforeSend = false}) async {
    _budgetRefresh?.cancel();
    final request = ++_budgetRequest;
    final id = _selectedSessionId;
    BudgetSummary? summary;
    try {
      summary = await readBudgetSummary(_exec, id);
    } on Object {
      if (mounted && request == _budgetRequest && beforeSend) {
        _showNotice('暂时无法核对预算，本次发送未检查费用上限');
      }
    }
    if (!mounted || id != _selectedSessionId) return null;
    if (request == _budgetRequest) {
      setState(() => _budgetSummary = summary);
    }
    return summary;
  }

  void _watchUtcDay() {
    final now = DateTime.now().toUtc();
    final next = DateTime.utc(now.year, now.month, now.day + 1);
    _budgetMidnight = Timer(next.difference(now), () {
      if (!mounted) return;
      setState(_resetBudget);
      _watchUtcDay();
    });
  }

  AgentMode get _currentApprovalMode {
    final id = _selectedSessionId;
    if (id == null) return _draftApprovalMode;
    return _selections[id]?.session.mode ?? AgentMode.sandboxAuto;
  }

  Future<DesktopReplySessions> _readSessions(
    DesktopCommandSessions cmd, {
    String? only,
  }) async {
    final revision = ++_selectionRevision;
    final reply = await _exec(cmd);
    if (reply is! DesktopReplySessions) throw const FormatException();
    return _reconcileSessions(reply, revision, only: only);
  }

  DesktopReplySessions _reconcileSessions(
    DesktopReplySessions reply,
    int revision, {
    String? only,
  }) {
    // A read on another pipe may predate a confirmed change or a newer read.
    ChatSession reconcile(ChatSession session) {
      final id = session.sessionId;
      if (only != null && only != id) return session;
      final saved = _selections[id];
      if (saved != null && saved.revision > revision) {
        final latest = saved.session;
        return _withSelection(
          session,
          model: latest.model,
          planner: latest.planner,
          cli: latest.cli,
          engineId: latest.cliEngineId,
          mode: latest.mode,
        );
      }
      _selections[id] = (revision: revision, session: session);
      return session;
    }

    return DesktopReplySessions(
      sessions: reply.sessions.map(reconcile).toList(),
      settings: reply.settings,
      workspaces: reply.workspaces,
      nextBefore: reply.nextBefore,
    );
  }

  @override
  void initState() {
    super.initState();
    _hideToTray = widget.hideToTray;
    if (widget.showConnections) {
      _settingsPage = SettingsPage.connections;
      _showSettings = true;
      _settingsAnim.value = 1;
    }
    _watchUtcDay();
    _measureComposer();
    _transport.supervisor.reconnectNow();
  }

  @override
  void didUpdateWidget(_Workbench oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.shell.command != shell.command &&
        _transport.status.phase == ConnectionPhase.disconnected) {
      _transport.supervisor.reconnectNow();
    }
  }

  bool _dialogOpen = false;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    final covered = ModalRoute.isCurrentOf(context) == false;
    if (_dialogOpen && !covered) _restoreComposer();
    _dialogOpen = covered;
  }

  FocusNode? _returnFocus() {
    if (!mounted || _dialogOpen || _showSettings || _showSearchPalette) {
      return null;
    }
    if (_renamingTopTitle) return _topTitleFocus;
    return _sidebarKey.currentState?.renameFocus ?? _composerFocus;
  }

  void _restoreComposer() {
    WidgetsBinding.instance.addPostFrameCallback((_) {
      _returnFocus()?.requestFocus();
    });
  }

  void _measureComposer() {
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      final height = _composerKey.currentContext?.size?.height;
      if (height != null) _composerHeight.value = height;
    });
  }

  @override
  void dispose() {
    _noticeTimer?.cancel();
    _budgetRefresh?.cancel();
    _budgetMidnight?.cancel();
    _updates.dispose();
    _transport.dispose();
    for (final c in _controllers.values) {
      c.dispose();
    }
    _composerCtrl.dispose();
    _activeSession.dispose();
    _composerHeight.dispose();
    _composerFocus.dispose();
    _goalFocus.dispose();
    _searchCtrl.dispose();
    _searchFocus.dispose();
    _topTitleCtrl.dispose();
    _topTitleFocus.dispose();
    _leftWidth.dispose();
    _rightWidth.dispose();
    _leftDrawer.dispose();
    _rightDrawer.dispose();
    _settingsAnim.dispose();
    super.dispose();
  }

  bool get _hasActiveTasks =>
      _sending.isNotEmpty ||
      _controllers.values.any(
        (c) => c.generating.value != null || c.compacting || c.pendingCount > 0,
      );

  void _syncHideToTray(bool value) {
    unawaited(
      _windowChannel
          .invokeMethod<void>('setHideToTray', value)
          .catchError((Object _) {}),
    );
  }

  void _toggleHideToTray() {
    final next = !_hideToTray;
    setState(() => _hideToTray = next);
    _syncHideToTray(next);
  }

  Future<void> _handleWindowCall(MethodCall call) async {
    if (call.method != 'requestQuit' ||
        !mounted ||
        _updates.applying ||
        _checkingQuit ||
        _confirmingQuit) {
      return;
    }
    _checkingQuit = true;
    try {
      await _requestQuit();
    } finally {
      _checkingQuit = false;
    }
  }

  Future<void> _requestQuit() async {
    if (!_local) {
      await _confirmQuit(stopDaemon: false);
      return;
    }
    if (_hasActiveTasks) {
      _promptQuitConfirm(0);
      return;
    }
    if (_transport.status.phase == ConnectionPhase.disconnected) {
      await _confirmQuit(stopDaemon: false);
      return;
    }
    try {
      final reply = await _exec(const DesktopCommandShutdown(force: false))
          .timeout(const Duration(seconds: 2));
      if (!mounted) return;
      if (reply is DesktopReplyShutdownBusy) {
        _promptQuitConfirm(reply.activeTasks);
        return;
      }
      if (reply is! DesktopReplyAccepted) {
        _promptQuitConfirm(null);
        return;
      }
      await _confirmQuit(stopDaemon: false);
    } on DesktopDaemonMissing {
      await _confirmQuit(stopDaemon: false);
    } on Object {
      if (!mounted) return;
      // A lost acknowledgement tells us nothing about active work. Never
      // signal a running child without an explicit force-quit decision.
      _promptQuitConfirm(null);
    }
  }

  void _promptQuitConfirm(int? activeTasks) {
    if (_showSettings) _closeSettings();
    if (_showSearchPalette) _closeSearchPalette();
    setState(() {
      _confirmingQuit = true;
      _quitActiveTasks = activeTasks;
    });
    unawaited(
      _windowChannel
          .invokeMethod<void>('restoreWindow')
          .catchError((Object _) {}),
    );
  }

  Future<void> _forceQuitAll() async {
    if (_checkingQuit || !_confirmingQuit) return;
    _checkingQuit = true;
    setState(() => _confirmingQuit = false);
    try {
      await _exec(const DesktopCommandShutdown(force: true))
          .timeout(const Duration(seconds: 2));
    } on Object {
      // Pipe may close as the daemon finishes forced drain and exits.
    }
    await _confirmQuit(stopDaemon: true);
    _checkingQuit = false;
  }

  Future<void> _confirmQuit({required bool stopDaemon}) async {
    if (!mounted) return;
    await _display.saved;
    if (!mounted) return;
    if (_confirmingQuit) {
      setState(() => _confirmingQuit = false);
    }
    try {
      await _windowChannel.invokeMethod<void>('confirmQuit', <String, Object>{
        'stopDaemon': stopDaemon,
      });
    } on Object {
      // Native window channel is absent in headless widget tests.
    }
  }

  Future<void> _startDaemon() async {
    try {
      await _windowChannel.invokeMethod<void>('startDaemon');
    } on PlatformException {
      throw const DesktopDaemonMissing();
    }
  }

  void _connectionChanged() {
    if (!mounted) return;
    if (_transport.status.phase != ConnectionPhase.connected) {
      setState(() {});
      return;
    }
    final reply = _reconcileSessions(
      _transport.initialSessions,
      ++_selectionRevision,
    );
    final settings = reply.settings;
    setState(() {
      _settings = settings;
      _leftWidth.value = settings.leftWidth.toDouble();
      _rightWidth.value = settings.rightWidth.toDouble();
      _restoreWorkspaces(reply.workspaces, _aliasRevision);
      _sessions = reply.sessions;
      _restoreSessions(reply.sessions);
      _nextSessionsBefore = reply.nextBefore;
      _draftWorkspace ??= _workspaces.firstOrNull;
      _applyDraftDefaults();
    });
    if (_draftWorkspace case final ws?) {
      unawaited(_refreshBranch(ws.workspaceId));
    }
    unawaited(_loadSessionTags());
    unawaited(_refreshPromptTemplates(_draftWorkspace?.workspaceId));
    if (_local) _updates.check();
  }

  void _updateSettings(DesktopSettings next) {
    final previousExecutor = _settings.routing.executorCli;
    _settings = next;
    _clearUnavailableEngines();
    if (next.plannerName == null ||
        (previousExecutor != null && next.executorName == null)) {
      _plannerSessions.clear();
    }
    if (next.resolveModel(_draftModel) == null) {
      _draftModel = null;
    }
    if (_draftEngineId == previousExecutor &&
        previousExecutor != null &&
        previousExecutor != next.routing.executorCli) {
      _draftCli = false;
      _draftEngineId = null;
    }
    _applyDraftDefaults();
  }

  void _applyDraftDefaults() {
    if (_draftCli || _draftModel != null || _plannerSessions.contains(null)) {
      return;
    }
    final engine = _settings.resolveCli(_settings.routing.executorCli);
    if (engine != null) {
      _draftCli = true;
      _draftEngineId = engine.id;
    }
  }

  ModelRef? _defaultModelFor(DesktopSettings settings) {
    final exec = settings.routing.executor;
    if (exec != null && settings.resolveModel(exec) != null) {
      return exec;
    }
    return settings.availableModels.firstOrNull?.modelRef;
  }

  SessionController _ensureController(ChatSession meta) {
    _recentIds.remove(meta.sessionId);
    _recentIds.add(meta.sessionId);
    final existing = _controllers[meta.sessionId];
    if (existing != null) {
      _evictIdleControllers(keepId: meta.sessionId);
      return existing;
    }
    final queue = FollowUps(meta.sessionId, _exec);
    final feed =
        shell.feedFactory?.call(meta) ??
        SessionFeed(
          HistoryPipe.desktop,
          SessionCursor(sessionId: meta.sessionId, after: meta.after),
          openPipe: _openPipe == null
              ? null
              : queue.observe(_transport.openPipe),
        );
    final ctrl = SessionController(
      meta.label,
      feed,
      budget: _budgets.putIfAbsent(meta.sessionId, FlintSessionBudget.new),
      onUsageChanged: _usageChanged,
      command: _exec,
    );
    _followUps[ctrl] = queue;
    ctrl.generating.addListener(() {
      if (queue.entries.isNotEmpty && ctrl.generating.value == null) {
        unawaited(queue.refresh());
      }
    });
    ctrl.reviewRevision.addListener(_onControllerReviewChanged);
    ctrl.artifactRevision.addListener(_onControllerReviewChanged);
    ctrl.compactionFeedback.addListener(_onControllerReviewChanged);
    _controllers[meta.sessionId] = ctrl;
    unawaited(ctrl.follow(onReconnect: () => _reconnect(meta.sessionId)));
    _evictIdleControllers(keepId: meta.sessionId);
    return ctrl;
  }

  /// Dispose idle background SessionControllers (and their long-lived Dart
  /// Isolates & Named Pipe handles) beyond [_maxIdleControllers], while always
  /// preserving the active session and any running or pending-approval task.
  void _evictIdleControllers({String? keepId}) {
    final idle = <String>[];
    for (final id in _recentIds) {
      if (id == keepId || id == _selectedSessionId) continue;
      final ctrl = _controllers[id];
      if (ctrl == null) continue;
      if (ctrl.generating.value != null ||
          ctrl.compacting ||
          ctrl.pendingCount > 0) {
        continue;
      }
      idle.add(id);
    }
    while (idle.length > _maxIdleControllers) {
      final victim = idle.removeAt(0);
      _recentIds.remove(victim);
      final ctrl = _controllers.remove(victim);
      ctrl?.reviewRevision.removeListener(_onControllerReviewChanged);
      ctrl?.compactionFeedback.removeListener(_onControllerReviewChanged);
      ctrl?.dispose();
    }
  }

  void _onControllerReviewChanged() {
    if (!mounted) return;
    setState(() {});
  }

  Future<void> _refreshBranch(int workspaceId) async {
    try {
      final reply = await _exec(
        DesktopCommandWorkspaceStatus(workspaceId: workspaceId),
      );
      if (!mounted) return;
      if (reply is DesktopReplyWorkspaceStatus) {
        setState(() {
          _branches[workspaceId] = reply.branch;
          _directWorkspaces[workspaceId] = reply.direct == true;
        });
      }
    } on Object {
      // Branch status is optional decoration.
    }
  }

  Future<void> _refreshPromptTemplates(int? workspaceId) async {
    if (_promptTemplatesLoaded && _promptTemplatesWsId == workspaceId) return;
    final request = ++_templateRequest;
    _promptTemplatesWsId = workspaceId;
    _promptTemplates = const [];
    _promptTemplatesLoaded = false;
    try {
      final reply = await _exec(
        DesktopCommandPromptTemplates(workspaceId: workspaceId),
      );
      if (!mounted || request != _templateRequest) return;
      if (reply is DesktopReplyPromptTemplates) {
        setState(() {
          _promptTemplates = reply.templates;
          _promptTemplatesLoaded = true;
        });
      }
    } on Object {
      // Prompt templates are optional.
    }
  }

  ChatSession? _metaFor(String id) {
    if (_selectedSessionId == id) return _activeMeta;
    for (final s in _sessions) {
      if (s.sessionId == id) return s;
    }
    for (final s in _archivedSessions) {
      if (s.sessionId == id) return s;
    }
    return null;
  }

  SessionController? get _activeController =>
      _selectedSessionId == null ? null : _controllers[_selectedSessionId!];

  Workspace? get _activeWorkspace {
    final wsId = _selectedSessionId == null
        ? _draftWorkspace?.workspaceId
        : _activeMeta?.workspaceId;
    if (wsId == null) return null;
    for (final w in _workspaces) {
      if (w.workspaceId == wsId) return w;
    }
    return null;
  }

  ModelRef? get _activeModel {
    final meta = _activeMeta;
    if (meta != null) {
      return meta.model ?? _defaultModelFor(_settings);
    }
    return _draftModel ?? _defaultModelFor(_settings);
  }

  // Older chats without an explicit model follow the current default.
  // Bind a default CLI to the session before sending its first question.
  String? get _inheritedCli {
    final meta = _activeMeta;
    if (meta == null ||
        _orchestrating ||
        meta.cli == true ||
        meta.model != null) {
      return null;
    }
    return _settings.resolveCli(_settings.routing.executorCli)?.id;
  }

  bool get _activeCli => _selectedSessionId == null
      ? _draftCli
      : _activeMeta?.cli == true || _inheritedCli != null;

  bool get _localInput =>
      _activeCli || (_orchestrating && _settings.routing.plannerCli != null);

  String? get _activeEngineId => _selectedSessionId == null
      ? _draftEngineId
      : _activeMeta?.cliEngineId ?? _inheritedCli;

  bool _hasEngine(String id) =>
      _settings.cliEngines.any((p) => p.enabled && p.id == id);

  void _clearUnavailableEngines() {
    if (_draftEngineId case final id? when !_hasEngine(id)) {
      _draftEngineId = null;
      _draftCli = false;
    }
    for (final meta in [..._sessions, ..._archivedSessions, ?_activeMeta]) {
      if (meta.cliEngineId case final id? when !_hasEngine(id)) {
        _updateSelection(meta, meta.model, false);
      }
    }
  }

  bool get _canUseCli {
    final cli = _activeWorkspace?.cli;
    return cli != null &&
        cli.kind == EngineKind.cli &&
        cli.modes.contains(AgentMode.ask);
  }

  void _springDrawer(AnimationController ctrl, bool open) {
    final target = open ? 1.0 : 0.0;
    if (MediaQuery.disableAnimationsOf(context)) {
      ctrl.value = target;
      return;
    }
    final sim = SpringSimulation(
      FlintMotion.drawerSpring,
      ctrl.value,
      target,
      ctrl.velocity,
      tolerance: const Tolerance(distance: 0.004, velocity: 0.02),
    );
    ctrl.animateWith(sim);
  }

  void _setLeftOpen(bool open) {
    if (_leftOpen == open) return;
    setState(() => _leftOpen = open);
    _springDrawer(_leftDrawer, open);
  }

  void _setRightOpen(bool open, {int? tab}) {
    setState(() {
      _rightOpen = open;
      if (!open || (tab != null && tab != 0)) _goalEditing = false;
      if (tab != null) _inspectorTab = tab;
    });
    _springDrawer(_rightDrawer, open);
  }

  void _onSlash(SlashCommand command) {
    switch (command) {
      case SlashCommand.goal:
        _goalEditing = true;
        _setRightOpen(true, tab: 0);
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (mounted && _goalEditing) _goalFocus.requestFocus();
        });
      case SlashCommand.newChat:
        _newSession();
      case SlashCommand.mode:
        _openSettings(page: SettingsPage.routing);
      case SlashCommand.model:
        _openSettings();
      case SlashCommand.diff:
        _focusChangePath = null;
        _setRightOpen(true, tab: 1);
      case SlashCommand.skills:
        _openSettings(page: SettingsPage.skills);
    }
  }

  Future<void> _showShortcuts() async {
    final customize = await showShortcutsOverlay(context, _shortcuts);
    if (!mounted || customize != true) return;
    if (_showSearchPalette) _closeSearchPalette();
    if (_showSettings) {
      setState(() => _shortcutRequest++);
    } else {
      _openSettings(shortcuts: true);
    }
  }

  void _openSettings({
    SettingsPage page = SettingsPage.providers,
    bool shortcuts = false,
  }) {
    if (_showSettings) return;
    _settingsPage = page;
    _shortcutRequest = shortcuts ? 1 : 0;
    setState(() => _showSettings = true);
    if (MediaQuery.disableAnimationsOf(context)) {
      _settingsAnim.value = 1.0;
    } else {
      _settingsAnim.animateTo(
        1.0,
        duration: FlintMotion.overlayOpen,
        curve: FlintMotion.easeOut,
      );
    }
  }

  void _closeSettings() {
    if (!_showSettings || _updates.applying) return;
    setState(() => _showSettings = false);
    if (MediaQuery.disableAnimationsOf(context)) {
      _settingsAnim.value = 0.0;
    } else {
      _settingsAnim.animateTo(
        0.0,
        duration: FlintMotion.overlayClose,
        curve: FlintMotion.easeExit,
      );
    }
    _restoreComposer();
  }

  void _showSession(ChatSession? session) {
    final id = session?.sessionId;
    final old = _selectedSessionId;
    if (old != id) {
      _goalEditing = false;
      _renamingTopTitle = false;
      _openedFiles.clear();
      _activeFileIndex = 0;
      _focusChangePath = null;
      _composerFocus.unfocus();
      if (_composerCtrl.text.isNotEmpty) {
        _drafts[old] = _composerCtrl.value.copyWith(composing: TextRange.empty);
      }
      _composerCtrl.value = _drafts.remove(id) ?? TextEditingValue.empty;
    }
    _activeSession.value = session;
    _restoreComposer();
    if (old != id) _resetBudget();
    _sendError = _selectionErrors[id];
  }

  bool _creatingWorktree = false;
  final _forking = <String>{};

  Future<void> _fork(SessionController parent, int number) async {
    final id = parent.feed.cursor.sessionId;
    if (_activeController != parent || !_forking.add(id)) return;
    try {
      final result = await _exec(
        DesktopCommandForkSession(sessionId: id, upToTurnNumber: number),
      );
      if (!mounted) return;
      if (result is! DesktopReplyCreated ||
          result.session.sessionId.isEmpty ||
          result.session.sessionId == id ||
          result.session.parentSessionId != id ||
          result.session.forkedFromTurn != number) {
        throw const FormatException();
      }
      final child = result.session;
      setState(() {
        _sessions = [
          child,
          ..._sessions.where((s) => s.sessionId != child.sessionId),
        ];
        _restoreSessions([child]);
      });
      if (_activeController == parent) _selectSession(child);
    } on Object catch (e) {
      if (mounted && _activeController == parent) {
        _showNotice(e is BackendErrorRejected ? e.reason : '未确认分叉结果，请核对会话列表');
      }
    } finally {
      _forking.remove(id);
    }
  }

  Future<void> _startWorktree(Workspace workspace) async {
    if (_creatingWorktree || _sendBlocked || _updates.applying) return;
    final id = workspace.workspaceId;
    final origin = _selectedSessionId;
    setState(() => _creatingWorktree = true);
    try {
      final result = await _exec(
        DesktopCommandCreateWorktreeSession(workspaceId: id),
      );
      if (!mounted) return;
      if (result is! DesktopReplyCreated ||
          result.session.workspaceId != id ||
          result.session.sessionId.isEmpty) {
        throw const FormatException();
      }
      if (origin == _selectedSessionId && id == _activeWorkspace?.workspaceId) {
        await _openWorktreeSession(
          result.session.sessionId,
          result.session,
          false,
        );
      } else {
        await _refreshSessionCatalog();
      }
    } on Object catch (e) {
      if (mounted) {
        _showNotice(e is BackendErrorRejected ? e.reason : '未确认创建结果，请查看工作树状态');
      }
    } finally {
      if (mounted) setState(() => _creatingWorktree = false);
    }
  }

  void _launchPrompt(String text, {bool send = false}) {
    _composerFocus.requestFocus();
    final id = _selectedSessionId;
    if (_composerCtrl.text.isNotEmpty ||
        _draftImages[id]?.isNotEmpty == true ||
        _draftQuotes[id]?.isNotEmpty == true) {
      _showNotice('请先处理输入框中的草稿或附件');
      return;
    }
    _composerCtrl.value = TextEditingValue(
      text: text,
      selection: TextSelection.collapsed(offset: text.length),
    );
    if (send) unawaited(_send());
  }

  void _newSession({Workspace? workspace}) {
    final targetWs = workspace ?? _activeWorkspace;
    setState(() {
      _switchDir = -1.0;
      _showSession(null);
      _draftApprovalMode = AgentMode.sandboxAuto;
      if (targetWs != null) {
        _chooseWorkspace(targetWs);
      }
      _applyDraftDefaults();
    });
    if (targetWs != null) {
      if (!_branches.containsKey(targetWs.workspaceId)) {
        unawaited(_refreshBranch(targetWs.workspaceId));
      }
      unawaited(_refreshPromptTemplates(targetWs.workspaceId));
    }
  }

  void _selectSession(ChatSession s) {
    final oldIdx = _selectedSessionId == null
        ? -1
        : _sessions.indexWhere((x) => x.sessionId == _selectedSessionId);
    final newIdx = _sessions.indexWhere((x) => x.sessionId == s.sessionId);
    _activeController?.cancelParsing();
    _ensureController(s);
    setState(() {
      _switchDir = (oldIdx >= 0 && newIdx >= 0 && newIdx < oldIdx) ? -1.0 : 1.0;
      _showSession(s);
    });
    if (s.workspaceId case final wsId?) {
      if (!_branches.containsKey(wsId)) unawaited(_refreshBranch(wsId));
    }
    unawaited(_refreshPromptTemplates(s.workspaceId));
  }

  Future<void> _openWorktreeSession(
    String id,
    ChatSession? created,
    bool git,
  ) async {
    final workspace = _activeWorkspace?.workspaceId;
    final initial = _selectedSessionId;
    bool current() =>
        mounted &&
        initial == _selectedSessionId &&
        workspace != null &&
        workspace == _activeWorkspace?.workspaceId;
    var session = created ?? _metaFor(id);
    // A worktree can outlive the first page of conversations, or be archived.
    for (final archived in [false, true]) {
      final seen = <int>{};
      int? before;
      while (session == null && current()) {
        final page = await _readSessions(
          DesktopCommandSessions(
            before: before,
            archived: archived ? true : null,
          ),
          only: id,
        );
        session = page.sessions.where((s) => s.sessionId == id).firstOrNull;
        before = page.nextBefore;
        if (before == null || !seen.add(before)) break;
      }
    }
    if (!current()) return;
    if (session == null ||
        session.workspaceId != workspace ||
        session.sessionId != id) {
      throw const BackendErrorRejected(reason: '找不到工作树绑定的会话，请刷新后重试。');
    }
    if (created != null && _metaFor(id) == null) {
      _sessions = [created, ..._sessions];
    }
    _selectSession(session);
    if (git) _setRightOpen(true, tab: 4);
    _composerFocus.requestFocus();
  }

  Future<void> _loadMoreSessions() async {
    final before = _nextSessionsBefore;
    if (before == null || _loadingMoreSessions) return;
    setState(() => _loadingMoreSessions = true);
    try {
      final reply = await _readSessions(DesktopCommandSessions(before: before));
      if (!mounted) return;
      setState(() {
        _sessions = [..._sessions, ...reply.sessions];
        _restoreSessions(reply.sessions);
        _nextSessionsBefore = reply.nextBefore;
      });
    } on Object {
      // Keep current list
    } finally {
      if (mounted) setState(() => _loadingMoreSessions = false);
    }
  }

  void _showNotice(String message, {int? aliasNoticeFor}) {
    _noticeTimer?.cancel();
    if (!mounted) return;
    setState(() {
      _notice = message;
      _aliasNoticeFor = aliasNoticeFor;
      _lastNotice = message;
    });
    _noticeTimer = Timer(const Duration(milliseconds: 2800), () {
      if (mounted) setState(() => _notice = null);
    });
  }

  void _restoreWorkspaces(List<Workspace>? projects, int revision) {
    final incoming = projects ?? const <Workspace>[];
    if (revision == _aliasRevision) {
      _workspaces = incoming;
      return;
    }
    // A catalog read on another pipe can finish after an acknowledged rename.
    final current = {for (final ws in _workspaces) ws.workspaceId: ws.alias};
    _workspaces = [
      for (final ws in incoming)
        if (current.containsKey(ws.workspaceId))
          ws.withAlias(current[ws.workspaceId])
        else
          ws,
    ];
  }

  Future<void> _refreshSessionCatalog({bool includeArchived = false}) async {
    final revision = _aliasRevision;
    try {
      final reply = await _readSessions(const DesktopCommandSessions());
      if (!mounted) return;
      setState(() {
        _settings = reply.settings;
        _restoreWorkspaces(reply.workspaces, revision);
        _sessions = reply.sessions;
        _restoreSessions(reply.sessions);
        _nextSessionsBefore = reply.nextBefore;
        if (_draftWorkspace != null &&
            !_workspaces.any(
              (w) => w.workspaceId == _draftWorkspace!.workspaceId,
            )) {
          _chooseWorkspace(_workspaces.firstOrNull);
        }
      });
      if (includeArchived || _archivedExpanded) {
        await _loadArchivedSessions();
      }
    } on Object {
      // Keep current catalog if refresh fails transiently.
    }
  }

  Future<void> _loadArchivedSessions() async {
    if (_loadingArchived) return;
    setState(() => _loadingArchived = true);
    try {
      final reply = await _readSessions(
        const DesktopCommandSessions(archived: true),
      );
      if (!mounted) return;
      setState(() {
        _archivedSessions = reply.sessions;
        _restoreSessions(reply.sessions);
        _nextArchivedBefore = reply.nextBefore;
      });
    } on Object {
      // Keep current archived list.
    } finally {
      if (mounted) setState(() => _loadingArchived = false);
    }
  }

  Future<void> _toggleArchived() async {
    final next = !_archivedExpanded;
    setState(() => _archivedExpanded = next);
    if (next) {
      await _loadArchivedSessions();
    }
  }

  Future<void> _loadMoreArchived() async {
    final before = _nextArchivedBefore;
    if (before == null || _loadingMoreArchived) return;
    setState(() => _loadingMoreArchived = true);
    try {
      final reply = await _readSessions(
        DesktopCommandSessions(before: before, archived: true),
      );
      if (!mounted) return;
      setState(() {
        _archivedSessions = [..._archivedSessions, ...reply.sessions];
        _restoreSessions(reply.sessions);
        _nextArchivedBefore = reply.nextBefore;
      });
    } on Object {
      // Keep current archived list.
    } finally {
      if (mounted) setState(() => _loadingMoreArchived = false);
    }
  }

  Future<void> _renameSession(ChatSession s, String title) async {
    final trimmed = title.trim();
    if (trimmed.isEmpty || trimmed == s.label) return;
    try {
      await _exec(
        DesktopCommandRenameSession(sessionId: s.sessionId, title: trimmed),
      );
      if (!mounted) return;
      await _refreshSessionCatalog();
      _showNotice('已重命名为「$trimmed」');
    } on BackendErrorRejected catch (e) {
      if (mounted) setState(() => _sendError = e.reason);
    } on Object {
      if (mounted) setState(() => _sendError = '重命名失败，请检查服务连接');
    }
  }

  Future<void> _pinSession(ChatSession s, bool pinned) async {
    try {
      await _exec(
        DesktopCommandPinSession(sessionId: s.sessionId, pinned: pinned),
      );
      if (!mounted) return;
      await _refreshSessionCatalog();
      _showNotice(pinned ? '已置顶「${s.label}」' : '已取消置顶「${s.label}」');
    } on BackendErrorRejected catch (e) {
      if (mounted) setState(() => _sendError = e.reason);
    } on Object {
      if (mounted) setState(() => _sendError = '更新置顶状态失败');
    }
  }

  Future<void> _loadSessionTags() async {
    final revision = ++_tagRevision;
    try {
      final reply = await _exec(const DesktopCommandListSessionTags());
      if (!mounted ||
          revision != _tagRevision ||
          reply is! DesktopReplySessionTags) {
        return;
      }
      setState(() {
        _sessionTags = reply.tags;
        _selectedSessionTag = matchingSessionTag(
          _sessionTags,
          _selectedSessionTag,
        );
      });
    } on Object {
      // Keep the sidebar usable with a daemon from before the tag API.
    }
  }

  Future<void> _editSessionTags(ChatSession session) async {
    final dark = Theme.of(context).brightness == Brightness.dark;
    final tags = await showDialog<List<String>>(
      context: context,
      barrierColor: Colors.black.withValues(alpha: dark ? 0.52 : 0.26),
      animationStyle: MediaQuery.disableAnimationsOf(context)
          ? AnimationStyle.noAnimation
          : const AnimationStyle(
              duration: FlintMotion.overlayOpen,
              reverseDuration: FlintMotion.overlayClose,
              curve: FlintMotion.easeOut,
            ),
      builder: (_) => FlintSessionTagsDialog(initial: session.tags ?? const []),
    );
    if (!mounted || tags == null) return;
    try {
      final reply = await _exec(
        DesktopCommandSetSessionTags(sessionId: session.sessionId, tags: tags),
      );
      if (reply is! DesktopReplyAccepted) throw const FormatException();
      await _refreshSessionCatalog(includeArchived: _archivedExpanded);
      await _loadSessionTags();
      _showNotice('已更新会话标签');
    } on BackendErrorRejected catch (error) {
      if (mounted) setState(() => _sendError = error.reason);
    } on Object {
      if (mounted) setState(() => _sendError = '更新标签失败，请检查本地服务连接');
    }
  }

  void _selectSessionTag(String? tag) {
    if (_selectedSessionTag == tag) return;
    setState(() => _selectedSessionTag = tag);
  }

  Future<void> _archiveSession(ChatSession s, bool archived) async {
    try {
      await _exec(
        DesktopCommandArchiveSession(
          sessionId: s.sessionId,
          archived: archived,
        ),
      );
      if (!mounted) return;
      if (archived && _selectedSessionId == s.sessionId && !_archivedExpanded) {
        setState(() => _showSession(null));
      }
      await _refreshSessionCatalog(includeArchived: _archivedExpanded);
      _showNotice(archived ? '已归档「${s.label}」' : '已恢复「${s.label}」');
    } on BackendErrorRejected catch (e) {
      if (mounted) setState(() => _sendError = e.reason);
    } on Object {
      if (mounted) setState(() => _sendError = archived ? '归档会话失败' : '恢复会话失败');
    }
  }

  Future<void> _exportSession(ChatSession s) => showSessionExportDialog(
    context: context,
    sessionId: s.sessionId,
    command: _exec,
    session: _controllers[s.sessionId],
    activeSession: _activeSession,
    pickDirectory: _pickDirectory,
  );

  Future<void> _deleteSessionNow(ChatSession target) async {
    final session = _controllers[target.sessionId];
    if (session?.generating.value != null ||
        session?.compacting == true ||
        _sending.contains(target.sessionId)) {
      _showNotice('会话仍在处理中，请等待完成后再删除');
      return;
    }
    try {
      await _exec(DesktopCommandDeleteSession(sessionId: target.sessionId));
      if (!mounted) return;
      final ctrl = _controllers.remove(target.sessionId);
      ctrl?.reviewRevision.removeListener(_onControllerReviewChanged);
      ctrl?.compactionFeedback.removeListener(_onControllerReviewChanged);
      ctrl?.dispose();
      _recentIds.remove(target.sessionId);
      _readingPositions.remove(target.sessionId);
      _drafts.remove(target.sessionId);
      _draftImages.remove(target.sessionId);
      _draftQuotes.remove(target.sessionId);
      _failedGoalDrafts.remove(target.sessionId);
      _budgets.remove(target.sessionId);
      _selectionErrors.remove(target.sessionId);
      _plannerSessions.remove(target.sessionId);
      _selections.remove(target.sessionId);
      if (_selectedSessionId == target.sessionId) {
        setState(() => _showSession(null));
      }
      await _refreshSessionCatalog(includeArchived: _archivedExpanded);
      await _loadSessionTags();
      _usageChanged();
      _showNotice('已删除会话「${target.label}」');
    } on BackendErrorRejected catch (e) {
      if (mounted) setState(() => _sendError = e.reason);
    } on Object {
      if (mounted) setState(() => _sendError = '删除会话失败，运行中或待审批会话不可删除');
    }
  }

  Future<void> _renameWorkspace(Workspace target, String? alias) async {
    if (!_renamingWorkspaces.add(target.workspaceId)) {
      _showNotice('正在保存该工作区的别名，请稍后重试', aliasNoticeFor: target.workspaceId);
      return;
    }
    try {
      final reply = await _exec(
        DesktopCommandRenameWorkspace(
          workspaceId: target.workspaceId,
          alias: alias,
        ),
      );
      if (!mounted) return;
      if (reply is! DesktopReplyAccepted) throw const FormatException();
      // Keep the loaded session pages and current CLI capabilities in place.
      setState(() {
        if (_aliasNoticeFor == target.workspaceId) {
          _noticeTimer?.cancel();
          _aliasNoticeFor = null;
          _notice = null;
        }
        _aliasRevision++;
        _workspaces = [
          for (final ws in _workspaces)
            if (ws.workspaceId == target.workspaceId)
              ws.withAlias(alias)
            else
              ws,
        ];
      });
    } on BackendErrorRejected catch (e) {
      if (mounted) _showNotice(e.reason, aliasNoticeFor: target.workspaceId);
    } on Object {
      if (mounted) {
        _showNotice('更新工作区别名失败，请检查服务连接', aliasNoticeFor: target.workspaceId);
      }
    } finally {
      _renamingWorkspaces.remove(target.workspaceId);
    }
  }

  Future<void> _removeWorkspaceNow(Workspace target) async {
    try {
      await _exec(
        DesktopCommandRemoveWorkspace(workspaceId: target.workspaceId),
      );
      if (!mounted) return;
      _branches.remove(target.workspaceId);
      _directWorkspaces.remove(target.workspaceId);
      await _refreshSessionCatalog(includeArchived: _archivedExpanded);
      _showNotice('已解绑工作区「${target.displayName}」（本地目录已保留）');
    } on BackendErrorRejected catch (e) {
      if (mounted) setState(() => _sendError = e.reason);
    } on Object {
      if (mounted) setState(() => _sendError = '解绑工作区失败，请先停止该工作区下运行中的任务');
    }
  }

  void _beginTopTitleRename(ChatSession meta) {
    setState(() {
      _renamingTopTitle = true;
      _topTitleCtrl.text = meta.label;
      _topTitleCtrl.selection = TextSelection(
        baseOffset: 0,
        extentOffset: meta.label.length,
      );
    });
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted && _renamingTopTitle) _topTitleFocus.requestFocus();
    });
  }

  void _commitTopTitleRename(ChatSession meta) {
    final next = _topTitleCtrl.text.trim();
    setState(() => _renamingTopTitle = false);
    _returnFocus()?.requestFocus();
    if (next.isEmpty || next == meta.label) return;
    unawaited(_renameSession(meta, next));
  }

  Future<String?> _pickDirectory() => shell.pickWorkspace != null
      ? shell.pickWorkspace!()
      : _windowChannel.invokeMethod<String>('pickWorkspace');

  Future<void> _addWorkspace() async {
    try {
      final path = await _pickDirectory();
      if (path == null || path.trim().isEmpty || !mounted) return;
      // A trailing space can be part of the selected directory name on Unix.
      final reply = await _exec(DesktopCommandAddWorkspace(rootPath: path));
      if (!mounted) return;
      if (reply is DesktopReplyWorkspaceAdded) {
        final ws = reply.workspace;
        setState(() {
          final exists = _workspaces.any(
            (w) => w.workspaceId == ws.workspaceId,
          );
          if (!exists) _workspaces = [..._workspaces, ws];
          if (_selectedSessionId == null) _chooseWorkspace(ws);
        });
        unawaited(_refreshBranch(ws.workspaceId));
        if (_selectedSessionId == null) {
          unawaited(_refreshPromptTemplates(ws.workspaceId));
        }
      }
    } on BackendErrorRejected catch (e) {
      if (mounted) setState(() => _sendError = e.reason);
    } on Object {
      if (mounted) setState(() => _sendError = '添加工作区失败');
    }
  }

  void _chooseWorkspace(Workspace? ws) {
    if (_draftWorkspace?.workspaceId != ws?.workspaceId) {
      if (_draftEngineId == null) _draftCli = false;
      _draftApprovalMode = AgentMode.sandboxAuto;
      _draftQuotes[null]?.removeWhere((q) => q.isFile);
    }
    _draftWorkspace = ws;
  }

  void _selectApprovalMode(AgentMode mode) {
    if (_activeCli || _activeWorkspace == null || _selectionBlocked) {
      return;
    }
    final meta = _activeMeta;
    if (meta == null) {
      setState(() => _draftApprovalMode = mode);
    } else {
      unawaited(_confirmSelection(meta, mode: mode));
    }
  }

  // Save both defaults in one request. A chat's explicit API executor
  // takes precedence over the default and must follow the new pair.
  Future<void> _applyRouting(RoleRouting routing) async {
    if (_selectionBlocked) return;
    final id = _selectedSessionId;
    _restoreComposer();
    setState(() {
      _savingRoute = true;
      _sendError = null;
    });
    try {
      final reply = await _exec(DesktopCommandSetRouting(routing: routing));
      if (!mounted) return;
      if (reply is! DesktopReplySettings) throw const FormatException();
      _updateSettings(reply.settings);
      // A switch while saving must never activate the pair in another chat.
      if (_selectedSessionId != id ||
          _activeController?.generating.value != null ||
          _needsSync.contains(id)) {
        return;
      }
      final executor = _settings.routing.executor;
      final meta = _activeMeta;
      if (meta == null) {
        _draftCli = false;
        _draftEngineId = null;
        _draftModel = executor;
        _setPlanner(null, true);
        return;
      }
      final model = meta.model;
      final changeModel =
          executor != null &&
          (meta.cli == true ||
              executor.providerId != model?.providerId ||
              executor.modelId != model?.modelId ||
              executor.reasoningEffort != model?.reasoningEffort);
      if (changeModel || !_orchestrating) {
        await _confirmSelection(
          meta,
          model: changeModel ? executor : null,
          planner: _orchestrating ? null : true,
        );
      }
    } on Object {
      if (mounted && id == _selectedSessionId) {
        _sendError = '未能应用组合，请检查引擎设置后重试';
      }
    } finally {
      if (mounted) setState(() => _savingRoute = false);
    }
  }

  void _togglePlanner(bool on) {
    if (_selectionBlocked || on == _orchestrating) return;
    final executor = _settings.resolveCli(_settings.routing.executorCli);
    if (!on && executor != null) {
      unawaited(_select(null, engineId: executor.id));
      return;
    }
    if (on &&
        _activeWorkspace != null &&
        _currentApprovalMode != AgentMode.ask &&
        executor == null &&
        _activeModel == null) {
      setState(() => _sendError = '请先选择执行模型');
      return;
    }
    final meta = _activeMeta;
    if (meta != null) {
      unawaited(
        _confirmSelection(
          meta,
          model:
              on &&
                  executor == null &&
                  meta.model == null &&
                  _settings.resolveModel(_settings.routing.executor) == null
              ? _activeModel
              : null,
          planner: on,
        ),
      );
      return;
    }
    setState(() {
      if (on) {
        _draftCli = false;
        _draftEngineId = null;
      }
      _setPlanner(null, on);
    });
  }

  void _restoreSessions(Iterable<ChatSession> sessions) {
    final available = _settings.plannerName != null;
    if (!available) _plannerSessions.clear();
    for (final session in sessions) {
      if (session.sessionId == _selectedSessionId) {
        _activeSession.value = session;
      }
      if (available) {
        _setPlanner(
          session.sessionId,
          session.planner == true && session.cli != true,
        );
      }
    }
  }

  void _setPlanner(String? id, bool on) {
    if (on) {
      _plannerSessions.add(id);
    } else {
      _plannerSessions.remove(id);
    }
  }

  void _selectionNotice(String id, String? message) {
    if (message == null) {
      _selectionErrors.remove(id);
    } else {
      _selectionErrors[id] = message;
    }
    if (id == _selectedSessionId) _sendError = message;
  }

  Future<void> _reconnect(String id) async {
    if (!mounted) return;
    _needsSync.add(id);
    await _resync(id);
  }

  Future<void> _resync(String id) async {
    if (!_selecting.add(id)) return;
    setState(() {});
    try {
      int? before;
      var archived = _metaFor(id)?.archived == true;
      final visited = <int>{};
      while (mounted) {
        final revision = _aliasRevision;
        final reply = await _readSessions(
          DesktopCommandSessions(
            before: before,
            archived: archived ? true : null,
          ),
          only: id,
        );
        if (!mounted) return;
        final meta = reply.sessions.where((s) => s.sessionId == id).firstOrNull;
        if (meta != null) {
          _restoreWorkspaces(reply.workspaces, revision);
          _settings = reply.settings;
          _replaceSessionMeta(meta);
          _needsSync.remove(id);
          _selectionNotice(id, null);
          return;
        }
        final next = reply.nextBefore;
        // Search results can also refer to an unloaded archived session.
        if (next == null && !archived) {
          archived = true;
          before = null;
          visited.clear();
          continue;
        }
        if (next == null || next == 0 || !visited.add(next)) {
          throw const FormatException('Missing session');
        }
        before = next;
      }
    } on Object {
      if (mounted) _selectionNotice(id, '会话引擎与权限待确认，请重新同步后发送');
    } finally {
      if (mounted) setState(() => _selecting.remove(id));
    }
  }

  /// Keep the confirmed choice visible while the daemon validates a switch.
  Future<void> _select(
    ModelRef? model, {
    String? engineId,
    bool effortOnly = false,
  }) async {
    if (_selectionBlocked ||
        (model == null &&
            (engineId == null ? !_canUseCli : !_hasEngine(engineId)))) {
      return;
    }
    _restoreComposer();
    // Selecting the current executor explicitly still exits orchestration.
    // SelectModel alone updates the executor without changing the planner flag.
    final keepPlanner = _orchestrating && effortOnly;
    final meta = _activeMeta;
    if (meta == null) {
      setState(() {
        _draftCli = model == null;
        _draftEngineId = engineId;
        if (model != null) _draftModel = model;
        _setPlanner(null, keepPlanner);
      });
      return;
    }
    await _confirmSelection(
      meta,
      model: model,
      cli: model == null,
      engineId: engineId,
      planner: _orchestrating && !keepPlanner && model != null ? false : null,
    );
  }

  Future<bool> _confirmSelection(
    ChatSession meta, {
    ModelRef? model,
    bool cli = false,
    String? engineId,
    bool? planner,
    AgentMode? mode,
  }) async {
    final id = meta.sessionId;
    if (!_selecting.add(id)) return false;
    setState(() => _selectionNotice(id, null));
    Future<void> accept(DesktopCommand command) async {
      if (await _exec(command) is! DesktopReplyAccepted) {
        throw const FormatException();
      }
    }

    try {
      if (cli) {
        await accept(
          engineId == null
              ? DesktopCommandSelectCli(sessionId: id)
              : DesktopCommandSelectSessionCliEngine(
                  sessionId: id,
                  profileId: engineId,
                ),
        );
      } else {
        if (model != null) {
          await accept(DesktopCommandSelectModel(sessionId: id, model: model));
          if (!mounted) return false;
          _updateSelection(meta, model, _plannerSessions.contains(id));
        }
        if (planner != null) {
          await accept(
            DesktopCommandSelectPlanner(sessionId: id, enabled: planner),
          );
        }
      }
      if (!mounted) return false;
      if (cli || planner != null) {
        _updateSelection(
          meta,
          cli && engineId == null ? null : model ?? meta.model,
          planner == true,
          cli: cli,
          engineId: engineId,
        );
      }
      if (mode != null) {
        await accept(DesktopCommandSelectMode(sessionId: id, mode: mode));
        if (!mounted) return false;
        final current = _metaFor(id) ?? meta;
        _updateSelection(
          current,
          current.model,
          _plannerSessions.contains(id),
          cli: current.cli == true,
          engineId: current.cliEngineId,
          mode: mode,
        );
      }
      return !_needsSync.contains(id);
    } on BackendErrorRejected catch (error) {
      if (mounted) _selectionNotice(id, error.reason);
      return false;
    } on Object {
      _needsSync.add(id);
      return false;
    } finally {
      _selecting.remove(id);
      if (mounted) {
        setState(() {});
        if (_needsSync.contains(id)) {
          await _resync(id);
          if (mounted && !_needsSync.contains(id)) {
            setState(() => _selectionNotice(id, '切换确认丢失，已同步会话。请核对当前引擎和权限后发送。'));
          }
        }
      }
    }
  }

  ChatSession _withSelection(
    ChatSession current, {
    required ModelRef? model,
    required bool? planner,
    required bool? cli,
    required String? engineId,
    required AgentMode? mode,
  }) => ChatSession(
    sessionId: current.sessionId,
    parentSessionId: current.parentSessionId,
    forkedFromTurn: current.forkedFromTurn,
    label: current.label,
    after: current.after,
    workspaceId: current.workspaceId,
    model: model,
    cli: cli,
    cliEngineId: engineId,
    planner: planner,
    mode: mode,
    pinned: current.pinned,
    archived: current.archived,
    tags: current.tags,
  );

  void _updateSelection(
    ChatSession meta,
    ModelRef? model,
    bool planner, {
    bool cli = false,
    String? engineId,
    AgentMode? mode,
  }) {
    final id = meta.sessionId;
    final current = _metaFor(id) ?? meta;
    final updated = _withSelection(
      current,
      model: model,
      planner: planner,
      cli: cli,
      engineId: engineId,
      mode: mode ?? _selections[id]?.session.mode ?? current.mode,
    );
    _selections[id] = (revision: ++_selectionRevision, session: updated);
    _replaceSessionMeta(updated);
  }

  void _replaceSessionMeta(ChatSession updated) {
    _restoreSessions([updated]);
    List<ChatSession> replace(List<ChatSession> sessions) => [
      for (final s in sessions)
        if (s.sessionId == updated.sessionId) updated else s,
    ];
    // A search hit can be in the sidebar before its archive status is known.
    _sessions = replace(_sessions);
    _archivedSessions = replace(_archivedSessions);
  }

  void _resetWidth(AnimationController width, int defaultWidth) {
    if (width.value == defaultWidth) return;
    width
        .animateTo(
          defaultWidth.toDouble(),
          duration: FlintMotion.resolve(context, FlintMotion.normal),
          curve: FlintMotion.easeDrawer,
        )
        .then((_) => _persistWidths());
  }

  void _persistWidths() {
    unawaited(
      _exec(
        DesktopCommandSetWidths(
          leftWidth: _leftWidth.value.round(),
          rightWidth: _rightWidth.value.round(),
        ),
      ).catchError((Object _) => const DesktopReplyAccepted()),
    );
  }

  // Freeze the displayed route and approval policy before any async work.
  _TurnSelection get _turnSelection {
    final cli = _activeCli;
    final planner = !cli && _orchestrating;
    return (
      cli: cli,
      engineId: _activeEngineId,
      planner: planner,
      model: cli || (planner && _settings.routing.executorCli != null)
          ? null
          : _activeModel,
      mode: !cli && _activeWorkspace != null ? _currentApprovalMode : null,
    );
  }

  Future<void> _saveDraftGoal(SessionGoal goal) async {
    if (_selectedSessionId != null || _sendingHere || _updates.applying) {
      throw StateError('会话已变化');
    }
    setState(() => _sending.add(null));
    try {
      await _createDraft(_turnSelection, goal: goal);
    } finally {
      if (mounted) setState(() => _sending.remove(null));
    }
  }

  Future<String?> _createDraft(
    _TurnSelection selection, {
    SessionGoal? goal,
  }) async {
    final (:cli, :engineId, :planner, :model, :mode) = selection;
    final workspace = _draftWorkspace?.workspaceId;
    final created = await _exec(DesktopCommandCreate(workspaceId: workspace));
    if (!mounted) return null;
    if (created is! DesktopReplyCreated ||
        created.session.workspaceId != workspace) {
      throw const FormatException('Unexpected create reply');
    }
    final meta = created.session;
    final id = meta.sessionId;
    bool saveFailed = false;
    if (goal != null) {
      try {
        final saved = await _exec(
          DesktopCommandSetSessionGoal(chatId: id, goal: goal),
        );
        if (saved is! DesktopReplySessionGoal ||
            saved.chatId != id ||
            saved.goal == null) {
          throw const FormatException();
        }
      } on Object {
        saveFailed = true;
      }
      if (!mounted) return null;
    }
    setState(() {
      _sessions = [meta, ..._sessions];
      _sending.remove(null);
      if (goal == null) {
        _sending.add(id);
      } else if (saveFailed) {
        _failedGoalDrafts[id] = goal;
      }
      _draftCli = false;
      _draftEngineId = null;
      _draftApprovalMode = AgentMode.sandboxAuto;
      _plannerSessions.remove(null);
      if (_selectedSessionId == null) {
        _activeSession.value = meta;
        _resetBudget();
        _goalEditing = saveFailed;
      } else if (_drafts.remove(null) case final draft?) {
        _drafts[id] = draft;
      }
      if (_draftImages.remove(null) case final imgs?) {
        _draftImages[id] = imgs;
      }
      if (_draftQuotes.remove(null) case final qs?) {
        _draftQuotes[id] = qs;
      }
    });
    _ensureController(meta);
    if (cli || model != null || planner || mode != null) {
      final confirmed = await _confirmSelection(
        meta,
        cli: cli,
        engineId: engineId,
        model: model,
        planner: planner ? true : null,
        mode: mode,
      );
      if (!mounted || !confirmed) {
        if (mounted) setState(() => _sending.remove(id));
        return null;
      }
    }
    return id;
  }

  Future<void> _send() async {
    if (_updates.applying) return;
    final text = _composerCtrl.text;
    final prompt = text.trim();
    if (prompt.isEmpty ||
        _sendBlocked ||
        isComposingText(_composerCtrl.value)) {
      return;
    }
    final selection = _turnSelection;
    final (:cli, :engineId, :planner, model: _, mode: sendMode) = selection;
    if (cli && (engineId == null ? !_canUseCli : !_hasEngine(engineId))) {
      setState(
        () => _sendError = engineId == null
            ? '此项目没有已登记的只读 CLI，请重新选择引擎'
            : '本地 CLI 已停用或删除，请重新选择引擎',
      );
      return;
    }
    if (_localInput &&
        (_draftImages[_selectedSessionId]?.isNotEmpty ?? false)) {
      setState(() => _sendError = '本地 CLI 暂不支持图片，请移除图片或选择 API 模型');
      return;
    }
    var id = _selectedSessionId;
    setState(() {
      _sending.add(id);
      _selectionErrors.remove(id);
      _sendError = null;
    });
    try {
      final session = _activeController;
      final generating = session?.generating.value;
      final queue = session != null && generating != null
          ? _followUps[session]
          : null;
      final budget = _settings.budget;
      if (!cli && budget.confirmBeforeOverBudget) {
        final head = session?.head;
        bool unchanged() =>
            mounted &&
            id == _selectedSessionId &&
            session == _activeController &&
            session?.head == head &&
            session?.generating.value == generating &&
            session?.compacting != true &&
            !_changing &&
            !_needsSync.contains(id) &&
            _composerCtrl.text == text &&
            budget.sameAs(_settings.budget);
        BudgetSummary? summary;
        if (budget.appliesTo(id)) {
          summary = await _refreshBudget(beforeSend: true);
          if (!mounted || !unchanged()) return;
        }
        final alert = session == null
            ? evaluateBudgetAlert(budget: budget, summary: summary)
            : session.nextTurnCostAlert(budget, summary);
        if (alert != null && alert.shouldConfirmNextTurn) {
          final confirmed = await FlintNextTurnBudgetDialog.show(
            context: context,
            alert: alert,
          );
          if (!confirmed || !unchanged()) return;
        }
      }
      if (id == null) {
        id = await _createDraft(selection);
        if (!mounted || id == null) return;
      } else if (queue == null && cli && _inheritedCli != null) {
        final confirmed = await _confirmSelection(
          _activeMeta!,
          cli: true,
          engineId: engineId,
        );
        if (!mounted || !confirmed) return;
      }
      final turnId =
          't-${DateTime.now().microsecondsSinceEpoch.toRadixString(36)}';
      final images = !cli
          ? List<PendingImage>.of(_draftImages[id] ?? const [])
          : const <PendingImage>[];
      final quotes = List<PendingQuote>.of(_draftQuotes[id] ?? const []);
      final references = [
        for (final q in quotes)
          q.isFile
              ? q.text.endsWith('/')
                    ? '[针对目录 ${q.text}]'
                    : '[针对文件 ${q.text}]'
              : '[引用]\n${q.text}',
      ].join('\n\n');
      final effectivePrompt = quotes.isEmpty
          ? prompt
          : prompt.startsWith('/skill:')
          ? '$prompt\n\n$references'
          : '$references\n\n$prompt';
      final uploadedIds = <String>[];
      final DesktopReply reply;
      if (cli && queue == null) {
        reply = await _exec(
          DesktopCommandSendCli(
            sessionId: id,
            turnId: turnId,
            prompt: effectivePrompt,
          ),
        );
      } else if (images.isEmpty && queue == null) {
        reply = await _exec(
          DesktopCommandSend(
            sessionId: id,
            turnId: turnId,
            mode: sendMode,
            role: planner ? ModelRole.planner : ModelRole.executor,
            prompt: effectivePrompt,
          ),
        );
      } else {
        try {
          const chunkBytes = 180 * 1024;
          for (final img in images) {
            var offset = 0;
            final total = img.bytes.length;
            while (offset < total) {
              final end = math.min(offset + chunkBytes, total);
              final chunk = img.bytes.sublist(offset, end);
              final prog = await _exec(
                DesktopCommandUploadImage(
                  sessionId: id,
                  turnId: turnId,
                  imageId: img.id,
                  mimeType: img.mimeType,
                  offset: offset,
                  totalBytes: total,
                  dataBase64: base64Encode(chunk),
                ),
              );
              if (prog is! DesktopReplyImageProgress ||
                  prog.nextOffset <= offset ||
                  prog.nextOffset > total) {
                throw const FormatException('Unexpected image upload progress');
              }
              offset = prog.nextOffset;
            }
            uploadedIds.add(img.id);
          }
          if (queue != null) {
            final queuedId = await queue.submit(
              DesktopCommandQueueFollowUp(
                sessionId: id,
                prompt: effectivePrompt,
                mode: sendMode,
                attachments: uploadedIds.isEmpty
                    ? null
                    : [
                        for (final image in uploadedIds)
                          FollowUpAttachment(turnId: turnId, imageId: image),
                      ],
              ),
            );
            if (images.isNotEmpty && queuedId != null) {
              SentImages.of(session!).rememberQueued(queuedId, images);
            }
            reply = const DesktopReplyAccepted();
          } else {
            reply = await _exec(
              DesktopCommandSendWithImages(
                sessionId: id,
                turnId: turnId,
                mode: sendMode,
                role: planner ? ModelRole.planner : ModelRole.executor,
                prompt: effectivePrompt,
                imageIds: uploadedIds,
              ),
            );
          }
        } on Object {
          for (final uploadedId in uploadedIds) {
            unawaited(
              _exec(
                DesktopCommandDropImage(
                  sessionId: id,
                  turnId: turnId,
                  imageId: uploadedId,
                ),
              ).catchError((Object _) => const DesktopReplyAccepted()),
            );
          }
          rethrow;
        }
      }
      if (!mounted) return;
      if (reply is! DesktopReplyAccepted) throw const FormatException();
      if (_selectedSessionId == id) {
        if (_composerCtrl.text == text) _composerCtrl.clear();
        if (images.isNotEmpty || quotes.isNotEmpty) {
          setState(() {
            _draftImages.remove(id);
            _draftQuotes.remove(id);
          });
        }
      } else {
        if (_drafts[id]?.text == text) _drafts.remove(id);
        if (images.isNotEmpty) _draftImages.remove(id);
        if (quotes.isNotEmpty) _draftQuotes.remove(id);
      }
    } on BackendErrorRejected catch (error) {
      if (mounted && _selectedSessionId == id) {
        setState(() => _sendError = error.reason);
      }
    } on Object {
      if (mounted && _selectedSessionId == id) {
        setState(() => _sendError = '未收到发送确认，请核对会话记录。草稿已保留。');
      }
    } finally {
      if (mounted) setState(() => _sending.remove(id));
    }
  }

  Future<void> _stopActive() async {
    final ctrl = _activeController;
    final task = ctrl?.generating.value;
    if (ctrl == null || task == null) return;
    try {
      await ctrl.cancel(task);
    } on Object {
      if (mounted &&
          _activeController == ctrl &&
          ctrl.generating.value == task) {
        setState(() => _sendError = '未确认停止，请核对任务状态或再次停止');
      }
    }
  }

  // Focus travels from the active field outwards: fixed navigation, Flutter's
  // editing actions (including the composer's image paste), then saved chords.
  final _activeMenus = <Object>{};

  Widget _keyboardScope({required Widget child}) => FlintMenuFocus(
    resolve: _returnFocus,
    activeMenus: _activeMenus,
    child: FocusScope(
      autofocus: true,
      onKeyEvent: _handleGlobalShortcut,
      child: DefaultTextEditingShortcuts(
        child: Focus(
          canRequestFocus: false,
          onKeyEvent: _handleFixedShortcut,
          child: child,
        ),
      ),
    ),
  );

  KeyEventResult _handleGlobalShortcut(FocusNode node, KeyEvent event) {
    // With no focused descendant the inner Focus isn't on the event route.
    if (node.hasPrimaryFocus) {
      final result = _handleFixedShortcut(node, event);
      if (result != KeyEventResult.ignored) return result;
    }
    switch (_shortcuts.match(event)) {
      case FlintShortcut.newSession:
        if (_showSettings) _closeSettings();
        if (_showSearchPalette) _closeSearchPalette();
        _newSession();
      case FlintShortcut.search:
        if (_showSettings) _closeSettings();
        if (_showSearchPalette) {
          _closeSearchPalette();
        } else {
          _openSearchPalette();
        }
      case FlintShortcut.toggleRight:
        _setRightOpen(!_rightOpen);
      case FlintShortcut.toggleLeft:
        _setLeftOpen(!_leftOpen);
      case FlintShortcut.openSettings:
        if (_showSearchPalette) _closeSearchPalette();
        if (_showSettings) {
          _closeSettings();
        } else {
          _openSettings();
        }
      case null:
        return KeyEventResult.ignored;
    }
    return KeyEventResult.handled;
  }

  PayloadApprovalRequested? _renderedApproval;

  bool _handleApprovalKey(KeyEvent event) {
    if (event is! KeyDownEvent ||
        event.synthesized ||
        _dialogOpen ||
        _showSettings ||
        _showSearchPalette ||
        _renamingTopTitle ||
        _confirmingQuit ||
        _searchFocus.hasFocus ||
        _sidebarKey.currentState?.renameFocus != null ||
        editorIsComposing) {
      return false;
    }
    final hw = HardwareKeyboard.instance;
    final approve =
        const SingleActivator(LogicalKeyboardKey.enter).accepts(event, hw) ||
        const SingleActivator(LogicalKeyboardKey.numpadEnter)
            .accepts(event, hw);
    if (!approve &&
        !const SingleActivator(LogicalKeyboardKey.escape).accepts(event, hw)) {
      return false;
    }
    final session = _activeController;
    final request = _renderedApproval;
    if (session == null ||
        request == null ||
        !identical(session.approval, request) ||
        session.pendingCount == 0) {
      return false;
    }
    unawaited(session.respond(request, approve));
    return true;
  }

  KeyEventResult _handleFixedShortcut(FocusNode node, KeyEvent event) {
    if (event is KeyUpEvent || event.synthesized) return KeyEventResult.ignored;
    if (editorIsComposing) return KeyEventResult.skipRemainingHandlers;
    if (FlintMenuFocus.blocksKey(node.context!, event)) {
      return KeyEventResult.handled;
    }
    final hw = HardwareKeyboard.instance;
    if (ReadingShortcut.match(event) case final action?) {
      switch (action) {
        case ReadingShortcut.increase:
          _display.stepSize(1);
        case ReadingShortcut.decrease:
          _display.stepSize(-1);
        case ReadingShortcut.reset:
          _display.update(size: ReadingSize.standard);
      }
      return KeyEventResult.handled;
    }
    if (shortcutHelpKey.accepts(event, hw)) {
      unawaited(_showShortcuts());
      return KeyEventResult.handled;
    }
    if (const SingleActivator(LogicalKeyboardKey.escape).accepts(event, hw)) {
      if (_showSearchPalette) {
        _closeSearchPalette();
        return KeyEventResult.handled;
      }
      if (_renamingTopTitle) {
        setState(() => _renamingTopTitle = false);
        _restoreComposer();
        return KeyEventResult.handled;
      }
      if (_confirmingQuit) {
        setState(() => _confirmingQuit = false);
        return KeyEventResult.handled;
      }
      final activeChoice = _activeChoiceFor(_activeController);
      if (activeChoice != null && _composerCtrl.text.isEmpty) {
        setState(() => _dismissedChoices.add(activeChoice.key));
        return KeyEventResult.handled;
      }
    }
    // Only a bare workbench can fall back to approval. Focused controls,
    // including selectable transcript text, own their own Enter and Escape.
    if (node.hasPrimaryFocus &&
        _composerCtrl.text.isEmpty &&
        _draftImages[_selectedSessionId]?.isNotEmpty != true &&
        _draftQuotes[_selectedSessionId]?.isNotEmpty != true &&
        _handleApprovalKey(event)) {
      return KeyEventResult.handled;
    }
    if (_leftOpen &&
        !_showSettings &&
        !_showSearchPalette &&
        !_renamingTopTitle &&
        !_confirmingQuit) {
      final down = const SingleActivator(
        LogicalKeyboardKey.arrowDown,
        alt: true,
      ).accepts(event, hw);
      final up = const SingleActivator(
        LogicalKeyboardKey.arrowUp,
        alt: true,
      ).accepts(event, hw);
      if ((down || up) &&
          _sidebarKey.currentState?.selectAdjacent(forward: down) == true) {
        return KeyEventResult.handled;
      }
    }
    for (var i = 0; i < math.min(9, _sessions.length); i++) {
      final key = LogicalKeyboardKey(LogicalKeyboardKey.digit1.keyId + i);
      if (SingleActivator(key, control: true).accepts(event, hw)) {
        if (_showSettings) _closeSettings();
        _selectSession(_sessions[i]);
        return KeyEventResult.handled;
      }
    }
    return KeyEventResult.ignored;
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final activeCtrl = _activeController;
    _renderedApproval = activeCtrl?.approval;
    final activeWs = _activeWorkspace;
    final activeBranch = activeWs == null
        ? null
        : _branches[activeWs.workspaceId];
    final pendingIds = {
      for (final entry in _controllers.entries)
        if (entry.value.pendingCount > 0) entry.key,
    };
    final runningIds = {
      for (final entry in _controllers.entries)
        if (entry.value.generating.value != null) entry.key,
    };

    final runningWorkspaces = <int>{};
    final runningInWorkspace = <String>{};
    for (final id in runningIds) {
      final workspaceId =
          (_metaFor(id) ?? _selections[id]?.session)?.workspaceId;
      if (workspaceId == null) continue;
      runningWorkspaces.add(workspaceId);
      if (workspaceId == activeWs?.workspaceId) runningInWorkspace.add(id);
    }

    // Share the remaining space between the two resizable panes without
    // overwriting the user's preferred widths when the window shrinks.
    const reserve = 448.0 + 2 * 6; // conversation and resize handles
    final available = MediaQuery.sizeOf(context).width - reserve;
    double shrink() {
      final total = _leftWidth.value + _rightWidth.value;
      final extra = total - _minLeft - _minRight;
      return extra <= 0 ? 0 : ((total - available) / extra).clamp(0.0, 1.0);
    }

    final drawers = Listenable.merge([
      _leftDrawer,
      _rightDrawer,
      _leftWidth,
      _rightWidth,
    ]);

    return _keyboardScope(
      child: Scaffold(
        backgroundColor: p.bg,
        body: DefaultTextStyle(
          style: FlintText.body.copyWith(color: p.fg),
          child: Stack(
            children: [
              Row(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  AnimatedBuilder(
                    animation: drawers,
                    builder: (context, child) {
                      final t = _leftDrawer.value.clamp(0.0, 1.0);
                      if (t <= 0.001 && !_leftOpen) {
                        return const SizedBox.shrink();
                      }
                      final width =
                          _leftWidth.value -
                          (_leftWidth.value - _minLeft) *
                              shrink() *
                              _rightDrawer.value.clamp(0.0, 1.0);
                      return ClipRect(
                        child: SizedBox(
                          width: snapToPixel(context, width * t),
                          child: OverflowBox(
                            alignment: Alignment.centerRight,
                            minWidth: width,
                            maxWidth: width,
                            child: child,
                          ),
                        ),
                      );
                    },
                    child: RepaintBoundary(
                      child: FlintSidebar(
                        key: _sidebarKey,
                        workspaces: _workspaces,
                        sessions: _sessions,
                        archivedSessions: _archivedSessions,
                        archivedExpanded: _archivedExpanded,
                        loadingArchived: _loadingArchived,
                        hasMoreArchived: _nextArchivedBefore != null,
                        loadingMoreArchived: _loadingMoreArchived,
                        selectedSessionId: _selectedSessionId,
                        pendingSessionIds: pendingIds,
                        runningSessionIds: runningIds,
                        sessionDeltas: {
                          for (final entry in _controllers.entries)
                            entry.key: ?recentSessionDelta(entry.value),
                        },
                        runningWorkspaceIds: runningWorkspaces,
                        processingSessionIds: {
                          ..._sending.whereType<String>(),
                          for (final entry in _controllers.entries)
                            if (entry.value.compacting) entry.key,
                        },
                        searchController: _searchCtrl,
                        searchFocus: _searchFocus,
                        hasMoreSessions: _nextSessionsBefore != null,
                        loadingMore: _loadingMoreSessions,
                        dark: shell.dark,
                        onNewSession: _newSession,
                        newSessionShortcut:
                            _shortcuts[FlintShortcut.newSession],
                        settingsShortcut:
                            _shortcuts[FlintShortcut.openSettings],
                        onNewSessionForWorkspace: (w) =>
                            _newSession(workspace: w),
                        onSelectSession: _selectSession,
                        onAddWorkspace: () => unawaited(_addWorkspace()),
                        onLoadMore: () => unawaited(_loadMoreSessions()),
                        onToggleArchived: () => unawaited(_toggleArchived()),
                        onLoadMoreArchived: () =>
                            unawaited(_loadMoreArchived()),
                        onRenameSession: _renameSession,
                        onRenameWorkspace: _renameWorkspace,
                        onPinSession: (s, pinned) =>
                            unawaited(_pinSession(s, pinned)),
                        onArchiveSession: (s, archived) =>
                            unawaited(_archiveSession(s, archived)),
                        onEditSessionTags: (s) =>
                            unawaited(_editSessionTags(s)),
                        availableTags: _sessionTags,
                        selectedTag: _selectedSessionTag,
                        onTagSelected: _selectSessionTag,
                        onExportSession: _exportSession,
                        onRequestDeleteSession: (s) =>
                            unawaited(_deleteSessionNow(s)),
                        onRequestRemoveWorkspace: (w) =>
                            unawaited(_removeWorkspaceNow(w)),
                        onOpenSettings: _openSettings,
                        updates: _updates,
                        onOpenUpdates: () =>
                            _openSettings(page: SettingsPage.updates),
                        onToggleTheme: shell.onToggleTheme,
                      ),
                    ),
                  ),
                  if (_leftOpen)
                    _ResizeHandle(
                      onReset: () => _resetWidth(_leftWidth, _defaultLeft),
                      onStart: _leftWidth.stop,
                      onDelta: (dx) => _leftWidth.value += dx,
                      onEnd: _persistWidths,
                    ),
                  Expanded(
                    child: RepaintBoundary(
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.stretch,
                        children: [
                          _buildTopBar(p, activeCtrl, activeWs, activeBranch),
                          FlintAccordion(
                            expanded: _statusMessage != null,
                            child: _buildOfflineBanner(
                              p,
                              _statusMessage ?? _lastStatusMessage ?? '',
                            ),
                          ),
                          FlintAccordion(
                            expanded: _sendError != null,
                            child: _buildSendErrorBanner(
                              p,
                              _sendError ?? _lastSendError ?? '',
                            ),
                          ),
                          FlintAccordion(
                            expanded: _confirmingQuit,
                            child: _buildQuitConfirmBanner(p),
                          ),
                          FlintAccordion(
                            expanded: _notice != null,
                            child: _buildNoticeBanner(
                              p,
                              _notice ?? _lastNotice,
                            ),
                          ),
                          Expanded(
                            child: Stack(
                              children: [
                                Positioned.fill(
                                  child: _buildMainStage(
                                    activeCtrl,
                                    runningWorkspaces.contains(
                                      activeWs?.workspaceId,
                                    ),
                                  ),
                                ),
                                if (activeCtrl != null &&
                                    !(_rightOpen && _inspectorTab == 0))
                                  Positioned(
                                    top: 10,
                                    right: 20,
                                    child: _FloatingTaskCard(
                                      session: activeCtrl,
                                      onOpenPlan: () {
                                        setState(() => _focusChangePath = null);
                                        _setRightOpen(true, tab: 0);
                                      },
                                    ),
                                  ),
                                Positioned.fill(
                                  child: _composerDock(
                                    p,
                                    activeCtrl,
                                    activeWs,
                                    activeBranch,
                                  ),
                                ),
                              ],
                            ),
                          ),
                        ],
                      ),
                    ),
                  ),
                  if (_rightOpen)
                    _ResizeHandle(
                      onReset: () => _resetWidth(_rightWidth, _defaultRight),
                      onStart: _rightWidth.stop,
                      onDelta: (dx) => _rightWidth.value -= dx,
                      onEnd: _persistWidths,
                    ),
                  AnimatedBuilder(
                    animation: drawers,
                    builder: (context, child) {
                      final t = _rightDrawer.value.clamp(0.0, 1.0);
                      if (t <= 0.001 && !_rightOpen) {
                        return const SizedBox.shrink();
                      }
                      final width =
                          _rightWidth.value -
                          (_rightWidth.value - _minRight) *
                              shrink() *
                              _leftDrawer.value.clamp(0.0, 1.0);
                      return ClipRect(
                        child: SizedBox(
                          width: snapToPixel(context, width * t),
                          child: OverflowBox(
                            alignment: Alignment.centerLeft,
                            minWidth: width,
                            maxWidth: width,
                            child: child,
                          ),
                        ),
                      );
                    },
                    child: RepaintBoundary(
                      child: FlintInspector(
                        session: activeCtrl,
                        workspaceRunning: runningInWorkspace.isNotEmpty,
                        runningSessionIds: runningInWorkspace,
                        goalCard: GoalCard(
                          key: ValueKey(_selectedSessionId),
                          chatId: _selectedSessionId,
                          command: _exec,
                          editing: _goalEditing,
                          failedDraft: _failedGoalDrafts[_selectedSessionId],
                          onEditingChanged: (editing) => setState(() {
                            _goalEditing = editing;
                            if (!editing) {
                              _failedGoalDrafts.remove(_selectedSessionId);
                            }
                          }),
                          onSaveDraft: _saveDraftGoal,
                          titleFocus: _goalFocus,
                        ),
                        toggleShortcut: _shortcuts[FlintShortcut.toggleRight],
                        workspace: activeWs,
                        directWorkspace:
                            activeWs != null &&
                            _directWorkspaces[activeWs.workspaceId] == true,
                        command: _exec,
                        openPipe: _openPipe,
                        onBranchChanged: activeWs == null
                            ? null
                            : () => unawaited(
                                _refreshBranch(activeWs.workspaceId),
                              ),
                        onOpenWorktreeSession: _openWorktreeSession,
                        onRequestFileChange: _attachFileQuote,
                        onQuoteDiff: (excerpt) => _attachTextQuote(
                          excerpt,
                          label: excerpt
                              .split('\n')
                              .first
                              .split(RegExp(r'[/\\]'))
                              .last,
                        ),
                        openedFiles: _openedFiles,
                        activeFileIndex: _activeFileIndex,
                        onSelectFile: (i) =>
                            setState(() => _activeFileIndex = i),
                        onCloseFile: (i) => setState(() {
                          if (i >= 0 && i < _openedFiles.length) {
                            _openedFiles.removeAt(i);
                            if (_activeFileIndex >= _openedFiles.length) {
                              _activeFileIndex = math.max(
                                0,
                                _openedFiles.length - 1,
                              );
                            }
                          }
                        }),
                        focusChangePath: _focusChangePath,
                        tab: _inspectorTab,
                        visible: _rightOpen && !_showSettings,
                        onTabChanged: (t) => setState(() {
                          if (t != 1) _focusChangePath = null;
                          if (t != 0) _goalEditing = false;
                          _inspectorTab = t;
                        }),
                        onClose: () => _setRightOpen(false),
                      ),
                    ),
                  ),
                ],
              ),
              if (_showSettings || _settingsAnim.value > 0.002)
                Positioned.fill(
                  child: AnimatedBuilder(
                    animation: _settingsAnim,
                    builder: (context, child) {
                      final t = _settingsAnim.value.clamp(0.0, 1.0);
                      return IgnorePointer(
                        ignoring: !_showSettings,
                        child: Transform.translate(
                          offset: Offset(
                            0,
                            snapToPixel(context, 12.0 * (1.0 - t)),
                          ),
                          child: child,
                        ),
                      );
                    },
                    child: FadeTransition(
                      opacity: _settingsOpacity,
                      child: RepaintBoundary(
                        child: FlintSettings(
                          key: ValueKey(_settingsPage),
                          profiles: _profiles,
                          transport: _transport,
                          shortcutRequest: _shortcutRequest,
                          snippetStore: shell.snippetStore,
                          updates: _updates,
                          initialPage: _settingsPage,
                          workspaceId: activeWs?.workspaceId,
                          settings: _settings,
                          budgetSummary: _budgetSummary,
                          dark: shell.dark,
                          onToggleTheme: shell.onToggleTheme,
                          hideToTray: _hideToTray,
                          onToggleHideToTray: Platform.isWindows
                              ? _toggleHideToTray
                              : null,
                          workspaces: _workspaces,
                          activeWorkspaceId: activeWs?.workspaceId,
                          reviewCommand: _exec,
                          openPipe: _openPipe,
                          onCommand: _exec,
                          onSettingsUpdated: (next) {
                            if (!mounted) return;
                            setState(() => _updateSettings(next));
                          },
                          onClose: _closeSettings,
                        ),
                      ),
                    ),
                  ),
                ),
              if (_showSearchPalette)
                Positioned.fill(
                  child: FlintSearchPalette(
                    activeWorkspace: activeWs,
                    commands: _quickPaletteCommands(),
                    tags: _sessionTags,
                    onSearch: _searchSessions,
                    onSelectHit: _openSearchHit,
                    onClose: _closeSearchPalette,
                  ),
                ),
            ],
          ),
        ),
      ),
    );
  }

  Widget _buildTopBar(
    FlintPalette p,
    SessionController? activeCtrl,
    Workspace? activeWs,
    String? branch,
  ) {
    final activeMeta = _activeMeta;
    final sessionTitle = activeMeta?.label ?? '新对话';
    final wsName = activeWs?.displayName;
    final pending = activeCtrl?.pendingCount ?? 0;
    if (pending > 0) _lastPending = pending;
    final delta = activeCtrl == null
        ? null
        : recentSessionDelta(activeCtrl, limit: null);
    final binding = _shortcuts[FlintShortcut.search];
    final canRename = activeMeta != null && activeMeta.archived != true;

    return SizedBox(
      key: const ValueKey('workspace-top-bar'),
      height: 44,
      child: LayoutBuilder(
        builder: (context, bounds) {
          final wide = bounds.maxWidth >= 680;
          return Padding(
            padding: const EdgeInsets.symmetric(horizontal: 12),
            child: Row(
              spacing: FlintButtonSize.toolbarGap,
              children: [
                FlintButton(
                  size: FlintButtonSize.toolbar,
                  icon: FlintGlyph.sidebarLeft,
                  tooltip:
                      '${_leftOpen ? '收起' : '展开'}左侧栏 (${_shortcuts[FlintShortcut.toggleLeft]})',
                  onPressed: () => _setLeftOpen(!_leftOpen),
                ),

                Expanded(
                  child: Row(
                    spacing: 6,
                    children: [
                      if (wide && wsName != null) ...[
                        Flexible(
                          child: Text(
                            wsName,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: FlintText.style(
                              size: 13,
                              weight: FontWeight.w500,
                              color: p.muted,
                            ),
                          ),
                        ),
                        if (branch != null && branch.isNotEmpty)
                          Flexible(child: BranchBadge(branch)),
                        Text(
                          '·',
                          style: FlintText.style(size: 14, color: p.muted),
                        ),
                      ],
                      Flexible(
                        flex: 2,
                        child: _renamingTopTitle && canRename
                            ? ConstrainedBox(
                                constraints: const BoxConstraints(
                                  maxWidth: 320,
                                ),
                                child: FlintFieldFrame(
                                  focused: true,
                                  radius: 8,
                                  color: p.surface,
                                  child: Padding(
                                    padding: const EdgeInsets.symmetric(
                                      horizontal: 8,
                                    ),
                                    child: TextField(
                                      selectionControls:
                                          desktopTextSelectionHandleControls,
                                      key: const ValueKey('top-title-editor'),
                                      controller: _topTitleCtrl,
                                      focusNode: _topTitleFocus,
                                      style: FlintText.style(
                                        size: 14,
                                        weight: FontWeight.w600,
                                        color: p.fg,
                                      ),
                                      cursorColor: p.fg,
                                      decoration: const InputDecoration(
                                        isDense: true,
                                        border: InputBorder.none,
                                        contentPadding: EdgeInsets.symmetric(
                                          vertical: 4,
                                        ),
                                      ),
                                      onSubmitted: (_) =>
                                          _commitTopTitleRename(activeMeta),
                                      onTapOutside: (_) =>
                                          _commitTopTitleRename(activeMeta),
                                    ),
                                  ),
                                ),
                              )
                            : Tooltip(
                                message: canRename ? '单击重命名会话' : sessionTitle,
                                child: TextButton(
                                  key: const ValueKey('top-title'),
                                  onPressed: canRename
                                      ? () => _beginTopTitleRename(activeMeta)
                                      : null,
                                  style: ButtonStyle(
                                    minimumSize: const WidgetStatePropertyAll(
                                      Size(0, 32),
                                    ),
                                    padding: const WidgetStatePropertyAll(
                                      EdgeInsets.symmetric(horizontal: 6),
                                    ),
                                    shape: WidgetStatePropertyAll(
                                      RoundedRectangleBorder(
                                        borderRadius: BorderRadius.circular(8),
                                      ),
                                    ),
                                    backgroundColor:
                                        WidgetStateProperty.resolveWith(
                                          (states) =>
                                              states.contains(
                                                    WidgetState.hovered,
                                                  ) ||
                                                  states.contains(
                                                    WidgetState.focused,
                                                  )
                                              ? p.hover
                                              : Colors.transparent,
                                        ),
                                  ),
                                  child: Text(
                                    sessionTitle,
                                    maxLines: 1,
                                    overflow: TextOverflow.ellipsis,
                                    style: FlintText.style(
                                      size: 14,
                                      weight: FontWeight.w600,
                                      color: p.fg,
                                    ),
                                  ),
                                ),
                              ),
                      ),
                      if (activeMeta?.forkedFromTurn case final number?)
                        Flexible(
                          child: Container(
                            decoration: BoxDecoration(
                              borderRadius: BorderRadius.circular(8),
                              color: p.accentSurface,
                            ),
                            padding: const EdgeInsets.symmetric(
                              horizontal: 8,
                              vertical: 4,
                            ),
                            child: FittedBox(
                              fit: BoxFit.scaleDown,
                              child: Text(
                                '↳ 分叉自第 $number 轮',
                                style: FlintText.style(size: 12, color: p.fg),
                              ),
                            ),
                          ),
                        ),
                    ],
                  ),
                ),
                if (activeMeta?.archived == true)
                  FlintButton(
                    size: FlintButtonSize.toolbar,
                    label: '已归档 · 恢复',
                    tonal: true,
                    onPressed: () =>
                        unawaited(_archiveSession(activeMeta!, false)),
                  ),
                FlintPresence(
                  visible: pending > 0,
                  collapseWidth: true,
                  child: FlintButton(
                    size: FlintButtonSize.toolbar,
                    icon: FlintGlyph.shield,
                    label: '${pending > 0 ? pending : _lastPending} 待审批',
                    tonal: true,
                    onPressed: () => _setRightOpen(true, tab: 2),
                  ),
                ),

                if (delta != null)
                  Tooltip(
                    message: '查看本会话变更',
                    child: TextButton(
                      key: const ValueKey('session-delta'),
                      style: ButtonStyle(
                        minimumSize: const WidgetStatePropertyAll(Size(0, 32)),
                        maximumSize: WidgetStatePropertyAll(
                          Size(wide ? 138 : 76, 32),
                        ),
                        padding: const WidgetStatePropertyAll(
                          EdgeInsets.symmetric(horizontal: 6),
                        ),
                        backgroundColor: WidgetStateProperty.resolveWith(
                          (states) => states.isEmpty ? p.sidebar : p.hover,
                        ),
                        shape: WidgetStatePropertyAll(
                          RoundedRectangleBorder(
                            borderRadius: BorderRadius.circular(8),
                          ),
                        ),
                      ),
                      onPressed: () {
                        setState(() => _focusChangePath = null);
                        _setRightOpen(true, tab: 1);
                      },
                      child: LineDeltaLabel(delta),
                    ),
                  ),
                FlintButton(
                  size: FlintButtonSize.toolbar,
                  key: const ValueKey('global-search-toggle'),
                  icon: FlintGlyph.search,
                  label: wide ? binding : null,
                  semanticLabel: '全局搜索与快捷命令 ($binding)',
                  tooltip: '全局搜索与快捷命令 ($binding)',
                  tonal: wide,
                  selected: _showSearchPalette,
                  onPressed: _openSearchPalette,
                ),
                FlintButton(
                  key: const ValueKey('top-shortcuts-toggle'),
                  size: FlintButtonSize.toolbar,
                  icon: FlintGlyph.keyboard,
                  tooltip: '快捷键速查 (Ctrl+/)',
                  onPressed: _showShortcuts,
                ),
                if (!_leftOpen) ...[
                  FlintButton(
                    key: const ValueKey('top-theme-toggle'),
                    size: FlintButtonSize.toolbar,
                    icon: shell.dark ? FlintGlyph.sun : FlintGlyph.moon,
                    tooltip: shell.dark ? '亮色主题' : '暗色主题',
                    onPressed: shell.onToggleTheme,
                  ),
                  FlintButton(
                    key: const ValueKey('top-settings-toggle'),
                    size: FlintButtonSize.toolbar,
                    icon: FlintGlyph.settings,
                    tooltip: '打开设置 (${_shortcuts[FlintShortcut.openSettings]})',
                    onPressed: _openSettings,
                  ),
                ],
                FlintButton(
                  size: FlintButtonSize.toolbar,
                  key: const ValueKey('inspector-toggle'),
                  icon: FlintGlyph.sidebarRight,
                  tooltip:
                      '${_rightOpen ? '关闭' : '打开'}检查器 (${_shortcuts[FlintShortcut.toggleRight]})',
                  selected: _rightOpen,
                  onPressed: () => _setRightOpen(!_rightOpen),
                ),
              ],
            ),
          );
        },
      ),
    );
  }

  Widget _buildOfflineBanner(FlintPalette p, String message) {
    if (message.isNotEmpty) _lastStatusMessage = message;
    return Padding(
      padding: const EdgeInsets.fromLTRB(20, 2, 20, 6),
      child: Center(
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 760),
          child: DecoratedBox(
            decoration: BoxDecoration(
              color: p.surface,
              borderRadius: BorderRadius.circular(10),
            ),
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
              child: OverflowBar(
                alignment: MainAxisAlignment.spaceBetween,
                overflowAlignment: OverflowBarAlignment.center,
                spacing: 10,
                overflowSpacing: 6,
                children: [
                  Semantics(
                    liveRegion: true,
                    child: Text(
                      message,
                      style: FlintText.style(
                        size: 13,
                        height: 1.5,
                        color: p.fg,
                      ),
                    ),
                  ),
                  FlintButton(
                    size: FlintButtonSize.compact,
                    label: '重试连接',
                    tonal: true,
                    onPressed: _transport.retry,
                  ),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }

  Widget _buildSendErrorBanner(FlintPalette p, String message) {
    if (message.isNotEmpty) _lastSendError = message;
    return Padding(
      padding: const EdgeInsets.fromLTRB(20, 2, 20, 6),
      child: Center(
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 760),
          child: DecoratedBox(
            decoration: BoxDecoration(
              color: p.surface,
              borderRadius: BorderRadius.circular(10),
            ),
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
              child: Row(
                spacing: 10,
                children: [
                  Expanded(
                    child: Text(
                      message,
                      style: FlintText.style(size: 13, color: p.fg),
                    ),
                  ),
                  FlintButton(
                    size: FlintButtonSize.compact,
                    icon: FlintGlyph.close,
                    tooltip: '关闭提示',
                    onPressed: () => setState(() {
                      _selectionErrors.remove(_selectedSessionId);
                      _sendError = null;
                    }),
                  ),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }

  Widget _buildQuitConfirmBanner(FlintPalette p) {
    return Padding(
      padding: const EdgeInsets.fromLTRB(20, 2, 20, 6),
      child: Center(
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 760),
          child: DecoratedBox(
            decoration: BoxDecoration(
              color: p.dangerBg,
              border: p.hairline,
              borderRadius: BorderRadius.circular(10),
            ),
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
              child: Row(
                spacing: 8,
                children: [
                  Expanded(
                    child: Text(switch (_quitActiveTasks) {
                      null => '无法确认后台任务状态，完全退出可能中断正在进行的任务。',
                      0 => '当前仍有任务在运行或等待审批，完全退出将停止后台服务。',
                      final count => '后台仍有 $count 个任务在运行或等待审批，完全退出将停止后台服务。',
                    }, style: FlintText.style(size: 13, color: p.dangerFg)),
                  ),
                  FlintButton(
                    size: FlintButtonSize.compact,
                    label: '继续后台运行',
                    tonal: true,
                    onPressed: () => setState(() => _confirmingQuit = false),
                  ),
                  FlintButton(
                    size: FlintButtonSize.compact,
                    label: '仍要完全退出',
                    danger: true,
                    onPressed: () => unawaited(_forceQuitAll()),
                  ),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }

  Widget _buildNoticeBanner(FlintPalette p, String message) {
    return Padding(
      padding: const EdgeInsets.fromLTRB(20, 2, 20, 6),
      child: Center(
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 760),
          child: DecoratedBox(
            decoration: BoxDecoration(
              color: p.surface,
              borderRadius: BorderRadius.circular(10),
            ),
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
              child: Row(
                spacing: 10,
                children: [
                  Expanded(
                    child: Text(
                      message,
                      style: FlintText.style(size: 13, color: p.fg),
                    ),
                  ),
                  FlintButton(
                    size: FlintButtonSize.compact,
                    icon: FlintGlyph.close,
                    tooltip: '关闭通知',
                    onPressed: () {
                      _noticeTimer?.cancel();
                      setState(() => _notice = null);
                    },
                  ),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }

  // A sibling task can start and finish while a rollback dialog is open.
  // Read the controllers directly, even between two workbench rebuilds.
  Map<SessionController, int>? _workspaceVersions(SessionController target) {
    if (!mounted || target != _activeController) return null;
    final workspace = _activeMeta?.workspaceId;
    final versions = <SessionController, int>{};
    for (final entry in _controllers.entries) {
      final session = entry.value;
      final meta = _metaFor(entry.key) ?? _selections[entry.key]?.session;
      if (session != target &&
          (workspace == null || meta?.workspaceId != workspace)) {
        continue;
      }
      if (session.generating.value != null ||
          session.compacting ||
          _sending.contains(entry.key)) {
        return null;
      }
      versions[session] = session.changesVersion;
    }
    return versions;
  }

  bool _isEmpty(SessionController? session) =>
      session == null ||
      (session.length == 0 &&
          session.compactionFeedback.value == null &&
          session.status == SessionStatus.online &&
          !session.pageFailed);

  Widget _composerDock(
    FlintPalette p,
    SessionController? session,
    Workspace? workspace,
    String? branch,
  ) {
    final ready =
        _activeCli || _orchestrating || _settings.availableModels.isNotEmpty;
    return ListenableBuilder(
      listenable: Listenable.merge([session, session?.compactionFeedback]),
      child: NotificationListener<SizeChangedLayoutNotification>(
        onNotification: (_) {
          _measureComposer();
          return false;
        },
        child: SizeChangedLayoutNotifier(
          key: _composerKey,
          child: _buildFloatingComposer(p, session, workspace, branch),
        ),
      ),
      builder: (context, composer) {
        final empty = _isEmpty(session);
        return AnimatedAlign(
          alignment: empty ? Alignment.center : Alignment.bottomCenter,
          curve: FlintMotion.easeOut,
          duration: FlintMotion.resolve(context, FlintMotion.accordionOpen),
          child: SingleChildScrollView(
            primary: false,
            reverse: true,
            child: Column(
              mainAxisSize: MainAxisSize.min,
              children: [
                FlintAccordion(
                  expanded: empty,
                  child: WorkspaceLaunchpad(
                    name: workspace?.displayName,
                    branch: branch,
                    onReview: () => _launchPrompt(
                      '审查当前工作区所有未提交的改动，按风险列出具体文件、问题和建议。只审查，不修改文件。',
                      send: ready,
                    ),
                    onCreate: workspace == null || _creatingWorktree
                        ? null
                        : () => _startWorktree(workspace),
                    onSearch: _openSearchPalette,
                    onStatus: () => _setRightOpen(true, tab: worktreeTab),
                    onAdd: _addWorkspace,
                    onOverview: () =>
                        _launchPrompt('帮我梳理当前项目的目录结构、核心模块边界与构建命令。'),
                    onConfigure: ready ? null : _openSettings,
                  ),
                ),
                composer!,
              ],
            ),
          ),
        );
      },
    );
  }

  Widget _buildMainStage(SessionController? activeCtrl, bool workspaceRunning) {
    final stageKey = activeCtrl?.feed.cursor.sessionId ?? 'welcome';
    final Widget content;
    if (activeCtrl == null) {
      content = const SizedBox.shrink();
    } else {
      content = ListenableBuilder(
        key: ValueKey(stageKey),
        listenable: Listenable.merge([
          activeCtrl,
          _composerHeight,
          activeCtrl.compactionFeedback,
        ]),
        builder: (context, _) {
          if (_isEmpty(activeCtrl)) return const SizedBox.shrink();
          return FlintTranscript(
            workspaceRunning: workspaceRunning,
            workspaceVersions: () => _workspaceVersions(activeCtrl),
            readingPosition: _readingPositions.putIfAbsent(
              stageKey,
              TranscriptPosition.new,
            ),
            settings: _settings,
            session: activeCtrl,
            orchestrating: _orchestrating,
            selectedModel: _activeModel,
            bottomPadding: _composerHeight.value + 16,
            onReload: () {
              final meta = _activeMeta;
              if (meta == null || _activeController != activeCtrl) return;
              _controllers.remove(meta.sessionId);
              activeCtrl.reviewRevision.removeListener(
                _onControllerReviewChanged,
              );
              activeCtrl.compactionFeedback.removeListener(
                _onControllerReviewChanged,
              );
              activeCtrl.dispose();
              _selectSession(meta);
            },
            onOpenInspector: () => _setRightOpen(true, tab: 2),
            onOpenChanges: () {
              setState(() => _focusChangePath = null);
              _setRightOpen(true, tab: 1);
            },
            onOpenFilePreview: (preview) {
              if (preview.isDiff && preview.path != null) {
                setState(() => _focusChangePath = preview.path);
                _setRightOpen(true, tab: 1);
              } else {
                setState(() {
                  _focusChangePath = null;
                  final existing = _openedFiles.indexWhere(
                    (f) => f.title == preview.title && f.path == preview.path,
                  );
                  if (existing >= 0) {
                    _openedFiles[existing] = preview;
                    _activeFileIndex = existing;
                  } else {
                    if (_openedFiles.length >= 8) _openedFiles.removeAt(0);
                    _openedFiles.add(preview);
                    _activeFileIndex = _openedFiles.length - 1;
                  }
                });
                _setRightOpen(true, tab: 5);
              }
            },
            onQuoteSelection: _attachTextQuote,
            onFork: (number) => unawaited(_fork(activeCtrl, number)),
            onRetry: (prompt) {
              if (_activeController != activeCtrl || _selectionBlocked) return;
              final id = _selectedSessionId;
              _composerFocus.requestFocus();
              if (_composerCtrl.text.isNotEmpty ||
                  (_draftImages[id]?.isNotEmpty ?? false) ||
                  (_draftQuotes[id]?.isNotEmpty ?? false)) {
                _showNotice('请先处理输入框中的草稿或附件，再重试。');
                return;
              }
              _composerCtrl.value = TextEditingValue(
                text: prompt,
                selection: TextSelection.collapsed(offset: prompt.length),
              );
              unawaited(_send());
            },
          );
        },
      );
    }
    return FlintDisplay(
      notifier: _display,
      child: FlintSlideSwitch(
        direction: _switchDir,
        axis: Axis.vertical,
        distance: 8,
        child: content,
      ),
    );
  }

  ({String key, AiChoicePrompt prompt})? _activeChoiceFor(
    SessionController? ctrl,
  ) {
    if (ctrl == null ||
        ctrl.length == 0 ||
        ctrl.generating.value != null ||
        _sendingHere ||
        ctrl.approval != null) {
      return null;
    }
    final turn = ctrl[0];
    final live = ctrl.activity(turn);
    if (live != null && !live.terminal) return null;
    final text = turn.assistantText.isNotEmpty
        ? turn.assistantText
        : (live?.text ?? '');
    if (text.trim().isEmpty) return null;
    final key = '${ctrl.feed.cursor.sessionId}:${turn.number}:${text.length}';
    if (_dismissedChoices.contains(key)) return null;
    if (_cachedChoiceKey != key) {
      _cachedChoiceKey = key;
      _cachedChoice = extractAiChoicePrompt(text);
    }
    final prompt = _cachedChoice;
    if (prompt == null) return null;
    return (key: key, prompt: prompt);
  }

  Widget _buildChoicePopupSlot(SessionController? activeCtrl) {
    if (activeCtrl == null) return const SizedBox.shrink();
    return ListenableBuilder(
      listenable: Listenable.merge([
        activeCtrl,
        activeCtrl.generating,
        activeCtrl.reviewRevision,
        _composerCtrl,
      ]),
      builder: (context, _) {
        final active = _activeChoiceFor(activeCtrl);
        final visible = active != null && _composerCtrl.text.isEmpty;
        return Center(
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 760),
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 20),
              child: FlintAccordion(
                expanded: visible,
                child: active == null
                    ? const SizedBox.shrink()
                    : FlintChoicePopupCard(
                        choice: active.prompt,
                        onSelect: (reply) {
                          setState(() => _dismissedChoices.add(active.key));
                          _composerCtrl.text = reply;
                          _composerCtrl.selection = TextSelection.collapsed(
                            offset: reply.length,
                          );
                          unawaited(_send());
                        },
                        onFill: (reply) {
                          setState(() => _dismissedChoices.add(active.key));
                          _composerCtrl.text = reply;
                          _composerCtrl.selection = TextSelection.collapsed(
                            offset: reply.length,
                          );
                          _composerFocus.requestFocus();
                        },
                        onDismiss: () =>
                            setState(() => _dismissedChoices.add(active.key)),
                      ),
              ),
            ),
          ),
        );
      },
    );
  }

  Widget _buildFloatingComposer(
    FlintPalette p,
    SessionController? activeCtrl,
    Workspace? activeWs,
    String? activeBranch,
  ) {
    final busy = activeCtrl?.generating.value != null;
    final needsSync = _needsSync.contains(_selectedSessionId);
    final direct =
        activeWs != null && _directWorkspaces[activeWs.workspaceId] == true;
    return ColoredBox(
      color: p.bg,
      child: Padding(
        padding: const EdgeInsets.only(top: 10),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            _buildChoicePopupSlot(activeCtrl),
            FlintComposer(
              controller: _composerCtrl,
              onApprovalKey: _handleApprovalKey,
              snippetStore: shell.snippetStore,
              activeFile:
                  _focusChangePath ??
                  _openedFiles.elementAtOrNull(_activeFileIndex)?.path,
              focusNode: _composerFocus,
              settings: _settings,
              budgetSummary: _budgetSummary,
              workspaces: _workspaces,
              selectedWorkspace: activeWs,
              branch: activeBranch,
              directWorkspace: direct,
              selectedModel: _activeModel,
              useCli: _activeCli,
              orchestrating: _orchestrating,
              canUseCli: _canUseCli,
              syncing: _changing,
              onResync: needsSync
                  ? () => unawaited(_resync(_selectedSessionId!))
                  : null,
              busy: busy,
              followUps: activeCtrl == null ? null : _followUps[activeCtrl],
              sending: _sendingHere,
              session: activeCtrl,
              onSend: () => unawaited(_send()),
              onStop: busy ? _stopActive : null,
              onSelectModel: (ref) => unawaited(_select(ref)),
              onSelectEffort: (ref) =>
                  unawaited(_select(ref, effortOnly: true)),
              onSelectCli: () => unawaited(_select(null)),
              cliEngineId: _activeEngineId,
              onSelectEngine: (id) => unawaited(_select(null, engineId: id)),
              onToggleOrchestration: _togglePlanner,
              onApplyRouting: _applyRouting,
              onOpenRouting: () => _openSettings(page: SettingsPage.routing),
              onOpenSettings: _openSettings,
              onSelectWorkspace: _activeMeta == null
                  ? (ws) {
                      setState(() => _chooseWorkspace(ws));
                      if (ws != null) {
                        unawaited(_refreshBranch(ws.workspaceId));
                      }
                      unawaited(_refreshPromptTemplates(ws?.workspaceId));
                    }
                  : null,
              onAddWorkspace: _activeMeta == null
                  ? () => unawaited(_addWorkspace())
                  : null,
              attachedImages: _draftImages[_selectedSessionId] ?? const [],
              onRemoveImage: _removeImage,
              onAddImage: _localInput ? null : _pickImages,
              onPasteImage: _pasteClipboardImages,
              attachedQuotes: _draftQuotes[_selectedSessionId] ?? const [],
              onRemoveQuote: _removeQuote,
              approvalMode: _currentApprovalMode,
              onSelectApprovalMode: _selectApprovalMode,
              command: _exec,
              onMention: _attachFileQuote,
              onSlash: _onSlash,
              promptTemplates: _promptTemplatesWsId == activeWs?.workspaceId
                  ? _promptTemplates
                  : const [],
            ),
          ],
        ),
      ),
    );
  }

  void _attachTextQuote(String raw, {String? label}) {
    final trimmed = raw.trim();
    if (trimmed.isEmpty) return;
    if (label == null) {
      final oneLine = trimmed.replaceAll(RegExp(r'\s+'), ' ');
      label = oneLine.length > 36 ? '${oneLine.substring(0, 36)}…' : oneLine;
    }
    final quote = PendingQuote(id: 'q-${++_quoteSeq}', label: label, text: raw);
    final key = _selectedSessionId;
    final current = List<PendingQuote>.of(_draftQuotes[key] ?? const []);
    setState(() {
      _draftQuotes[key] = [...current, quote];
    });
    _composerFocus.requestFocus();
  }

  void _attachFileQuote(String path) {
    final clean = path.trim();
    if (clean.isEmpty) return;
    final parts = clean.split(RegExp(r'[/\\]'));
    final label = parts.last.isNotEmpty
        ? parts.last
        : parts.length > 1
        ? '${parts[parts.length - 2]}/'
        : clean;
    final key = _selectedSessionId;
    final current = List<PendingQuote>.of(_draftQuotes[key] ?? const []);
    setState(() {
      _draftQuotes[key] = [
        ...current,
        PendingQuote(
          id: 'q-${++_quoteSeq}',
          label: label,
          text: clean,
          isFile: true,
        ),
      ];
    });
    _composerFocus.requestFocus();
  }

  void _removeQuote(String id) {
    final key = _selectedSessionId;
    final current = _draftQuotes[key];
    if (current == null) return;
    final next = current.where((q) => q.id != id).toList();
    setState(() {
      if (next.isEmpty) {
        _draftQuotes.remove(key);
      } else {
        _draftQuotes[key] = next;
      }
    });
  }

  void _openSearchPalette() {
    if (_showSearchPalette) return;
    setState(() => _showSearchPalette = true);
  }

  void _closeSearchPalette() {
    if (!_showSearchPalette) return;
    setState(() => _showSearchPalette = false);
    _restoreComposer();
  }

  List<QuickPaletteCommand> _quickPaletteCommands() => [
    QuickPaletteCommand(
      id: 'new',
      label: '新建会话',
      shortcut: _shortcuts[FlintShortcut.newSession],
      icon: FlintGlyph.plus,
      keywords: 'new chat session 新建 对话 会话',
      onRun: _newSession,
    ),
    QuickPaletteCommand(
      id: 'settings',
      label: '打开设置',
      shortcut: _shortcuts[FlintShortcut.openSettings],
      icon: FlintGlyph.settings,
      keywords: 'settings provider model api 设置 厂商 模型',
      onRun: _openSettings,
    ),
    QuickPaletteCommand(
      id: 'theme',
      label: shell.dark ? '切换到亮色主题' : '切换到暗色主题',
      shortcut: '',
      icon: shell.dark ? FlintGlyph.sun : FlintGlyph.moon,
      keywords: 'theme dark light 主题 亮色 暗色',
      onRun: shell.onToggleTheme,
    ),
    QuickPaletteCommand(
      id: 'sidebar',
      label: _leftOpen ? '收起左侧栏' : '展开左侧栏',
      shortcut: _shortcuts[FlintShortcut.toggleLeft],
      icon: FlintGlyph.sidebarLeft,
      keywords: 'sidebar left 左侧栏 侧边栏',
      onRun: () => _setLeftOpen(!_leftOpen),
    ),
    QuickPaletteCommand(
      id: 'inspector',
      label: _rightOpen ? '关闭右侧检查器' : '打开右侧检查器',
      shortcut: _shortcuts[FlintShortcut.toggleRight],
      icon: FlintGlyph.sidebarRight,
      keywords: 'inspector diff terminal 右侧 检查器 终端',
      onRun: () => _setRightOpen(!_rightOpen),
    ),
    QuickPaletteCommand(
      id: 'snapshots',
      label: '打开快照与回滚',
      shortcut: '',
      icon: FlintGlyph.archive,
      keywords: 'snapshots restore rollback 快照 恢复 备份 时间线',
      onRun: () => _setRightOpen(true, tab: snapshotTab),
    ),
  ];

  Future<List<SessionSearchHit>?> _searchSessions(
    String query,
    int? workspaceId,
    String? tag,
    bool pinnedOnly,
  ) async {
    final reply = await _exec(
      DesktopCommandSearchSessions(
        query: query,
        workspaceId: workspaceId,
        tag: tag,
        pinnedOnly: pinnedOnly,
        limit: 25,
      ),
    );
    if (reply is DesktopReplySearchIndexing) return null;
    if (reply is! DesktopReplySessionSearchResults) {
      throw const FormatException();
    }
    return reply.results;
  }

  void _openSearchHit(SessionSearchHit hit) {
    final existing = _metaFor(hit.sessionId);
    if (existing != null) {
      _selectSession(existing);
      return;
    }
    final fallback = ChatSession(
      sessionId: hit.sessionId,
      label: hit.title,
      after: WireU64('0'),
      workspaceId: hit.workspaceId,
      tags: hit.tags,
      pinned: hit.pinned,
      archived: hit.archived,
    );
    setState(() {
      if (hit.archived) {
        _archivedSessions = [fallback, ..._archivedSessions];
      } else {
        _sessions = [fallback, ..._sessions];
      }
    });
    _selectSession(fallback);
    unawaited(_reconnect(hit.sessionId));
  }

  void _appendDraftImages(List<PendingImage> added) {
    if (added.isEmpty || !mounted) return;
    final key = _selectedSessionId;
    final current = List<PendingImage>.of(_draftImages[key] ?? const []);
    final remaining = kMaxVisionImagesPerTurn - current.length;
    if (remaining <= 0) {
      setState(() => _sendError = '单轮最多携带 $kMaxVisionImagesPerTurn 张图片');
      return;
    }
    final accepted = added.take(remaining).toList();
    setState(() {
      _draftImages[key] = [...current, ...accepted];
      if (added.length > remaining) {
        _sendError = '已保留前 $kMaxVisionImagesPerTurn 张图片，超出部分已忽略';
      }
    });
  }

  void _removeImage(String imageId) {
    final key = _selectedSessionId;
    final current = _draftImages[key];
    if (current == null) return;
    final next = current.where((img) => img.id != imageId).toList();
    setState(() {
      if (next.isEmpty) {
        _draftImages.remove(key);
      } else {
        _draftImages[key] = next;
      }
    });
  }

  Future<List<PendingImage>> _loadImageFiles(
    List<String> paths, {
    bool Function()? stillCurrent,
  }) async {
    final loaded = <PendingImage>[];
    String? rejectReason;
    for (final raw in paths) {
      if (stillCurrent?.call() == false) return const [];
      final Uint8List bytes;
      try {
        final file = await File(raw).open();
        try {
          final len = await file.length();
          if (len > kMaxVisionImageBytes) {
            rejectReason = '单张图片不能超过 10 MiB';
            continue;
          }
          // Bound the read even if the file grows after the length check.
          bytes = await file.read(len + 1);
          if (bytes.length != len) {
            rejectReason = '图片文件已更改，请重新选择';
            continue;
          }
        } finally {
          await file.close();
        }
      } on FileSystemException {
        rejectReason = '无法读取图片文件';
        continue;
      }
      final mime = detectImageMime(bytes);
      if (mime == null) {
        rejectReason = '仅支持 PNG / JPEG / WebP 图片格式';
        continue;
      }
      final name = raw.split(RegExp(r'[/\\]')).last;
      loaded.add(
        PendingImage(
          id: 'img-${++_imageSeq}-${DateTime.now().microsecondsSinceEpoch.toRadixString(36)}',
          name: name,
          mimeType: mime,
          bytes: bytes,
        ),
      );
    }
    if ((loaded.isEmpty || stillCurrent != null) &&
        rejectReason != null &&
        mounted &&
        (stillCurrent?.call() ?? true)) {
      setState(() {
        if (stillCurrent != null) _clipboardError = rejectReason;
        _sendError = rejectReason;
      });
    }
    return loaded;
  }

  Future<void> _pickImages() async {
    if (_localInput || _selectionBlocked) return;
    final session = _selectedSessionId;
    final workspace = _activeWorkspace?.workspaceId;
    bool current() =>
        mounted &&
        session == _selectedSessionId &&
        workspace == _activeWorkspace?.workspaceId &&
        !_localInput &&
        !_selectionBlocked;
    try {
      final paths = await _windowChannel.invokeListMethod<String>('pickImages');
      if (!current() || paths == null || paths.isEmpty) return;
      final remaining =
          kMaxVisionImagesPerTurn - (_draftImages[session]?.length ?? 0);
      if (remaining <= 0) return;
      final images = await _loadImageFiles(
        paths.take(remaining).toList(),
        stillCurrent: current,
      );
      if (!current() || images.isEmpty) return;
      _appendDraftImages(images);
      if (paths.length > remaining) {
        _showNotice('每轮最多添加 $kMaxVisionImagesPerTurn 张图片，超出部分已忽略');
      }
    } on PlatformException {
      if (current()) _showNotice('无法选择图片，请重试或粘贴图片');
    } on MissingPluginException {
      if (current()) _showNotice('当前环境不支持选择图片，请粘贴图片');
    }
  }

  String? _clipboardError;

  Future<bool> _pasteClipboardImages() async {
    if (_localInput) return false;
    final session = _selectedSessionId;
    final workspace = _activeWorkspace?.workspaceId;
    // Switching away and back can restore the same session ID and selection
    // before the worker replies. Losing focus permanently cancels this paste.
    var cancelled = false;
    void trackFocus() {
      if (!_composerFocus.hasFocus) cancelled = true;
    }

    bool current() =>
        mounted &&
        !cancelled &&
        _composerFocus.hasFocus &&
        session == _selectedSessionId &&
        workspace == _activeWorkspace?.workspaceId &&
        !_localInput &&
        !isComposingText(_composerCtrl.value);

    bool reject(String message) {
      if (current()) {
        setState(() {
          _clipboardError = message;
          _sendError = message;
        });
      }
      return true;
    }

    _composerFocus.addListener(trackFocus);
    try {
      final result = await _windowChannel.invokeMethod<Object?>(
        'readClipboardImage',
      );
      if (!current()) return true;
      // A retry can clear its own warning without hiding a send failure.
      if (_clipboardError != null && _sendError == _clipboardError) {
        setState(() => _sendError = null);
      }
      _clipboardError = null;
      if (result == null) return false;
      if (result is! Map<Object?, Object?>) return reject('剪贴板图片格式无效');
      if (result.isEmpty) return false;
      final rawPaths = result['paths'];
      if (result['bytes'] == null &&
          rawPaths is List<Object?> &&
          rawPaths.isEmpty) {
        return false;
      }
      if (_activeController?.generating.value != null) {
        return reject(runningHint('添加图片'));
      }
      if (_selectionBlocked) return reject('请稍后再粘贴图片');
      final remaining =
          kMaxVisionImagesPerTurn - (_draftImages[session]?.length ?? 0);
      if (remaining <= 0) {
        return reject('单轮最多携带 $kMaxVisionImagesPerTurn 张图片');
      }
      if (result['bytes'] case final Uint8List bytes) {
        if (bytes.length > kMaxVisionImageBytes) {
          return reject('剪贴板图片超过 10 MiB 上限');
        }
        final mime = detectImageMime(bytes);
        if (mime == null) return reject('剪贴板图片格式无效');
        _appendDraftImages([
          PendingImage(
            id: 'img-${++_imageSeq}-${DateTime.now().microsecondsSinceEpoch.toRadixString(36)}',
            name: '剪贴板图片.png',
            mimeType: mime,
            bytes: bytes,
          ),
        ]);
      } else if (rawPaths is List<Object?>) {
        final paths = rawPaths
            .whereType<String>()
            .where((path) => path.isNotEmpty && !path.contains('\x00'))
            .take(remaining)
            .toList();
        if (paths.isEmpty) return reject('剪贴板图片路径无效');
        final items = await _loadImageFiles(paths, stillCurrent: current);
        if (!current() || items.isEmpty) return true;
        if (_selectionBlocked) return reject('请稍后再粘贴图片');
        _appendDraftImages(items);
        if (items.length == remaining &&
            (rawPaths.length > remaining || result['truncated'] == true)) {
          return reject('已保留前 $kMaxVisionImagesPerTurn 张图片，超出部分已忽略');
        }
      } else {
        return reject('剪贴板图片格式无效');
      }
      return true;
    } on MissingPluginException {
      return !current();
    } on PlatformException catch (error) {
      return reject(switch (error.code) {
        'clipboard_size' => '剪贴板图片超过 10 MiB 上限',
        'clipboard_pixels' => '剪贴板图片分辨率过高',
        'clipboard_invalid' => '剪贴板图片格式无效',
        'clipboard_busy' => '剪贴板正忙，请稍后重试',
        _ => '读取剪贴板图片失败，请重试',
      });
    } finally {
      _composerFocus.removeListener(trackFocus);
    }
  }
}

/// Gesture-locked 0ms horizontal resize handle with persistent `resizeColumn`
/// cursor and subtle active highlight.
class _ResizeHandle extends StatefulWidget {
  const _ResizeHandle({
    required this.onDelta,
    required this.onEnd,
    required this.onReset,
    required this.onStart,
  });

  final VoidCallback onReset;
  final VoidCallback onStart;

  final ValueChanged<double> onDelta;
  final VoidCallback onEnd;

  @override
  State<_ResizeHandle> createState() => _ResizeHandleState();
}

class _ResizeHandleState extends State<_ResizeHandle> {
  bool _hovered = false;
  bool _dragging = false;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final active = _hovered || _dragging;
    return MouseRegion(
      cursor: SystemMouseCursors.resizeColumn,
      onEnter: (_) => setState(() => _hovered = true),
      onExit: (_) => setState(() => _hovered = false),
      child: GestureDetector(
        behavior: HitTestBehavior.translucent,
        onDoubleTap: widget.onReset,
        onHorizontalDragStart: (_) {
          widget.onStart();
          setState(() => _dragging = true);
        },
        onHorizontalDragUpdate: (d) => widget.onDelta(d.delta.dx),
        onHorizontalDragEnd: (_) {
          setState(() => _dragging = false);
          widget.onEnd();
        },
        onHorizontalDragCancel: () {
          if (!_dragging) return;
          setState(() => _dragging = false);
          widget.onEnd();
        },
        child: SizedBox(
          width: 6,
          child: Center(
            child: AnimatedContainer(
              duration: FlintMotion.resolve(context, FlintMotion.fast),
              curve: FlintMotion.easeOut,
              width: 3,
              height: active ? 48 : 28,
              decoration: BoxDecoration(
                color: active ? p.muted : p.muted.withValues(alpha: 0),
                borderRadius: BorderRadius.circular(2),
              ),
            ),
          ),
        ),
      ),
    );
  }
}

/// Compact floating top-right orchestrated task progress card so users can
/// track live multi-step progress at a glance without scrolling up.
class _FloatingTaskCard extends StatefulWidget {
  const _FloatingTaskCard({required this.session, required this.onOpenPlan});

  final SessionController session;
  final VoidCallback onOpenPlan;

  @override
  State<_FloatingTaskCard> createState() => _FloatingTaskCardState();
}

class _FloatingTaskCardState extends State<_FloatingTaskCard> {
  bool _expanded = false;
  bool _hovered = false;
  TurnActivity? _dismissed;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return ListenableBuilder(
      listenable: Listenable.merge([
        widget.session,
        widget.session.reviewRevision,
      ]),
      builder: (context, _) {
        final live = widget.session.head;
        final steps = live?.steps.values.toList(growable: false) ?? const [];
        if (live == null || steps.isEmpty) return const SizedBox.shrink();

        final done = steps.where((s) => s.state == StepState.completed).length;
        final total = steps.length;
        final allDone = done == total;
        final hasFailure = steps.any((s) => s.state == StepState.failed);
        final active =
            !live.terminal &&
            (live.state == TaskState.running ||
                live.state == TaskState.planning ||
                live.state == TaskState.verifying);
        // Once all steps succeed and the turn finishes, clear the floating pill
        // so it never lingers over the conversation.
        if (live.terminal && allDone && !hasFailure) {
          return const SizedBox.shrink();
        }
        if (identical(_dismissed, live) && !active) {
          return const SizedBox.shrink();
        }

        final current = steps.firstWhere(
          (s) => s.state == StepState.running,
          orElse: () => steps.last,
        );
        final currentTitle = summarizePlanStep(current.description).title;

        return ConstrainedBox(
          constraints: BoxConstraints(maxWidth: _expanded ? 310 : 244),
          child: DecoratedBox(
            decoration: BoxDecoration(
              color: p.popover,
              border: p.hairline,
              borderRadius: BorderRadius.circular(12),
            ),
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                MouseRegion(
                  cursor: SystemMouseCursors.click,
                  onEnter: (_) => setState(() => _hovered = true),
                  onExit: (_) => setState(() => _hovered = false),
                  child: GestureDetector(
                    behavior: HitTestBehavior.opaque,
                    onTap: () => setState(() => _expanded = !_expanded),
                    child: Container(
                      padding: const EdgeInsets.symmetric(
                        horizontal: 11,
                        vertical: 8,
                      ),
                      decoration: BoxDecoration(
                        color: _hovered ? p.popoverHover : null,
                        borderRadius: BorderRadius.circular(12),
                      ),
                      child: Row(
                        spacing: 7,
                        children: [
                          if (active && !allDone)
                            FlintSpinner(
                              size: 13,
                              strokeWidth: 1.6,
                              color: p.fg,
                              dashed: true,
                            )
                          else
                            FlintIcon(
                              hasFailure
                                  ? FlintGlyph.close
                                  : allDone
                                  ? FlintGlyph.check
                                  : FlintGlyph.plan,
                              size: 13,
                              color: p.fg,
                            ),
                          Text(
                            '$done/$total',
                            style: FlintText.style(
                              size: 12,
                              weight: FontWeight.w600,
                              color: p.fg,
                              monospace: true,
                            ),
                          ),
                          Expanded(
                            child: Text(
                              currentTitle,
                              maxLines: 1,
                              overflow: TextOverflow.ellipsis,
                              style: FlintText.style(size: 12, color: p.muted),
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
                              size: 11,
                              color: p.muted,
                            ),
                          ),
                        ],
                      ),
                    ),
                  ),
                ),
                FlintAccordion(
                  expanded: _expanded,
                  child: Padding(
                    padding: const EdgeInsets.fromLTRB(11, 0, 11, 9),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.stretch,
                      spacing: 6,
                      children: [
                        ColoredBox(
                          color: p.divider,
                          child: const SizedBox(height: 1),
                        ),
                        for (final step in steps)
                          Row(
                            crossAxisAlignment: CrossAxisAlignment.center,
                            spacing: 7,
                            children: [
                              switch (step.state) {
                                StepState.running => FlintSpinner(
                                  size: 12,
                                  strokeWidth: 1.5,
                                  color: p.fg,
                                ),
                                StepState.completed => FlintIcon(
                                  FlintGlyph.check,
                                  size: 12,
                                  color: p.fg,
                                ),
                                StepState.failed => FlintIcon(
                                  FlintGlyph.close,
                                  size: 12,
                                  color: p.fg,
                                ),
                                StepState.pending ||
                                StepState.skipped => Container(
                                  width: 10,
                                  height: 10,
                                  margin: const EdgeInsets.all(1),
                                  decoration: BoxDecoration(
                                    color: p.hover,
                                    shape: BoxShape.circle,
                                  ),
                                ),
                              },
                              Expanded(
                                child: Text(
                                  summarizePlanStep(step.description).title,
                                  maxLines: 1,
                                  overflow: TextOverflow.ellipsis,
                                  style: FlintText.style(
                                    size: 12,
                                    weight: step.state == StepState.running
                                        ? FontWeight.w600
                                        : FontWeight.w400,
                                    color:
                                        step.state == StepState.failed ||
                                            step.state == StepState.running
                                        ? p.fg
                                        : p.muted,
                                    height: 1.35,
                                  ),
                                ),
                              ),
                            ],
                          ),
                        Row(
                          mainAxisAlignment: MainAxisAlignment.end,
                          spacing: 6,
                          children: [
                            if (!active)
                              FlintButton(
                                size: FlintButtonSize.compact,
                                label: '隐藏',
                                onPressed: () =>
                                    setState(() => _dismissed = live),
                              ),
                            FlintButton(
                              size: FlintButtonSize.compact,
                              label: '查看详情',
                              tonal: true,
                              onPressed: widget.onOpenPlan,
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
        );
      },
    );
  }
}
