import 'dart:async';
import 'dart:math' as math;

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../budget_monitor.dart';
import '../generated/protocol.dart';
import '../session_controller.dart';
import '../usage_summary.dart';
import 'budget_banner.dart';
import 'primitives.dart';
import 'prompt_snippets.dart';
import 'tokens.dart';

const int kMaxVisionImagesPerTurn = 4;
const int kMaxVisionImageBytes = 10 * 1024 * 1024;

final class PendingImage {
  const PendingImage({
    required this.id,
    required this.name,
    required this.mimeType,
    required this.bytes,
  });

  final String id;
  final String name;
  final String mimeType;
  final Uint8List bytes;
}

/// Compact removable quote or file-reference pill chip attached above the
/// composer input so the user can keep typing immediately without a wall of
/// raw markdown quote lines cluttering the text field.
final class PendingQuote {
  const PendingQuote({
    required this.id,
    required this.label,
    required this.text,
    this.isFile = false,
  });

  final String id;
  final String label;
  final String text;
  final bool isFile;
}

/// Validates PNG / JPEG / WebP magic bytes so unsupported files never enter
/// the upload pipeline.
String? detectImageMime(Uint8List bytes) {
  if (bytes.length >= 8 &&
      bytes[0] == 0x89 &&
      bytes[1] == 0x50 &&
      bytes[2] == 0x4E &&
      bytes[3] == 0x47 &&
      bytes[4] == 0x0D &&
      bytes[5] == 0x0A &&
      bytes[6] == 0x1A &&
      bytes[7] == 0x0A) {
    return 'image/png';
  }
  if (bytes.length >= 3 &&
      bytes[0] == 0xFF &&
      bytes[1] == 0xD8 &&
      bytes[2] == 0xFF) {
    return 'image/jpeg';
  }
  if (bytes.length >= 12 &&
      bytes[0] == 0x52 &&
      bytes[1] == 0x49 &&
      bytes[2] == 0x46 &&
      bytes[3] == 0x46 &&
      bytes[8] == 0x57 &&
      bytes[9] == 0x45 &&
      bytes[10] == 0x42 &&
      bytes[11] == 0x50) {
    return 'image/webp';
  }
  return null;
}

/// Floating borderless chat composer (`maxWidth: 780`, `18px` radius) with
/// Windows IME composition guard, standalone Orchestrator model entry,
/// content-fitted Effort picker, integrated borderless Usage popover, and
/// morphing Send / Stop button.
class FlintComposer extends StatefulWidget {
  const FlintComposer({
    super.key,
    required this.controller,
    required this.focusNode,
    required this.settings,
    this.budgetSummary,
    required this.workspaces,
    required this.selectedWorkspace,
    required this.branch,
    this.directWorkspace = false,
    required this.selectedModel,
    required this.useCli,
    required this.orchestrating,
    required this.syncing,
    required this.onResync,
    required this.canUseCli,
    required this.busy,
    required this.sending,
    required this.session,
    required this.onSend,
    required this.onStop,
    this.onApprovalKey,
    required this.onSelectModel,
    this.onSelectEffort,
    required this.onSelectCli,
    this.cliEngineId,
    this.onSelectEngine,
    required this.onToggleOrchestration,
    required this.onOpenSettings,
    this.onOpenRouting,
    this.onSelectWorkspace,
    this.onAddWorkspace,
    this.attachedImages = const [],
    this.onAddImage,
    this.onRemoveImage,
    this.onPasteImage,
    this.attachedQuotes = const [],
    this.onRemoveQuote,
    this.approvalMode = AgentMode.sandboxAuto,
    this.onSelectApprovalMode,
    this.promptTemplates = const [],
    this.snippetStore = const PromptSnippetStore(),
    this.activeFile,
  });

  final TextEditingController controller;
  final FocusNode focusNode;
  final bool Function(KeyEvent event)? onApprovalKey;
  final DesktopSettings settings;
  final BudgetSummary? budgetSummary;
  final List<Workspace> workspaces;
  final Workspace? selectedWorkspace;
  final String? branch;
  final bool directWorkspace;
  final ModelRef? selectedModel;
  final bool useCli;
  final bool orchestrating;
  final bool syncing;
  final VoidCallback? onResync;
  final bool canUseCli;
  final bool busy;
  final bool sending;
  final SessionController? session;
  final VoidCallback onSend;
  final VoidCallback? onStop;
  final ValueChanged<ModelRef> onSelectModel;
  final ValueChanged<ModelRef>? onSelectEffort;
  final VoidCallback onSelectCli;
  final String? cliEngineId;
  final ValueChanged<String>? onSelectEngine;
  final ValueChanged<bool> onToggleOrchestration;
  final VoidCallback onOpenSettings;
  final VoidCallback? onOpenRouting;
  final ValueChanged<Workspace?>? onSelectWorkspace;
  final VoidCallback? onAddWorkspace;
  final List<PendingImage> attachedImages;
  final VoidCallback? onAddImage;
  final ValueChanged<String>? onRemoveImage;

  /// True consumes the paste, including rejected images. False delegates text
  /// editing to Flutter so its selection and undo history stay intact.
  final Future<bool> Function()? onPasteImage;
  final List<PendingQuote> attachedQuotes;
  final ValueChanged<String>? onRemoveQuote;
  final AgentMode approvalMode;
  final ValueChanged<AgentMode>? onSelectApprovalMode;
  final List<PromptTemplate> promptTemplates;
  final PromptSnippetStore snippetStore;
  final String? activeFile;

  @override
  State<FlintComposer> createState() => _FlintComposerState();
}

class _PasteAction extends Action<PasteTextIntent> {
  _PasteAction(this.paste);

  final Future<void> Function(VoidCallback) paste;

  @override
  Object? invoke(PasteTextIntent intent) {
    // The overridable action clears this link as soon as invoke returns.
    final original = callingAction;
    unawaited(paste(() => original?.invoke(intent)));
    return null;
  }
}

class _FlintComposerState extends State<FlintComposer> {
  bool _focused = false;
  bool _pasting = false;
  bool _pickingSnippet = false;
  int _slashIndex = 0;
  bool _slashDismissed = false;
  String _lastText = '';
  bool get _running => widget.busy || widget.session?.generating.value != null;
  bool get _locked =>
      _running || _blocked || widget.session?.compacting == true;
  String? _lockReason(String action) {
    if (_running) return runningHint(action);
    if (widget.session?.compacting == true) return '正在压缩上下文，请稍候';
    if (widget.sending) return '正在发送消息，请稍候';
    if (widget.syncing) return '正在确认会话设置，请稍候';
    if (widget.onResync != null) return '请先重新同步引擎';
    return null;
  }

  bool get _compactBlocked =>
      _locked || widget.useCli || widget.session?.canCompact != true;
  String? get _compactReason =>
      _lockReason('压缩上下文') ??
      (widget.useCli || widget.session?.command == null ? '请先打开模型会话' : null);
  List<PendingQuote> _lastQuotes = const [];
  List<PendingImage> _lastImages = const [];
  late final _pasteAction = _PasteAction(_paste);
  final _editMenu = GlobalKey<_EditMenuState>();
  bool get _blocked =>
      widget.syncing || widget.sending || widget.onResync != null;

  @override
  void initState() {
    super.initState();
    _syncCachedAttachments();
    widget.controller.addListener(_resetSlash);
    widget.focusNode.addListener(_syncFocus);
  }

  void _syncCachedAttachments() {
    if (widget.attachedQuotes.isNotEmpty) {
      _lastQuotes = widget.attachedQuotes;
    }
    if (widget.attachedImages.isNotEmpty) {
      _lastImages = widget.attachedImages;
    }
  }

  @override
  void didUpdateWidget(FlintComposer oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.session != oldWidget.session ||
        !widget.settings.budget.sameAs(oldWidget.settings.budget)) {
      _draftBudgetDismissed = false;
    }
    if (oldWidget.controller != widget.controller) {
      oldWidget.controller.removeListener(_resetSlash);
      widget.controller.addListener(_resetSlash);
    }
    if (oldWidget.session != widget.session ||
        oldWidget.controller != widget.controller) {
      _slashIndex = 0;
      _slashDismissed = false;
    }
    _syncCachedAttachments();
    if (oldWidget.focusNode != widget.focusNode) {
      oldWidget.focusNode.removeListener(_syncFocus);
      widget.focusNode.addListener(_syncFocus);
    }
  }

  void _syncFocus() {
    final next = widget.focusNode.hasFocus;
    if (next != _focused && mounted) setState(() => _focused = next);
  }

  @override
  void dispose() {
    widget.controller.removeListener(_resetSlash);
    widget.focusNode.removeListener(_syncFocus);
    super.dispose();
  }

  Future<void> _paste(VoidCallback pasteText) async {
    final before = widget.controller.value;
    if (isComposingText(before)) return;
    final probe = widget.onPasteImage;
    if (widget.useCli || probe == null) {
      pasteText();
      return;
    }
    if (_pasting) return;
    _pasting = true;
    final session = widget.session;
    try {
      if (await probe()) return;
      if (mounted &&
          widget.session == session &&
          widget.focusNode.hasFocus &&
          widget.controller.value == before) {
        pasteText();
      }
    } finally {
      _pasting = false;
    }
  }

  Widget _contextMenu(BuildContext context, EditableTextState editor) {
    final platform = Theme.of(context).platform;
    if (platform != TargetPlatform.windows &&
        platform != TargetPlatform.macOS &&
        platform != TargetPlatform.linux) {
      return AdaptiveTextSelectionToolbar.editableText(
        editableTextState: editor,
      );
    }
    final items = [...editor.contextMenuButtonItems];
    if (platform == TargetPlatform.windows &&
        !widget.useCli &&
        widget.onPasteImage != null) {
      // Flutter checks for strings only, so a screenshot can have no Paste item.
      final index = items.indexWhere(
        (i) => i.type == ContextMenuButtonType.paste,
      );
      final paste = ContextMenuButtonItem(
        type: ContextMenuButtonType.paste,
        onPressed: () {
          editor.hideToolbar();
          unawaited(
            _paste(() {
              if (editor.mounted) {
                editor.pasteText(SelectionChangedCause.toolbar);
              }
            }),
          );
        },
      );
      if (index == -1) {
        items.add(paste);
      } else {
        items[index] = paste;
      }
    }
    return _EditMenu(key: _editMenu, editor: editor, items: items);
  }

  void _send() {
    if (_locked) return;
    if (widget.controller.text.trim() != '/compact') {
      widget.onSend();
      return;
    }
    _compact();
  }

  void _compact() {
    if (_compactBlocked || isComposingText(widget.controller.value)) return;
    final session = widget.session!;
    widget.controller.clear();
    unawaited(session.compactContext());
    widget.focusNode.requestFocus();
  }

  Future<void> _insertSnippet() async {
    final controller = widget.controller;
    final before = controller.value;
    if (isComposingText(before)) return;
    final session = widget.session;
    final range = before.selection.isValid
        ? before.selection
        : TextSelection.collapsed(offset: before.text.length);
    if (_pickingSnippet) return;
    _pickingSnippet = true;
    final String? text;
    try {
      text = await pickPromptSnippet(
        context,
        store: widget.snippetStore,
        selection: range.textInside(before.text),
        file: widget.activeFile,
      );
    } finally {
      _pickingSnippet = false;
    }
    if (!mounted ||
        widget.controller != controller ||
        widget.session != session ||
        controller.text != before.text ||
        isComposingText(controller.value)) {
      return;
    }
    if (text != null && text.isNotEmpty) {
      // Preserve EditableText's undo history and replace even a reversed selection
      // in one update, without a transient empty value or clipboard write.
      controller.value = before
          .replaced(range, text)
          .copyWith(
            selection: TextSelection.collapsed(
              offset: range.start + text.length,
            ),
            composing: TextRange.empty,
          );
    }
    widget.focusNode.requestFocus();
  }

  void _resetSlash() {
    final text = widget.controller.text;
    if (text == _lastText) return;
    _lastText = text;
    _slashIndex = 0;
    _slashDismissed = false;
  }

  // The built-in command has no prompt body. Both key and pointer dispatch
  // use the same filtered order, including the six-row menu limit.
  List<PromptTemplate?> _slashOptions() {
    final raw = widget.controller.text;
    if (_slashDismissed ||
        !raw.startsWith('/') ||
        raw.contains(RegExp(r'\s'))) {
      return const [];
    }
    final query = raw.substring(1).toLowerCase();
    return [
      if ('compact'.startsWith(query)) null,
      for (final template in widget.promptTemplates)
        if (template.name.toLowerCase() != 'compact' &&
            template.name.toLowerCase().contains(query))
          template,
    ].take(6).toList();
  }

  void _selectSlash(PromptTemplate? template, {bool complete = false}) {
    if (isComposingText(widget.controller.value)) return;
    if (template == null && _locked) return;
    if (template == null && !complete) return _compact();
    final content = template?.content ?? '/compact';
    widget.controller.value = TextEditingValue(
      text: content,
      selection: TextSelection.collapsed(offset: content.length),
    );
    widget.focusNode.requestFocus();
  }

  KeyEventResult _handleKey(FocusNode _, KeyEvent event) {
    if (event is KeyUpEvent || event.synthesized) return KeyEventResult.ignored;
    if (isComposingText(widget.controller.value)) {
      return KeyEventResult.skipRemainingHandlers;
    }
    final menu = _editMenu.currentState;
    if (menu != null) return menu.handleKey(event);
    if (FlintMenuFocus.blocksKey(context, event)) return KeyEventResult.handled;
    final hw = HardwareKeyboard.instance;
    if (hw.isShiftPressed ||
        hw.isAltPressed ||
        hw.isControlPressed ||
        hw.isMetaPressed) {
      return KeyEventResult.ignored;
    }
    final key = event.logicalKey;
    final enter =
        key == LogicalKeyboardKey.enter ||
        key == LogicalKeyboardKey.numpadEnter;
    final options = _slashOptions();
    if (options.isNotEmpty) {
      if (key == LogicalKeyboardKey.escape) {
        setState(() => _slashDismissed = true);
      } else if (key == LogicalKeyboardKey.arrowUp ||
          key == LogicalKeyboardKey.arrowDown) {
        final step = key == LogicalKeyboardKey.arrowUp ? -1 : 1;
        setState(() => _slashIndex = (_slashIndex + step) % options.length);
      } else if (enter || key == LogicalKeyboardKey.tab) {
        if (event is KeyDownEvent) {
          _selectSlash(options[_slashIndex % options.length], complete: !enter);
        }
      } else {
        return KeyEventResult.ignored;
      }
      return KeyEventResult.handled;
    }
    // The shell normally returns focus here. Only an empty editor may
    // delegate these keys, after IME, context menu and slash navigation.
    if (widget.controller.text.isEmpty &&
        widget.attachedImages.isEmpty &&
        widget.attachedQuotes.isEmpty &&
        widget.onApprovalKey?.call(event) == true) {
      return KeyEventResult.handled;
    }
    if (!enter) return KeyEventResult.ignored;
    if (event is KeyDownEvent &&
        !_locked &&
        widget.controller.text.trim().isNotEmpty) {
      _send();
    }
    return KeyEventResult.handled;
  }

  Widget _slashMenu(FlintPalette p) => ListenableBuilder(
    listenable: Listenable.merge([
      widget.controller,
      widget.session?.compactionFeedback,
      widget.session?.generating,
    ]),
    builder: (context, _) {
      final options = _slashOptions();
      final composing = isComposingText(widget.controller.value);
      return FlintAccordion(
        expanded: options.isNotEmpty,
        child: Align(
          alignment: Alignment.centerLeft,
          child: ConstrainedBox(
            constraints: BoxConstraints(
              maxWidth: FlintButtonSize.standard.maxWidth + 12,
            ),
            child: Container(
              margin: const EdgeInsets.only(bottom: 4),
              padding: const EdgeInsets.all(6),
              decoration: BoxDecoration(
                color: p.popover,
                border: p.hairline,
                borderRadius: BorderRadius.circular(14),
              ),
              child: Column(
                mainAxisSize: MainAxisSize.min,
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  for (final (i, template) in options.indexed)
                    FlintButton(
                      key: ValueKey(
                        template == null
                            ? 'slash-compact'
                            : 'slash-tpl-${template.name}',
                      ),
                      label: template != null
                          ? '/${template.name}'
                          : widget.useCli || widget.session?.command == null
                          ? '/compact  请先打开模型会话'
                          : '/compact  压缩上下文',
                      selected: !composing && i == _slashIndex % options.length,
                      expand: true,
                      alignment: Alignment.centerLeft,
                      disabledTooltip: composing
                          ? '请先完成文字输入'
                          : template == null
                          ? _compactReason
                          : null,
                      showLockBadge: template == null && _running,
                      onPressed:
                          composing || (template == null && _compactBlocked)
                          ? null
                          : () => _selectSlash(template),
                    ),
                ],
              ),
            ),
          ),
        ),
      );
    },
  );

  bool _draftBudgetDismissed = false;

  FlintBudgetAlert? get _draftBudgetAlert {
    if (widget.session != null ||
        widget.useCli ||
        _draftBudgetDismissed ||
        widget.settings.budget.dailyBudgetUsdMicros == null) {
      return null;
    }
    final alert = evaluateBudgetAlert(
      budget: widget.settings.budget,
      summary: widget.budgetSummary,
    );
    return alert.severity == FlintBudgetSeverity.none ? null : alert;
  }

  Widget _budgetSlot(SessionController session, FlintUsageButton usage) {
    return ListenableBuilder(
      listenable: session.meterRevision,
      builder: (context, _) {
        final primary = usage._meter;
        final secondary = usage._secondaryMeter;
        final executorHigher =
            secondary != null && (secondary.ratio ?? 0) > (primary.ratio ?? 0);
        final alert = session.budgetAlert(
          executorHigher ? secondary : primary,
          budget: widget.settings.budget,
          summary: widget.budgetSummary,
          contextRole: secondary == null
              ? null
              : executorHigher
              ? '执行模型'
              : '规划模型',
        );
        return AnimatedSize(
          alignment: Alignment.bottomCenter,
          duration: MediaQuery.disableAnimationsOf(context)
              ? Duration.zero
              : FlintMotion.fast,
          child: alert == null
              ? const SizedBox.shrink()
              : FlintBudgetBanner(
                  alert: alert,
                  onDismiss: session.dismissBudgetAlert,
                  onCompact: _compactBlocked ? null : session.compactContext,
                  compactDisabledTooltip: _compactReason,
                ),
        );
      },
    );
  }

  @override
  Widget build(BuildContext context) => ListenableBuilder(
    listenable: Listenable.merge([
      widget.session?.generating,
      widget.session?.compactionFeedback,
    ]),
    builder: (context, _) => _buildComposer(context),
  );

  Widget _buildComposer(BuildContext context) {
    final p = FlintPalette.of(context);
    final models = widget.settings.availableModels.toList();
    final routing = widget.settings.routing;
    final activePlanner = widget.settings.resolveModel(routing.planner);
    final plannerName = widget.settings.plannerName;
    final executor = widget.selectedModel ?? routing.executor;
    final currentConfig = widget.settings.resolveModel(executor);
    final localExecutor = widget.settings.resolveCli(routing.executorCli);
    final executorName = localExecutor?.name ?? currentConfig?.displayName;
    final executorLabel = executorName ?? '未选执行模型';
    final crossEngine = routing.plannerCli != null || localExecutor != null;
    final hasPlannerOption = plannerName != null || models.isNotEmpty;

    final profiles = widget.settings.cliEngines.where((p) => p.enabled);
    final activeEngine = profiles
        .where((p) => p.id == widget.cliEngineId)
        .firstOrNull;
    final headings = <int, String>{};
    final options = <String>[];
    final actions = <VoidCallback>[];
    var selectedIdx = -1;

    final canDelegate =
        widget.selectedWorkspace != null &&
        widget.approvalMode != AgentMode.ask;
    if (hasPlannerOption) {
      final idx = options.length;
      options.add(
        crossEngine && plannerName != null
            ? (canDelegate || executorName != null)
                  ? '编排 · $plannerName → $executorLabel'
                  : '编排 · $plannerName'
            : '双模型编排',
      );
      actions.add(
        plannerName == null
            ? widget.onOpenRouting ?? widget.onOpenSettings
            : () => widget.onToggleOrchestration(true),
      );
      if (widget.orchestrating && !widget.useCli) selectedIdx = idx;
    }

    if (models.isNotEmpty) {
      headings[options.length] = profiles.isEmpty ? '单独模型' : 'API 模型';
    }
    for (final m in models) {
      final idx = options.length;
      options.add(widget.settings.displayModel(m));
      actions.add(
        () => widget.onSelectModel(
          m.matchesRef(widget.selectedModel)
              ? widget.selectedModel!
              : m.modelRef,
        ),
      );
      if (!widget.useCli &&
          !widget.orchestrating &&
          m.matchesRef(widget.selectedModel)) {
        selectedIdx = idx;
      }
    }

    if (profiles.isNotEmpty && widget.onSelectEngine != null) {
      if (hasPlannerOption) headings[0] = '编排';
      headings[options.length] = '本地订阅 CLI';
      for (final profile in profiles) {
        if (widget.useCli && profile.id == widget.cliEngineId) {
          selectedIdx = options.length;
        }
        options.add(profile.name);
        actions.add(() => widget.onSelectEngine!(profile.id));
      }
    }
    if (widget.canUseCli) {
      headings[options.length] = profiles.isNotEmpty ? '工作区程序' : '其他';
      final idx = options.length;
      options.add('只读 CLI · 每轮审批');
      actions.add(widget.onSelectCli);
      if (widget.useCli && widget.cliEngineId == null) selectedIdx = idx;
    }

    final showPlanner =
        widget.orchestrating && !widget.useCli && plannerName != null;
    final showExecutor = showPlanner && (canDelegate || executorName != null);
    final modelLabel = widget.syncing
        ? '正在确认引擎…'
        : widget.useCli
        ? activeEngine?.name ??
              (widget.cliEngineId == null ? '只读 CLI' : '引擎不可用')
        : showPlanner
        ? '编排 · $plannerName'
        : currentConfig != null
        ? currentConfig.displayName
        : models.isEmpty
        ? profiles.isEmpty
              ? '配置模型'
              : '选择引擎'
        : '选择模型';

    final showEffort =
        !widget.useCli &&
        !(widget.orchestrating && localExecutor != null) &&
        widget.selectedModel != null &&
        currentConfig?.supportsReasoning != false;

    final usage = FlintUsageButton(
      key: ObjectKey(widget.session),
      compression: widget.settings.compression,
      session: widget.session,
      compactBlocked: _locked,
      compactDisabledTooltip: _compactReason,
      useCli: widget.useCli,
      cliEngineId: widget.cliEngineId,
      role: widget.orchestrating ? ModelRole.planner : ModelRole.executor,
      primaryLabel: widget.useCli
          ? modelLabel
          : widget.orchestrating
          ? plannerName
          : currentConfig?.displayName,
      model: widget.orchestrating ? routing.planner : executor,
      configuredLimit: widget.orchestrating
          ? activePlanner?.contextLimit
          : currentConfig?.contextLimit,
      secondaryModel: widget.orchestrating && localExecutor == null
          ? executor
          : null,
      secondaryLabel: widget.orchestrating ? executorName : null,
      secondaryConfiguredLimit: widget.orchestrating && localExecutor == null
          ? currentConfig?.contextLimit
          : null,
    );

    final showWorkspaceStrip =
        widget.onSelectWorkspace != null || widget.selectedWorkspace != null;
    final approvalLabel = switch (widget.approvalMode) {
      AgentMode.ask => '只读问答',
      AgentMode.plan => '计划审批',
      AgentMode.sandboxAuto => '受控审批',
      AgentMode.fullAuto => '自主执行',
    };
    final canChangeMode =
        !_locked &&
        (widget.approvalMode == AgentMode.sandboxAuto ||
            widget.approvalMode == AgentMode.fullAuto);

    return Center(
      child: ConstrainedBox(
        constraints: FlintColumn.constraints,
        child: RepaintBoundary(
          child: Padding(
            padding: const EdgeInsets.fromLTRB(
              FlintColumn.inset,
              0,
              FlintColumn.inset,
              22,
            ),
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 8,
              children: [
                if (showWorkspaceStrip) _buildWorkspaceStrip(p),
                if (widget.session case final session? when !widget.useCli)
                  _budgetSlot(session, usage),
                if (_draftBudgetAlert case final alert?)
                  FlintBudgetBanner(
                    alert: alert,
                    onDismiss: () =>
                        setState(() => _draftBudgetDismissed = true),
                  ),
                _slashMenu(p),
                AnimatedContainer(
                  key: const ValueKey('composer-card'),
                  duration: FlintMotion.resolve(context, FlintMotion.fast),
                  curve: FlintMotion.easeOut,
                  decoration: BoxDecoration(
                    color: _focused ? p.popover : p.sidebar,
                    border: p.hairline,
                    borderRadius: BorderRadius.circular(14),
                  ),
                  padding: const EdgeInsets.fromLTRB(10, 14, 10, 10),
                  child: Column(
                    mainAxisSize: MainAxisSize.min,
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: [
                      FlintAccordion(
                        expanded: widget.attachedQuotes.isNotEmpty,
                        child: Padding(
                          padding: const EdgeInsets.only(bottom: 8),
                          child: Wrap(
                            spacing: 6,
                            runSpacing: 6,
                            children: [
                              for (final q
                                  in widget.attachedQuotes.isNotEmpty
                                      ? widget.attachedQuotes
                                      : _lastQuotes)
                                _QuotePillChip(
                                  key: ValueKey('quote-chip-${q.id}'),
                                  quote: q,
                                  onRemove: widget.onRemoveQuote == null
                                      ? null
                                      : () => widget.onRemoveQuote!(q.id),
                                ),
                            ],
                          ),
                        ),
                      ),
                      FlintAccordion(
                        expanded: widget.attachedImages.isNotEmpty,
                        child: Padding(
                          padding: const EdgeInsets.fromLTRB(0, 6, 6, 8),
                          child: Wrap(
                            spacing: 8,
                            runSpacing: 8,
                            children: [
                              for (final img
                                  in widget.attachedImages.isNotEmpty
                                      ? widget.attachedImages
                                      : _lastImages)
                                _ImageThumbChip(
                                  key: ValueKey('img-thumb-${img.id}'),
                                  image: img,
                                  onPreview: () =>
                                      _showImagePreview(context, img),
                                  onRemove: widget.onRemoveImage == null
                                      ? null
                                      : () => widget.onRemoveImage!(img.id),
                                ),
                            ],
                          ),
                        ),
                      ),
                      Focus(
                        canRequestFocus: false,
                        onKeyEvent: _handleKey,
                        child: ConstrainedBox(
                          constraints: const BoxConstraints(maxHeight: 220),
                          child: Actions(
                            actions: {PasteTextIntent: _pasteAction},
                            child: TextField(
                              controller: widget.controller,
                              focusNode: widget.focusNode,
                              contextMenuBuilder: _contextMenu,
                              minLines: 1,
                              maxLines: 8,
                              cursorWidth: 1.6,
                              cursorRadius: const Radius.circular(1),
                              cursorColor: p.fg,
                              style: FlintText.body.copyWith(
                                color: p.fg,
                                fontSize: 15,
                                height: 1.55,
                              ),
                              decoration: InputDecoration(
                                isDense: true,
                                border: InputBorder.none,
                                hintText: _running
                                    ? '正在执行中… 点击右侧停止，或等待本轮完成'
                                    : '描述任务或提出问题',
                                hintStyle: FlintText.body.copyWith(
                                  color: p.muted,
                                  fontSize: 15,
                                  height: 1.55,
                                ),
                                contentPadding: const EdgeInsets.fromLTRB(
                                  6,
                                  2,
                                  6,
                                  4,
                                ),
                              ),
                            ),
                          ),
                        ),
                      ),
                      const SizedBox(height: 16),
                      _ComposerToolbar(
                        attachments: [
                          if (!widget.useCli && widget.onAddImage != null)
                            FlintButton(
                              size: FlintButtonSize.toolbar,
                              key: const ValueKey('composer-add-image'),
                              icon: FlintGlyph.image,
                              tooltip: '添加图片',
                              disabledTooltip:
                                  _lockReason('添加图片') ??
                                  '每轮最多添加 $kMaxVisionImagesPerTurn 张图片',
                              onPressed:
                                  _locked ||
                                      widget.attachedImages.length >=
                                          kMaxVisionImagesPerTurn
                                  ? null
                                  : widget.onAddImage,
                            ),
                          FlintButton(
                            key: const ValueKey('composer-snippets'),
                            size: FlintButtonSize.toolbar,
                            icon: FlintGlyph.quote,
                            tooltip: '插入提示模板',
                            onPressed: _insertSnippet,
                          ),
                        ],
                        controls: [
                          if (widget.onResync != null && !widget.syncing)
                            FlintButton(
                              size: FlintButtonSize.toolbar,
                              label: '重新同步引擎',
                              onPressed: widget.onResync,
                            )
                          else if (options.isEmpty)
                            FlintButton(
                              size: FlintButtonSize.toolbar,
                              label: '配置模型',
                              icon: FlintGlyph.spark,
                              disabledTooltip: _lockReason('配置模型'),
                              showLockBadge: _running,
                              onPressed: _locked ? null : widget.onOpenSettings,
                            )
                          else
                            LayoutBuilder(
                              builder: (context, bounds) {
                                // Allow for the executor badge and the usage meter
                                // before wrapping onto a second toolbar row.
                                final cap = switch ((
                                  showExecutor,
                                  showEffort,
                                )) {
                                  (true, _) when bounds.maxWidth < 480 => 144.0,
                                  (true, true) => 172.0,
                                  (true, false) => 206.0,
                                  (false, true) when bounds.maxWidth < 610 =>
                                    146.0,
                                  _ => 184.0,
                                };
                                return ConstrainedBox(
                                  constraints: BoxConstraints(maxWidth: cap),
                                  child: FlintPopoverMenu(
                                    key: const ValueKey('composer-model'),
                                    label: modelLabel,
                                    sectionLabels: headings,
                                    subtitles: {
                                      if (hasPlannerOption &&
                                          (!crossEngine || plannerName == null))
                                        0: plannerName == null
                                            ? '前往设置选择规划模型'
                                            : '$plannerName → $executorLabel',
                                    },
                                    disabledTooltip: _lockReason('切换模型'),
                                    showLockBadge: _running,
                                    icon: widget.orchestrating
                                        ? FlintGlyph.spark
                                        : widget.useCli
                                        ? FlintGlyph.terminal
                                        : null,
                                    options: options,
                                    index: selectedIdx,
                                    above: true,
                                    compact: true,
                                    footer: (
                                      label: '管理模型与厂商…',
                                      icon: FlintGlyph.settings,
                                      action: widget.onOpenSettings,
                                    ),
                                    onSelected: _locked
                                        ? null
                                        : (i) {
                                            if (i >= 0 && i < actions.length) {
                                              actions[i]();
                                            }
                                          },
                                  ),
                                );
                              },
                            ),
                          if (widget.useCli && activeEngine != null)
                            Text(
                              '本地 CLI · 每次审批',
                              style: FlintText.style(size: 12, color: p.muted),
                            ),
                          if (showExecutor)
                            ConstrainedBox(
                              constraints: const BoxConstraints(maxWidth: 112),
                              child: FlintButton(
                                size: FlintButtonSize.toolbar,
                                key: const ValueKey(
                                  'orchestrator-executor-badge',
                                ),
                                label: '→ $executorLabel',
                                tooltip: canDelegate
                                    ? '规划：$plannerName → 执行：$executorLabel（点击调整路由）'
                                    : '当前仅由 $plannerName 回答。绑定工作区并退出只读问答后可派发子任务。',
                                disabledTooltip: _lockReason('调整模型路由'),
                                onPressed: _locked
                                    ? null
                                    : widget.onOpenRouting ??
                                          widget.onOpenSettings,
                              ),
                            ),
                          if (showEffort)
                            FlintFadeIn(
                              offsetY: 0,
                              child: EffortPicker(
                                model: widget.selectedModel!,
                                above: true,
                                disabledTooltip: _lockReason('调整思考强度'),
                                onChanged: _locked
                                    ? null
                                    : widget.onSelectEffort ??
                                          widget.onSelectModel,
                              ),
                            ),
                          if (!widget.useCli &&
                              widget.selectedWorkspace != null &&
                              widget.onSelectApprovalMode != null)
                            KeyedSubtree(
                              key: ValueKey(
                                widget.session?.feed.cursor.sessionId,
                              ),
                              child: FlintPopoverMenu(
                                key: const ValueKey('approval-mode-picker'),
                                label: approvalLabel,
                                disabledTooltip:
                                    _lockReason('切换协作模式') ?? '当前会话不支持切换协作模式',
                                icon: widget.approvalMode == AgentMode.fullAuto
                                    ? FlintGlyph.bolt
                                    : FlintGlyph.shield,
                                options: const [
                                  '受控审批 · 敏感操作需确认',
                                  '自主执行 · 工作区内自动运行',
                                ],
                                index: widget.approvalMode == AgentMode.fullAuto
                                    ? 1
                                    : 0,
                                above: true,
                                compact: true,
                                onSelected: !canChangeMode
                                    ? null
                                    : (i) => widget.onSelectApprovalMode!(
                                        i == 1
                                            ? AgentMode.fullAuto
                                            : AgentMode.sandboxAuto,
                                      ),
                              ),
                            ),
                        ],
                        usage: showExecutor
                            ? ConstrainedBox(
                                constraints: const BoxConstraints(
                                  maxWidth: 106,
                                ),
                                child: usage,
                              )
                            : usage,
                        send: ListenableBuilder(
                          listenable: Listenable.merge([
                            widget.controller,
                            widget.session?.compactionFeedback,
                          ]),
                          builder: (context, _) {
                            final value = widget.controller.value;
                            final canSend =
                                !_blocked &&
                                widget.session?.compacting != true &&
                                !isComposingText(value) &&
                                value.text.trim().isNotEmpty;
                            final running = _running;
                            return FlintButton(
                              key: const ValueKey('composer-send'),
                              icon: running
                                  ? FlintGlyph.stop
                                  : FlintGlyph.arrowUp,
                              tooltip: running ? '停止任务' : '发送 (Enter)',
                              disabledTooltip: running
                                  ? null
                                  : _lockReason('发送消息'),
                              primary: running || canSend,
                              tonal: !running && !canSend,
                              size: FlintButtonSize.standard,
                              onPressed: running
                                  ? widget.onStop
                                  : (canSend ? _send : null),
                            );
                          },
                        ),
                      ),
                    ],
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }

  Widget _buildWorkspaceStrip(FlintPalette p) {
    final ws = widget.selectedWorkspace;
    final canSwitch = widget.onSelectWorkspace != null;
    final labels = [
      '仅对话（无工作区）',
      for (final w in widget.workspaces) w.displayName,
    ];
    final currentIdx = ws == null
        ? 0
        : widget.workspaces.indexWhere((w) => w.workspaceId == ws.workspaceId) +
              1;

    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 6),
      child: Row(
        spacing: 8,
        children: [
          if (canSwitch)
            Flexible(
              child: ConstrainedBox(
                constraints: const BoxConstraints(maxWidth: 240),
                child: FlintPopoverMenu(
                  label: ws?.displayName ?? '仅对话',
                  icon: FlintGlyph.folder,
                  options: labels,
                  index: currentIdx,
                  above: true,
                  compact: true,
                  disabledTooltip: _lockReason('切换工作区'),
                  footer: widget.onAddWorkspace == null
                      ? null
                      : (
                          label: '添加本地项目…',
                          icon: FlintGlyph.plus,
                          action: widget.onAddWorkspace!,
                        ),
                  onSelected: _locked
                      ? null
                      : (i) {
                          if (i == 0) {
                            widget.onSelectWorkspace!(null);
                          } else if (i - 1 < widget.workspaces.length) {
                            widget.onSelectWorkspace!(widget.workspaces[i - 1]);
                          }
                        },
                ),
              ),
            )
          else if (ws != null)
            Flexible(
              child: Row(
                mainAxisSize: MainAxisSize.min,
                spacing: 5,
                children: [
                  FlintIcon(FlintGlyph.folder, size: 13, color: p.muted),
                  Flexible(
                    child: Text(
                      ws.displayName,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: FlintText.style(size: 12, color: p.muted),
                    ),
                  ),
                ],
              ),
            ),
          if (widget.branch case final b? when b.isNotEmpty)
            Flexible(
              child: Tooltip(
                message: b,
                child: Row(
                  mainAxisSize: MainAxisSize.min,
                  spacing: 4,
                  children: [
                    FlintIcon(FlintGlyph.branch, size: 12, color: p.muted),
                    Flexible(
                      child: Text(
                        b,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: FlintText.style(
                          size: 12,
                          color: p.muted,
                          monospace: true,
                        ),
                      ),
                    ),
                  ],
                ),
              ),
            )
          else if (widget.directWorkspace)
            Container(
              padding: const EdgeInsets.symmetric(horizontal: 7, vertical: 2),
              decoration: BoxDecoration(
                color: p.surface,
                borderRadius: BorderRadius.circular(6),
              ),
              child: Text(
                '未隔离 · 直接修改',
                style: FlintText.style(size: 11, color: p.muted),
              ),
            ),
        ],
      ),
    );
  }
}

// Moving focus to the overlay would dismiss EditableText's toolbar and
// collapse its selection. Route navigation from the focused field instead.
class _EditMenu extends StatefulWidget {
  const _EditMenu({super.key, required this.editor, required this.items});

  final EditableTextState editor;
  final List<ContextMenuButtonItem> items;

  @override
  State<_EditMenu> createState() => _EditMenuState();
}

class _EditMenuState extends State<_EditMenu> {
  static const _keys = {
    ContextMenuButtonType.copy: LogicalKeyboardKey.keyC,
    ContextMenuButtonType.cut: LogicalKeyboardKey.keyX,
    ContextMenuButtonType.paste: LogicalKeyboardKey.keyV,
    ContextMenuButtonType.selectAll: LogicalKeyboardKey.keyA,
  };
  int? _index;

  KeyEventResult handleKey(KeyEvent event) {
    final key = event.logicalKey;
    final items = widget.items;
    if (key == LogicalKeyboardKey.escape) {
      widget.editor.hideToolbar();
    } else if (key == LogicalKeyboardKey.enter ||
        key == LogicalKeyboardKey.numpadEnter) {
      if (event is KeyDownEvent) {
        final index = _index;
        if (index == null || index >= items.length) {
          widget.editor.hideToolbar();
        } else {
          items[index].onPressed?.call();
        }
      }
    } else if (items.isNotEmpty &&
        (key == LogicalKeyboardKey.arrowDown ||
            key == LogicalKeyboardKey.arrowUp)) {
      final down = key == LogicalKeyboardKey.arrowDown;
      setState(() {
        _index = ((_index ?? (down ? -1 : 0)) + (down ? 1 : -1)) % items.length;
      });
    } else {
      // Let the field perform keyboard edits, including the image paste action.
      if (_keys.containsValue(key) &&
          (HardwareKeyboard.instance.isControlPressed ||
              HardwareKeyboard.instance.isMetaPressed)) {
        widget.editor.hideToolbar();
      }
      return KeyEventResult.ignored;
    }
    return KeyEventResult.handled;
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final prefix = Theme.of(context).platform == TargetPlatform.macOS
        ? '⌘'
        : 'Ctrl+';
    return AdaptiveTextSelectionToolbar(
      anchors: widget.editor.contextMenuAnchors,
      children: [
        for (final (i, item) in widget.items.indexed)
          ColoredBox(
            color: i == _index ? p.popoverActive : Colors.transparent,
            child: DesktopTextSelectionToolbarButton(
              onPressed: item.onPressed,
              child: Row(
                spacing: 16,
                children: [
                  Expanded(
                    child: Text(
                      AdaptiveTextSelectionToolbar.getButtonLabel(
                        context,
                        item,
                      ),
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                    ),
                  ),
                  if (_keys[item.type] case final key?)
                    Text(
                      '$prefix${key.keyLabel}',
                      style: FlintText.style(size: 12, color: p.muted),
                    ),
                ],
              ),
            ),
          ),
      ],
    );
  }
}

/// Keep the meter by Send on wide desktops. With the inspector open,
/// share the full row with the model pair and wrap the meter with the tools.
class _ComposerToolbar extends StatelessWidget {
  const _ComposerToolbar({
    required this.attachments,
    required this.controls,
    required this.usage,
    required this.send,
  });

  final List<Widget> attachments;
  final List<Widget> controls;
  final Widget usage;
  final Widget send;

  @override
  Widget build(BuildContext context) => LayoutBuilder(
    builder: (context, bounds) {
      final wrapTools = bounds.maxWidth < 710;
      const inset = EdgeInsets.symmetric(vertical: 2);
      return Row(
        spacing: FlintButtonSize.actionGap,
        crossAxisAlignment: CrossAxisAlignment.end,
        children: [
          Expanded(
            child: Padding(
              padding: inset,
              child: Wrap(
                spacing: FlintButtonSize.toolbarGap,
                runSpacing: FlintButtonSize.toolbarGap,
                crossAxisAlignment: WrapCrossAlignment.center,
                children: [
                  ...controls,
                  if (wrapTools) ...[...attachments, usage],
                ],
              ),
            ),
          ),
          if (!wrapTools)
            Padding(
              padding: inset,
              child: Row(
                mainAxisSize: MainAxisSize.min,
                spacing: FlintButtonSize.toolbarGap,
                children: [...attachments, usage],
              ),
            ),
          send,
        ],
      );
    },
  );
}

/// Context usage and cost popover anchored to the composer toolbar.
class FlintUsageButton extends StatefulWidget {
  const FlintUsageButton({
    super.key,
    required this.session,
    this.compactBlocked = false,
    this.compactDisabledTooltip,
    this.compression = const CompressionConfig(),
    this.useCli = false,
    this.cliEngineId,
    this.model,
    this.role = ModelRole.executor,
    this.primaryLabel,
    this.configuredLimit,
    this.secondaryModel,
    this.secondaryRole = ModelRole.executor,
    this.secondaryLabel,
    this.secondaryConfiguredLimit,
  });

  final SessionController? session;
  final bool compactBlocked;
  final String? compactDisabledTooltip;
  final CompressionConfig compression;
  final bool useCli;
  final String? cliEngineId;
  final ModelRef? model;
  final ModelRole role;
  final String? primaryLabel;
  final int? configuredLimit;
  final ModelRef? secondaryModel;
  final ModelRole secondaryRole;
  final String? secondaryLabel;
  final int? secondaryConfiguredLimit;

  ContextMeter get _meter {
    if (useCli || (role == ModelRole.planner && model == null)) {
      return const ContextMeter();
    }
    final limit = configuredLimit;
    return session?.contextMeter(
          model: model,
          role: role,
          configuredLimit: limit,
        ) ??
        (limit != null && limit > 0
            ? ContextMeter(limit: limit, configured: true)
            : const ContextMeter());
  }

  ContextMeter? get _secondaryMeter {
    if (useCli) return null;
    if (secondaryModel == null) {
      return secondaryLabel == null ? null : const ContextMeter();
    }
    final limit = secondaryConfiguredLimit;
    return session?.contextMeter(
          model: secondaryModel,
          role: secondaryRole,
          configuredLimit: limit,
        ) ??
        (limit != null && limit > 0
            ? ContextMeter(limit: limit, configured: true)
            : const ContextMeter());
  }

  @override
  State<FlintUsageButton> createState() => _FlintUsageButtonState();
}

class _FlintUsageButtonState extends State<FlintUsageButton>
    with SingleTickerProviderStateMixin {
  final _overlay = FlintMenuPortal();
  final _trigger = FocusNode();
  final _popoverFocus = FocusScopeNode();
  late final AnimationController _motion =
      AnimationController.unbounded(vsync: this, value: 0.0)
        ..addStatusListener((_) {
          if (!_open && !_motion.isAnimating && _motion.value <= 0.002) {
            _motion.value = 0.0;
            _overlay.hide();
          }
        });
  late final Animation<double> _opacity = ClampedAnimation(_motion);

  bool _open = false;
  ContextMeter get _meter => widget._meter;
  ContextMeter? get _secondaryMeter => widget._secondaryMeter;

  Future<void> _editCostLimit(SessionController session) async {
    _toggle(false);
    final limit = await showDialog<double>(
      context: context,
      builder: (_) => FlintCostReminderDialog(limit: session.costLimitUsd),
    );
    if (mounted && widget.session == session && limit != null) {
      session.setCostLimit(limit > 0 ? limit : null);
    }
  }

  Widget _listenPopover(WidgetBuilder builder) {
    final session = widget.session;
    if (session == null) return builder(context);
    final live = session.head;
    final listenable = Listenable.merge([
      session.meterRevision,
      session.compactionFeedback,
      session.generating,
      live?.metaRevision,
    ]);
    return ListenableBuilder(
      listenable: listenable,
      builder: (context, _) => builder(context),
    );
  }

  void _launchMotion(bool show) {
    final target = show ? 1.0 : 0.0;
    _motion.animateTo(
      target,
      duration: show ? FlintMotion.menuOpen : FlintMotion.menuClose,
      curve: show ? FlintMotion.easeOut : FlintMotion.easeExit,
    );
  }

  @override
  void dispose() {
    _overlay.dispose();
    _trigger.dispose();
    _popoverFocus.dispose();
    _motion.dispose();
    super.dispose();
  }

  void _toggle(bool show, {bool restoreFocus = false}) {
    if (_open == show) return;
    final coldOpen = show && !_overlay.isShowing;
    setState(() => _open = show);
    if (show) {
      if (!_overlay.isShowing) _overlay.show(context);
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted && _open) _popoverFocus.requestFocus();
      });
    } else {
      _popoverFocus.unfocus();
      FlintMenuFocus.restore(context, _trigger, restoreFocus);
    }
    final target = show ? 1.0 : 0.0;
    if (MediaQuery.disableAnimationsOf(context)) {
      _motion.value = target;
      if (!show) _overlay.hide();
    } else if (coldOpen) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted && _open) _launchMotion(true);
      });
    } else {
      _launchMotion(show);
    }
  }

  KeyEventResult _onKey(FocusNode _, KeyEvent event) {
    if (!_open || event is KeyUpEvent) return KeyEventResult.ignored;
    if (event.logicalKey == LogicalKeyboardKey.escape) {
      _toggle(false, restoreFocus: true);
      return KeyEventResult.handled;
    }
    return KeyEventResult.ignored;
  }

  Widget _popover(BuildContext context, OverlayChildLayoutInfo info) {
    final p = FlintPalette.of(context);
    final size = info.overlaySize;
    final origin = MatrixUtils.transformPoint(
      info.childPaintTransform,
      Offset.zero,
    );
    final triggerSize = info.childSize;
    const desiredW = 324.0;
    final width = math.min(desiredW, math.max(0.0, size.width - 24));
    final above = origin.dy - 20;
    final below = size.height - origin.dy - triggerSize.height - 20;
    final openBelow = above < 160 && below > above;
    final maxHeight = math.max(0.0, openBelow ? below : above);
    final rightEdge = origin.dx + triggerSize.width;
    final left = (rightEdge - width).clamp(
      12.0,
      math.max(12.0, size.width - width - 12),
    );

    return Stack(
      children: [
        Positioned(
          left: snapToPixel(context, left.toDouble()),
          bottom: openBelow
              ? null
              : snapToPixel(context, size.height - origin.dy + 8),
          top: openBelow
              ? snapToPixel(context, origin.dy + triggerSize.height + 8)
              : null,
          width: width,
          child: IgnorePointer(
            ignoring: !_open,
            child: TapRegion(
              groupId: _overlay,
              child: AnimatedBuilder(
                animation: _motion,
                builder: (context, child) {
                  final t = _motion.value.clamp(0.0, 1.0);
                  final dy = snapToPixel(
                    context,
                    (openBelow ? -6.0 : 6.0) * (1.0 - t),
                  );
                  return Transform.translate(
                    offset: Offset(0, dy),
                    child: child,
                  );
                },
                child: FadeTransition(
                  opacity: _opacity,
                  child: RepaintBoundary(
                    child: DecoratedBox(
                      key: const ValueKey('context-popover'),
                      decoration: BoxDecoration(
                        color: p.popover,
                        border: p.hairline,
                        borderRadius: BorderRadius.circular(14),
                      ),
                      child: FocusScope(
                        node: _popoverFocus,
                        onKeyEvent: _onKey,
                        child: ConstrainedBox(
                          constraints: BoxConstraints(maxHeight: maxHeight),
                          child: SingleChildScrollView(
                            primary: false,
                            padding: const EdgeInsets.all(14),
                            child: _listenPopover(
                              (context) => _buildPopoverContent(context, p),
                            ),
                          ),
                        ),
                      ),
                    ),
                  ),
                ),
              ),
            ),
          ),
        ),
      ],
    );
  }

  Color _outline(FlintPalette p) => Color.lerp(p.active, p.muted, 0.16)!;

  Color _track(BuildContext context, FlintPalette p, double? ratio) {
    final soft = _outline(p);
    if (ratio == null || ratio == 0) return soft;
    // Keep the track stable across the warning threshold. A custom primary
    // close to the surface needs more contrast once there's a visible fill.
    final primary = Theme.of(context).colorScheme.primary.computeLuminance();
    double contrast(Color color) {
      final tone = color.computeLuminance();
      return (math.max(primary, tone) + 0.05) /
          (math.min(primary, tone) + 0.05);
    }

    final normal = contrast(soft);
    return normal < 3 && contrast(p.muted) > normal ? p.muted : soft;
  }

  Color _fill(BuildContext context, FlintPalette p, ContextMeter meter) =>
      (meter.ratio ?? 0) > 0.8 ? p.fg : Theme.of(context).colorScheme.primary;

  Widget _buildPopoverContent(BuildContext context, FlintPalette p) {
    final session = widget.session;
    final live = session?.head;
    final meter = _meter;
    final ratio = meter.ratio;
    final summary = live?.summary;
    final latest = live?.latestUsage;
    final reportedCli =
        widget.useCli &&
        widget.cliEngineId != null &&
        latest?.provider == 'local-cli' &&
        latest?.model == widget.cliEngineId &&
        (latest?.inputTokens != null || latest?.outputTokens != null);
    final hitRate = widget.useCli && !reportedCli
        ? '不可用'
        : summary?.hitRate ?? '不可用';
    final costLabel = widget.useCli ? '外部 CLI 未知' : (summary?.cost ?? '费用未知');
    final status = [
      if (widget.useCli)
        '外部 CLI 未报告上下文'
      else if (meter.used == null)
        session?.contextHistoryUnavailable == true ? '历史用量暂不可用' : '暂无记录'
      else
        '${meter.previous ? '上次' : ''}${confidenceLabel(meter.confidence)}',
      if ((ratio ?? 0) > 0.8) '接近上下文上限',
      if (meter.configured) '配置上限',
      if (meter.used != null && meter.limit == null) '上限未知',
    ].join(' · ');
    final trimNotice = widget.useCli ? null : live?.trimNotice;
    final ttftLabel = formatDurationMs(live?.ttftMs);
    final speedLabel = formatTokenSpeed(live?.tokensPerSecond);
    final durationLabel = formatDurationMs(live?.totalDurationMs);
    final inOutLabel = summary == null
        ? '—'
        : '${compactTokens(summary.inputTokens)} / ${compactTokens(summary.outputTokens)}';
    final reasoningTokens = summary?.reasoningTokens;
    final requestCount = summary?.requestCount ?? 0;

    final primaryTitle = widget.useCli
        ? widget.primaryLabel ?? '只读 CLI'
        : widget.role == ModelRole.planner
        ? (widget.primaryLabel != null
              ? '主力规划 · ${widget.primaryLabel}'
              : '主力规划')
        : (widget.primaryLabel != null
              ? '当前模型 · ${widget.primaryLabel}'
              : '当前模型');

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      mainAxisSize: MainAxisSize.min,
      spacing: 10,
      children: [
        Row(
          spacing: 8,
          children: [
            Text(
              '上下文与用量',
              style: FlintText.style(
                size: 13,
                weight: FontWeight.w600,
                color: p.fg,
              ),
            ),
            if (status.isNotEmpty)
              Expanded(
                child: Text(
                  status,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  textAlign: TextAlign.end,
                  style: FlintText.style(size: 11.5, color: p.muted),
                ),
              ),
          ],
        ),
        Row(
          spacing: 8,
          children: [
            Expanded(
              child: Text(
                primaryTitle,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: FlintText.style(
                  size: 12.5,
                  weight: FontWeight.w600,
                  color: p.fg,
                ),
              ),
            ),
            Text(
              meter.waterline,
              style: FlintText.style(
                size: 12.5,
                weight: FontWeight.w600,
                color: p.fg,
                monospace: true,
              ),
            ),
          ],
        ),
        ClipRRect(
          borderRadius: BorderRadius.circular(4),
          child: Container(
            key: const ValueKey('context-track'),
            height: 5,
            color: _track(context, p, ratio),
            alignment: Alignment.centerLeft,
            child: ratio == null || ratio == 0
                ? null
                : FractionallySizedBox(
                    widthFactor: ratio,
                    child: ColoredBox(
                      key: const ValueKey('context-progress'),
                      color: _fill(context, p, meter),
                      child: const SizedBox.expand(),
                    ),
                  ),
          ),
        ),
        _CompactUsageRow(label: '上下文水位', value: meter.exact),
        if (_secondaryMeter case final sec?) ...[
          ColoredBox(color: p.divider, child: const SizedBox(height: 1)),
          Row(
            spacing: 8,
            children: [
              Expanded(
                child: Text(
                  widget.secondaryLabel != null
                      ? '执行模型 · ${widget.secondaryLabel}'
                      : '执行模型',
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: FlintText.style(
                    size: 12.5,
                    weight: FontWeight.w600,
                    color: p.fg,
                  ),
                ),
              ),
              Text(
                sec.waterline,
                style: FlintText.style(
                  size: 12.5,
                  weight: FontWeight.w600,
                  color: p.fg,
                  monospace: true,
                ),
              ),
            ],
          ),
          ClipRRect(
            borderRadius: BorderRadius.circular(4),
            child: Container(
              height: 4,
              color: _track(context, p, sec.ratio),
              alignment: Alignment.centerLeft,
              child: sec.ratio == null || sec.ratio == 0
                  ? null
                  : FractionallySizedBox(
                      widthFactor: sec.ratio,
                      child: ColoredBox(
                        color: _fill(context, p, sec),
                        child: const SizedBox.expand(),
                      ),
                    ),
            ),
          ),
          _CompactUsageRow(label: '执行水位', value: sec.exact),
        ],
        if (!widget.useCli) ...[
          ColoredBox(color: p.divider, child: const SizedBox(height: 1)),
          DecoratedBox(
            decoration: BoxDecoration(
              color: p.surface,
              borderRadius: BorderRadius.circular(10),
            ),
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
              child: Row(
                children: [
                  Expanded(
                    child: _TelemetryMetricCell(
                      label: '首字延迟',
                      value: ttftLabel,
                    ),
                  ),
                  ColoredBox(
                    color: p.divider,
                    child: const SizedBox(width: 1, height: 26),
                  ),
                  Expanded(
                    child: _TelemetryMetricCell(
                      label: '生成速度',
                      value: speedLabel,
                    ),
                  ),
                  ColoredBox(
                    color: p.divider,
                    child: const SizedBox(width: 1, height: 26),
                  ),
                  Expanded(
                    child: _TelemetryMetricCell(
                      label: '本轮耗时',
                      value: durationLabel,
                    ),
                  ),
                ],
              ),
            ),
          ),
        ],
        if (!widget.useCli &&
            meter.used == null &&
            session?.generating.value != null)
          Text(
            '供应商尚未报告上下文用量',
            style: FlintText.style(size: 12, color: p.muted),
          ),
        ColoredBox(color: p.divider, child: const SizedBox(height: 1)),
        if (!widget.useCli || reportedCli)
          _CompactUsageRow(label: '输入 / 输出', value: inOutLabel),
        if (!widget.useCli && reasoningTokens != null && reasoningTokens > 0)
          _CompactUsageRow(
            label: '推理 Token',
            value: compactTokens(reasoningTokens),
          ),
        if (!widget.useCli && requestCount > 1)
          _CompactUsageRow(label: '本轮请求', value: '$requestCount 次'),
        _CompactUsageRow(label: '缓存命中率', value: hitRate),
        _CompactUsageRow(label: '本轮费用', value: costLabel),
        if (!widget.useCli)
          Text(
            '自动压缩：${widget.compression.autoEnabled ? widget.compression.ruleLabel : '已关闭'}',
            style: FlintText.style(size: 12, color: p.muted),
          ),
        if (!widget.useCli && session != null && session.command != null)
          FlintButton(
            key: const ValueKey('compact-context'),
            label: session.compacting ? '正在压缩…' : '立即压缩上下文',
            disabledTooltip:
                widget.compactDisabledTooltip ??
                (session.compacting ? '正在压缩上下文，请稍候' : runningHint('压缩上下文')),
            showLockBadge: !session.compacting,
            primary: true,
            expand: true,
            onPressed: widget.compactBlocked || !session.canCompact
                ? null
                : () {
                    _toggle(false);
                    unawaited(session.compactContext());
                  },
          ),
        if (!widget.useCli && session != null && session.command != null)
          Align(
            alignment: Alignment.center,
            child: FlintButton(
              label: session.costLimitUsd == null
                  ? '设置会话费用提醒'
                  : '费用提醒 · ${session.costLimitUsd} 美元',
              onPressed: () => _editCostLimit(session),
            ),
          ),
        if (trimNotice != null)
          Text(trimNotice, style: FlintText.style(size: 12, color: p.muted)),
        if (!widget.useCli &&
            session != null &&
            live != null &&
            session.canTrimTools(live))
          Align(
            alignment: Alignment.center,
            child: FlintButton(
              label: '裁剪工具输出释放上下文',
              onPressed: () => unawaited(session.trimTools(live)),
            ),
          ),
      ],
    );
  }

  @override
  Widget build(BuildContext context) {
    if (widget.session == null &&
        (widget.useCli ||
            (widget.model == null && (widget.configuredLimit ?? 0) <= 0))) {
      return const SizedBox.shrink();
    }
    final p = FlintPalette.of(context);
    final session = widget.session;
    Widget buildTrigger(BuildContext context) {
      final meter = _meter;
      final warning = (meter.ratio ?? 0) > 0.8;
      final unconfigured =
          !widget.useCli &&
          widget.model == null &&
          meter.used == null &&
          meter.limit == null;

      return TapRegion(
        groupId: _overlay,
        onTapOutside: _open ? (_) => _toggle(false, restoreFocus: false) : null,
        child: OverlayPortal.overlayChildLayoutBuilder(
          controller: _overlay.controller,
          overlayChildBuilder: _popover,
          child: Tooltip(
            message: '本轮用量与费用',
            waitDuration: const Duration(milliseconds: 500),
            child: ConstrainedBox(
              constraints: const BoxConstraints(
                maxWidth: 136,
                minHeight: 32,
                maxHeight: 32,
              ),
              child: TextButton(
                focusNode: _trigger,
                onPressed: () => _toggle(!_open, restoreFocus: false),
                style: ButtonStyle(
                  padding: const WidgetStatePropertyAll(
                    EdgeInsets.symmetric(horizontal: 10),
                  ),
                  minimumSize: const WidgetStatePropertyAll(Size(32, 32)),
                  backgroundColor: WidgetStateProperty.resolveWith((states) {
                    if (states.contains(WidgetState.pressed)) return p.pressed;
                    if (_open || states.contains(WidgetState.focused)) {
                      return p.active;
                    }
                    if (states.contains(WidgetState.hovered)) return p.hover;
                    return warning ? p.accentSurface : Colors.transparent;
                  }),
                  shape: WidgetStatePropertyAll(
                    RoundedRectangleBorder(
                      borderRadius: BorderRadius.circular(
                        FlintButtonSize.radius,
                      ),
                    ),
                  ),
                  splashFactory: NoSplash.splashFactory,
                  overlayColor: const WidgetStatePropertyAll(
                    Colors.transparent,
                  ),
                ),
                child: Row(
                  mainAxisSize: MainAxisSize.min,
                  spacing: 6,
                  children: [
                    Semantics(
                      label: '上下文水位',
                      value: meter.waterline,
                      child: CustomPaint(
                        key: const ValueKey('context-ring'),
                        size: const Size.square(16),
                        painter: _ContextRingPainter(
                          ratio: meter.ratio ?? 0,
                          track: _track(context, p, meter.ratio),
                          fill: _fill(context, p, meter),
                        ),
                      ),
                    ),
                    Flexible(
                      child: FittedBox(
                        fit: BoxFit.scaleDown,
                        child: Row(
                          spacing: 4,
                          children: [
                            if (meter.previous)
                              Text(
                                '上次',
                                style: FlintText.style(
                                  size: 12,
                                  color: p.muted,
                                ),
                              ),
                            Text(
                              unconfigured
                                  ? '上下文'
                                  : '${meter.confidence == Confidence.estimated ? '≈' : ''}${meter.compact}',
                              style: FlintText.style(
                                size: 12,
                                weight: FontWeight.w600,
                                color: p.fg,
                                monospace: !unconfigured,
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
          ),
        ),
      );
    }

    if (session == null) return buildTrigger(context);
    return ListenableBuilder(
      listenable: session.meterRevision,
      builder: (context, _) => buildTrigger(context),
    );
  }
}

class _TelemetryMetricCell extends StatelessWidget {
  const _TelemetryMetricCell({required this.label, required this.value});
  final String label;
  final String value;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 6),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.center,
        spacing: 2,
        children: [
          Text(
            label,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: FlintText.style(size: 10.5, color: p.muted),
          ),
          FittedBox(
            fit: BoxFit.scaleDown,
            child: Text(
              value,
              maxLines: 1,
              style: FlintText.style(
                size: 12,
                weight: FontWeight.w600,
                color: p.fg,
                monospace: true,
              ),
            ),
          ),
        ],
      ),
    );
  }
}

class _ContextRingPainter extends CustomPainter {
  const _ContextRingPainter({
    required this.ratio,
    required this.track,
    required this.fill,
  });

  final double ratio;
  final Color track;
  final Color fill;

  @override
  void paint(Canvas canvas, Size size) {
    const stroke = 2.0;
    final center = Offset(size.width / 2, size.height / 2);
    final radius = (size.shortestSide - stroke) / 2;
    final rect = Rect.fromCircle(center: center, radius: radius);
    canvas.drawCircle(
      center,
      radius,
      Paint()
        ..color = track
        ..style = PaintingStyle.stroke
        ..strokeWidth = stroke
        ..isAntiAlias = true,
    );
    final sweep = ratio * 2 * math.pi;
    if (sweep > 0) {
      canvas.drawArc(
        rect,
        -math.pi / 2,
        sweep,
        false,
        Paint()
          ..color = fill
          ..style = PaintingStyle.stroke
          ..strokeWidth = stroke
          ..strokeCap = StrokeCap.round
          ..isAntiAlias = true,
      );
    }
  }

  @override
  bool shouldRepaint(_ContextRingPainter old) =>
      old.ratio != ratio || old.track != track || old.fill != fill;
}

class _CompactUsageRow extends StatelessWidget {
  const _CompactUsageRow({required this.label, required this.value});
  final String label;
  final String value;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return Wrap(
      alignment: WrapAlignment.spaceBetween,
      spacing: 8,
      runSpacing: 2,
      children: [
        Text(label, style: FlintText.style(size: 12, color: p.muted)),
        Text(
          value,
          style: FlintText.style(
            size: 12,
            weight: FontWeight.w500,
            color: p.fg,
            monospace: true,
          ),
        ),
      ],
    );
  }
}

class _QuotePillChip extends StatelessWidget {
  const _QuotePillChip({
    super.key,
    required this.quote,
    required this.onRemove,
  });

  final PendingQuote quote;
  final VoidCallback? onRemove;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return ConstrainedBox(
      constraints: const BoxConstraints(maxWidth: 320),
      child: DecoratedBox(
        decoration: BoxDecoration(
          color: p.hover,
          borderRadius: BorderRadius.circular(8),
        ),
        child: Padding(
          padding: const EdgeInsets.fromLTRB(8, 4, 4, 4),
          child: Row(
            mainAxisSize: MainAxisSize.min,
            spacing: 6,
            children: [
              FlintIcon(
                quote.isFile ? FlintGlyph.fileCode : FlintGlyph.quote,
                size: 12.5,
                color: p.muted,
              ),
              Flexible(
                child: Text(
                  quote.label,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: FlintText.style(
                    size: 12.5,
                    weight: FontWeight.w500,
                    color: p.fg,
                    monospace: quote.isFile,
                  ),
                ),
              ),
              if (onRemove != null)
                GestureDetector(
                  behavior: HitTestBehavior.opaque,
                  onTap: onRemove,
                  child: MouseRegion(
                    cursor: SystemMouseCursors.click,
                    child: SizedBox.square(
                      dimension: FlintButtonSize.compact.height,
                      child: Center(
                        child: FlintIcon(
                          FlintGlyph.close,
                          size: 14,
                          color: p.muted,
                        ),
                      ),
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

class _ImageThumbChip extends StatelessWidget {
  const _ImageThumbChip({
    super.key,
    required this.image,
    required this.onPreview,
    required this.onRemove,
  });

  final PendingImage image;
  final VoidCallback onPreview;
  final VoidCallback? onRemove;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return Tooltip(
      message:
          '${image.name} (${(image.bytes.length / 1024).ceil()} KiB) · 点击预览',
      waitDuration: const Duration(milliseconds: 500),
      child: SizedBox(
        width: 56,
        height: 56,
        child: Stack(
          clipBehavior: Clip.none,
          children: [
            Positioned.fill(
              child: GestureDetector(
                onTap: onPreview,
                child: MouseRegion(
                  cursor: SystemMouseCursors.click,
                  child: ClipRRect(
                    borderRadius: BorderRadius.circular(10),
                    child: ColoredBox(
                      color: p.hover,
                      child: Image.memory(
                        image.bytes,
                        fit: BoxFit.cover,
                        cacheWidth: 112,
                        errorBuilder: (_, _, _) => Center(
                          child: FlintIcon(
                            FlintGlyph.image,
                            size: 20,
                            color: p.muted,
                          ),
                        ),
                      ),
                    ),
                  ),
                ),
              ),
            ),
            if (onRemove != null)
              Positioned(
                top: 0,
                right: 0,
                child: GestureDetector(
                  behavior: HitTestBehavior.opaque,
                  onTap: onRemove,
                  child: MouseRegion(
                    cursor: SystemMouseCursors.click,
                    child: SizedBox.square(
                      dimension: FlintButtonSize.compact.height,
                      child: Center(
                        child: Container(
                          width: 20,
                          height: 20,
                          decoration: BoxDecoration(
                            color: p.fg,
                            shape: BoxShape.circle,
                          ),
                          alignment: Alignment.center,
                          child: FlintIcon(
                            FlintGlyph.close,
                            size: 12,
                            color: p.bg,
                          ),
                        ),
                      ),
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

void _showImagePreview(BuildContext context, PendingImage image) {
  final p = FlintPalette.of(context);
  unawaited(
    showDialog<void>(
      context: context,
      barrierColor: Colors.black.withValues(alpha: 0.72),
      builder: (dialogContext) => Dialog(
        key: const ValueKey('image-preview-dialog'),
        backgroundColor: p.bg,
        elevation: 0,
        insetPadding: const EdgeInsets.all(32),
        shape: RoundedRectangleBorder(
          borderRadius: BorderRadius.circular(14),
          side: BorderSide(color: p.divider),
        ),
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 880, maxHeight: 680),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Padding(
                padding: const EdgeInsets.fromLTRB(18, 12, 12, 12),
                child: Row(
                  spacing: 12,
                  children: [
                    Expanded(
                      child: Text(
                        '${image.name} · ${(image.bytes.length / 1024).ceil()} KiB',
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: FlintText.style(
                          size: 13,
                          weight: FontWeight.w500,
                          color: p.fg,
                          monospace: true,
                        ),
                      ),
                    ),
                    FlintButton(
                      size: FlintButtonSize.toolbar,
                      icon: FlintGlyph.close,
                      tooltip: '关闭预览 (Esc)',
                      circular: true,
                      onPressed: () => Navigator.of(dialogContext).pop(),
                    ),
                  ],
                ),
              ),
              ColoredBox(color: p.divider, child: const SizedBox(height: 1)),
              Flexible(
                child: Padding(
                  padding: const EdgeInsets.all(16),
                  child: InteractiveViewer(
                    minScale: 0.5,
                    maxScale: 4.0,
                    child: Center(
                      child: Image.memory(
                        image.bytes,
                        fit: BoxFit.contain,
                        errorBuilder: (_, _, _) => FlintIcon(
                          FlintGlyph.image,
                          size: 32,
                          color: p.muted,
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
  );
}
