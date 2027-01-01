import 'dart:async';
import 'dart:math' as math;

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../generated/protocol.dart';
import '../session_controller.dart';
import '../usage_summary.dart';
import 'primitives.dart';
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
    required this.onSelectModel,
    required this.onSelectCli,
    required this.onToggleOrchestration,
    required this.onOpenSettings,
    this.onSelectWorkspace,
    this.onAddWorkspace,
    this.attachedImages = const [],
    this.onRemoveImage,
    this.onPasteImage,
    this.attachedQuotes = const [],
    this.onRemoveQuote,
    this.approvalMode = AgentMode.sandboxAuto,
    this.onSelectApprovalMode,
    this.promptTemplates = const [],
  });

  final TextEditingController controller;
  final FocusNode focusNode;
  final DesktopSettings settings;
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
  final VoidCallback onSelectCli;
  final ValueChanged<bool> onToggleOrchestration;
  final VoidCallback onOpenSettings;
  final ValueChanged<Workspace?>? onSelectWorkspace;
  final VoidCallback? onAddWorkspace;
  final List<PendingImage> attachedImages;
  final ValueChanged<String>? onRemoveImage;

  /// True consumes the paste, including rejected images. False delegates text
  /// editing to Flutter so its selection and undo history stay intact.
  final Future<bool> Function()? onPasteImage;
  final List<PendingQuote> attachedQuotes;
  final ValueChanged<String>? onRemoveQuote;
  final AgentMode approvalMode;
  final ValueChanged<AgentMode>? onSelectApprovalMode;
  final List<PromptTemplate> promptTemplates;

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
  var _usageKey = GlobalKey<_FlintUsageButtonState>();
  List<PendingQuote> _lastQuotes = const [];
  List<PendingImage> _lastImages = const [];
  late final _pasteAction = _PasteAction(_paste);
  bool get _blocked =>
      widget.syncing || widget.sending || widget.onResync != null;

  @override
  void initState() {
    super.initState();
    _syncCachedAttachments();
    widget.focusNode.addListener(_syncFocus);
  }

  void _syncCachedAttachments() {
    if (widget.attachedQuotes.isNotEmpty) {
      _lastQuotes = widget.attachedQuotes;
    }
    if (!widget.useCli && widget.attachedImages.isNotEmpty) {
      _lastImages = widget.attachedImages;
    }
  }

  @override
  void didUpdateWidget(FlintComposer oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.session != widget.session) {
      _usageKey = GlobalKey<_FlintUsageButtonState>();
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
    if (Theme.of(context).platform != TargetPlatform.windows ||
        widget.useCli ||
        widget.onPasteImage == null) {
      return AdaptiveTextSelectionToolbar.editableText(
        editableTextState: editor,
      );
    }
    // Flutter checks for strings only, so a screenshot can have no Paste item.
    final items = [...editor.contextMenuButtonItems];
    final index = items.indexWhere(
      (i) => i.type == ContextMenuButtonType.paste,
    );
    final paste = ContextMenuButtonItem(
      type: ContextMenuButtonType.paste,
      onPressed: () {
        editor.hideToolbar();
        unawaited(
          _paste(() {
            if (editor.mounted) editor.pasteText(SelectionChangedCause.toolbar);
          }),
        );
      },
    );
    if (index == -1) {
      items.add(paste);
    } else {
      items[index] = paste;
    }
    return AdaptiveTextSelectionToolbar.buttonItems(
      anchors: editor.contextMenuAnchors,
      buttonItems: items,
    );
  }

  void _send() {
    if (widget.controller.text.trim() != '/compact') {
      widget.onSend();
      return;
    }
    _compact();
  }

  void _compact() {
    if (_blocked ||
        widget.busy ||
        widget.useCli ||
        widget.session?.command == null) {
      return;
    }
    widget.controller.clear();
    final usage = _usageKey.currentState;
    if (usage != null) {
      usage._toggle(true);
      unawaited(usage._compact());
    }
  }

  KeyEventResult _handleKey(FocusNode _, KeyEvent event) {
    if (event is KeyUpEvent) return KeyEventResult.ignored;
    // Never steal keys while Windows Chinese IME is composing!
    if (isComposingText(widget.controller.value)) {
      return KeyEventResult.ignored;
    }
    final hw = HardwareKeyboard.instance;
    final key = event.logicalKey;
    if (key != LogicalKeyboardKey.enter &&
        key != LogicalKeyboardKey.numpadEnter) {
      return KeyEventResult.ignored;
    }
    final shift = hw.isShiftPressed;
    if (shift) return KeyEventResult.ignored;
    if (!widget.busy && !_blocked && widget.controller.text.trim().isNotEmpty) {
      _send();
    }
    return KeyEventResult.handled;
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final models = widget.settings.availableModels.toList();
    final activePlanner = widget.settings.resolveModel(
      widget.settings.routing.planner,
    );

    final options = <String>[];
    final actions = <VoidCallback>[];
    var selectedIdx = -1;

    if (activePlanner != null) {
      final idx = options.length;
      options.add('编排 · ${activePlanner.displayName}');
      actions.add(() => widget.onToggleOrchestration(!widget.orchestrating));
      if (widget.orchestrating && !widget.useCli) selectedIdx = idx;
    }

    for (final m in models) {
      final idx = options.length;
      options.add(widget.settings.displayModel(m));
      actions.add(() => widget.onSelectModel(m.modelRef));
      if (!widget.useCli &&
          !widget.orchestrating &&
          m.matchesRef(widget.selectedModel)) {
        selectedIdx = idx;
      }
    }

    if (widget.canUseCli) {
      final idx = options.length;
      options.add('只读 CLI · 每轮审批');
      actions.add(widget.onSelectCli);
      if (widget.useCli) selectedIdx = idx;
    }

    final currentConfig = widget.settings.resolveModel(widget.selectedModel);
    final modelLabel = widget.syncing
        ? '正在确认引擎…'
        : widget.useCli
        ? '只读 CLI'
        : widget.orchestrating && activePlanner != null
        ? '编排 · ${activePlanner.displayName}'
        : currentConfig != null
        ? currentConfig.displayName
        : models.isEmpty
        ? '配置模型'
        : '选择模型';

    final showEffort =
        !widget.useCli &&
        widget.selectedModel != null &&
        currentConfig?.supportsReasoning != false;

    final showWorkspaceStrip =
        widget.onSelectWorkspace != null || widget.selectedWorkspace != null;
    final approvalLabel = switch (widget.approvalMode) {
      AgentMode.ask => '只读问答',
      AgentMode.plan => '计划审批',
      AgentMode.sandboxAuto => '受控审批',
      AgentMode.fullAuto => '自主执行',
    };
    final canChangeMode =
        !widget.busy &&
        !_blocked &&
        (widget.approvalMode == AgentMode.sandboxAuto ||
            widget.approvalMode == AgentMode.fullAuto);

    return Center(
      child: ConstrainedBox(
        constraints: const BoxConstraints(maxWidth: 780),
        child: RepaintBoundary(
          child: Padding(
            padding: const EdgeInsets.fromLTRB(20, 0, 20, 18),
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 7,
              children: [
                if (showWorkspaceStrip) _buildWorkspaceStrip(p),
                ValueListenableBuilder<TextEditingValue>(
                  valueListenable: widget.controller,
                  builder: (context, val, _) {
                    final raw = val.text;
                    final showSlash =
                        raw.startsWith('/') && !raw.contains(RegExp(r'\s'));
                    final query = showSlash
                        ? raw.substring(1).toLowerCase()
                        : '';
                    final compact = showSlash && 'compact'.startsWith(query);
                    final canCompact =
                        !widget.useCli && widget.session?.command != null;
                    final matched = showSlash
                        ? [
                            for (final t in widget.promptTemplates)
                              if (t.name != 'compact' &&
                                  (query.isEmpty ||
                                      t.name.toLowerCase().contains(query)))
                                t,
                          ]
                        : const <PromptTemplate>[];
                    return FlintAccordion(
                      expanded: matched.isNotEmpty || compact,
                      child: Container(
                        margin: const EdgeInsets.only(bottom: 4),
                        padding: const EdgeInsets.all(6),
                        decoration: BoxDecoration(
                          color: p.popover,
                          borderRadius: BorderRadius.circular(12),
                        ),
                        child: Column(
                          mainAxisSize: MainAxisSize.min,
                          crossAxisAlignment: CrossAxisAlignment.stretch,
                          children: [
                            if (compact)
                              FlintButton(
                                label: canCompact
                                    ? '/compact  压缩上下文'
                                    : '/compact  请先打开模型会话',
                                expand: true,
                                alignment: Alignment.centerLeft,
                                height: 32,
                                fontSize: 13,
                                onPressed:
                                    canCompact &&
                                        !_blocked &&
                                        !widget.busy &&
                                        !isComposingText(val)
                                    ? _compact
                                    : null,
                              ),
                            for (final t in matched.take(compact ? 5 : 6))
                              FlintButton(
                                key: ValueKey('slash-tpl-${t.name}'),
                                label: '/${t.name}',
                                expand: true,
                                alignment: Alignment.centerLeft,
                                height: 32,
                                fontSize: 13,
                                onPressed: () {
                                  widget.controller.text = t.content;
                                  widget.controller.selection =
                                      TextSelection.collapsed(
                                        offset: t.content.length,
                                      );
                                  widget.focusNode.requestFocus();
                                },
                              ),
                          ],
                        ),
                      ),
                    );
                  },
                ),
                Container(
                  key: const ValueKey('composer-card'),
                  decoration: BoxDecoration(
                    color: _focused ? p.elevated : p.surface,
                    borderRadius: BorderRadius.circular(18),
                  ),
                  padding: const EdgeInsets.fromLTRB(16, 12, 16, 12),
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
                        expanded:
                            !widget.useCli && widget.attachedImages.isNotEmpty,
                        child: Padding(
                          padding: const EdgeInsets.fromLTRB(0, 6, 6, 8),
                          child: Wrap(
                            spacing: 8,
                            runSpacing: 8,
                            children: [
                              for (final img
                                  in (!widget.useCli &&
                                          widget.attachedImages.isNotEmpty)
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
                                hintText: '描述任务或提出问题',
                                hintStyle: FlintText.body.copyWith(
                                  color: p.muted.withValues(alpha: 0.72),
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
                      const SizedBox(height: 10),
                      Row(
                        crossAxisAlignment: CrossAxisAlignment.center,
                        children: [
                          Expanded(
                            child: Wrap(
                              spacing: 4,
                              runSpacing: 4,
                              crossAxisAlignment: WrapCrossAlignment.center,
                              children: [
                                if (widget.onResync != null && !widget.syncing)
                                  FlintButton(
                                    label: '重新同步引擎',
                                    height: 30,
                                    fontSize: 12.5,
                                    onPressed: widget.onResync,
                                  )
                                else if (options.isEmpty)
                                  FlintButton(
                                    label: '配置模型',
                                    icon: FlintGlyph.spark,
                                    height: 30,
                                    fontSize: 12.5,
                                    iconSize: 14,
                                    onPressed: widget.onOpenSettings,
                                  )
                                else
                                  FlintPopoverMenu(
                                    label: modelLabel,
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
                                    onSelected: _blocked
                                        ? null
                                        : (i) {
                                            if (i >= 0 && i < actions.length) {
                                              actions[i]();
                                            }
                                          },
                                  ),
                                if (widget.orchestrating &&
                                    !widget.useCli &&
                                    activePlanner != null)
                                  Tooltip(
                                    message:
                                        '主编排模型「${activePlanner.displayName}」拆解与轻量复核，子任务派发给执行模型「${(currentConfig ?? widget.settings.resolveModel(widget.settings.routing.executor))?.displayName ?? '未指定'}」执行（点击调整路由）',
                                    waitDuration: const Duration(
                                      milliseconds: 400,
                                    ),
                                    child: ConstrainedBox(
                                      constraints: const BoxConstraints(
                                        maxWidth: 148,
                                      ),
                                      child: FlintButton(
                                        key: const ValueKey(
                                          'orchestrator-executor-badge',
                                        ),
                                        label:
                                            '→ ${(currentConfig ?? widget.settings.resolveModel(widget.settings.routing.executor))?.displayName ?? '未选执行模型'}',
                                        height: 28,
                                        fontSize: 11.5,
                                        padding: const EdgeInsets.symmetric(
                                          horizontal: 7,
                                        ),
                                        onPressed: widget.onOpenSettings,
                                      ),
                                    ),
                                  ),
                                if (widget.selectedModel != null && !_blocked)
                                  FlintPresence(
                                    visible: showEffort,
                                    collapseWidth: true,
                                    child: EffortPicker(
                                      model: widget.selectedModel!,
                                      above: true,
                                      onChanged: widget.onSelectModel,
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
                                      key: const ValueKey(
                                        'approval-mode-picker',
                                      ),
                                      label: approvalLabel,
                                      icon:
                                          widget.approvalMode ==
                                              AgentMode.fullAuto
                                          ? FlintGlyph.bolt
                                          : FlintGlyph.shield,
                                      options: const [
                                        '受控审批 · 敏感操作需确认',
                                        '自主执行 · 工作区内自动运行',
                                      ],
                                      index:
                                          widget.approvalMode ==
                                              AgentMode.fullAuto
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
                            ),
                          ),
                          const SizedBox(width: 10),
                          Padding(
                            padding: const EdgeInsets.only(right: 6),
                            child: FlintUsageButton(
                              key: _usageKey,
                              session: widget.session,
                              compactBlocked: widget.busy || _blocked,
                              useCli: widget.useCli,
                              role: widget.orchestrating
                                  ? ModelRole.planner
                                  : ModelRole.executor,
                              primaryLabel: widget.useCli
                                  ? '只读 CLI'
                                  : widget.orchestrating
                                  ? activePlanner?.displayName
                                  : (currentConfig?.displayName ??
                                        widget.settings
                                            .resolveModel(
                                              widget.settings.routing.executor,
                                            )
                                            ?.displayName),
                              model: widget.orchestrating
                                  ? widget.settings.routing.planner
                                  : widget.selectedModel ??
                                        widget.settings.routing.executor,
                              configuredLimit: widget.orchestrating
                                  ? activePlanner?.contextLimit
                                  : widget.selectedModel != null
                                  ? currentConfig?.contextLimit
                                  : widget.settings
                                        .resolveModel(
                                          widget.settings.routing.executor,
                                        )
                                        ?.contextLimit,
                              secondaryModel: widget.orchestrating
                                  ? (widget.selectedModel ??
                                        widget.settings.routing.executor)
                                  : null,
                              secondaryRole: ModelRole.executor,
                              secondaryLabel: widget.orchestrating
                                  ? (currentConfig?.displayName ??
                                        widget.settings
                                            .resolveModel(
                                              widget.settings.routing.executor,
                                            )
                                            ?.displayName)
                                  : null,
                              secondaryConfiguredLimit: widget.orchestrating
                                  ? (widget.selectedModel != null
                                        ? currentConfig?.contextLimit
                                        : widget.settings
                                              .resolveModel(
                                                widget
                                                    .settings
                                                    .routing
                                                    .executor,
                                              )
                                              ?.contextLimit)
                                  : null,
                            ),
                          ),
                          ValueListenableBuilder<TextEditingValue>(
                            valueListenable: widget.controller,
                            builder: (context, value, _) {
                              final canSend =
                                  !_blocked &&
                                  !isComposingText(value) &&
                                  value.text.trim().isNotEmpty;
                              final running = widget.busy;
                              return FlintButton(
                                key: const ValueKey('composer-send'),
                                icon: running
                                    ? FlintGlyph.stop
                                    : FlintGlyph.arrowUp,
                                tooltip: running ? '停止任务' : '发送 (Enter)',
                                primary: running || canSend,
                                tonal: !running && !canSend,
                                circular: true,
                                height: 32,
                                iconSize: 15,
                                onPressed: running
                                    ? widget.onStop
                                    : (canSend ? _send : null),
                              );
                            },
                          ),
                        ],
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
              child: FlintPopoverMenu(
                label: ws?.displayName ?? '仅对话',
                icon: FlintGlyph.folder,
                options: labels,
                index: currentIdx,
                above: true,
                compact: true,
                footer: widget.onAddWorkspace == null
                    ? null
                    : (
                        label: '添加本地项目…',
                        icon: FlintGlyph.plus,
                        action: widget.onAddWorkspace!,
                      ),
                onSelected: (i) {
                  if (_blocked) return;
                  if (i == 0) {
                    widget.onSelectWorkspace!(null);
                  } else if (i - 1 < widget.workspaces.length) {
                    widget.onSelectWorkspace!(widget.workspaces[i - 1]);
                  }
                },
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
            Row(
              mainAxisSize: MainAxisSize.min,
              spacing: 4,
              children: [
                FlintIcon(FlintGlyph.branch, size: 12, color: p.muted),
                Text(
                  b,
                  style: FlintText.style(
                    size: 12,
                    color: p.muted,
                    monospace: true,
                  ),
                ),
              ],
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

/// Quiet, borderless integrated context-waterline & cost popover anchored
/// cleanly above its trigger button on the right side of the composer toolbar.
/// Zero sticky mouse focus highlight on close.
class FlintUsageButton extends StatefulWidget {
  const FlintUsageButton({
    super.key,
    required this.session,
    this.compactBlocked = false,
    this.useCli = false,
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
  final bool useCli;
  final ModelRef? model;
  final ModelRole role;
  final String? primaryLabel;
  final int? configuredLimit;
  final ModelRef? secondaryModel;
  final ModelRole secondaryRole;
  final String? secondaryLabel;
  final int? secondaryConfiguredLimit;

  @override
  State<FlintUsageButton> createState() => _FlintUsageButtonState();
}

class _FlintUsageButtonState extends State<FlintUsageButton>
    with SingleTickerProviderStateMixin {
  final _overlay = OverlayPortalController();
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
  bool _compacting = false;
  String? _compactionNotice;

  Future<void> _compact() async {
    final session = widget.session;
    final command = session?.command;
    if (_compacting ||
        widget.compactBlocked ||
        widget.useCli ||
        session == null ||
        session.generating.value != null ||
        command == null) {
      return;
    }
    final id = session.feed.cursor.sessionId;
    setState(() {
      _compacting = true;
      _compactionNotice = '正在整理交接摘要…';
    });
    String message;
    try {
      var reply = await command(DesktopCommandCompactContext(sessionId: id));
      while (reply is DesktopReplyContextCompaction &&
          reply.state == CompactionState.running) {
        await Future<void>.delayed(const Duration(milliseconds: 400));
        if (!mounted || session != widget.session) return;
        reply = await command(DesktopCommandCompactionStatus(sessionId: id));
      }
      message = switch (reply) {
        DesktopReplyContextCompaction(state: CompactionState.completed) =>
          '已压缩上下文，历史原文已保留。',
        DesktopReplyContextCompaction(state: CompactionState.partial) =>
          '已保存部分摘要，可再次压缩以继续。',
        DesktopReplyContextCompaction(state: CompactionState.empty) =>
          '暂无需要压缩的已完成对话。',
        _ => '压缩未完成，原文已保留。请稍后重试。',
      };
    } on BackendErrorRejected catch (error) {
      message = error.reason;
    } on Object {
      message = '暂时无法获取压缩状态，请检查连接。';
    }
    if (!mounted || session != widget.session) return;
    setState(() {
      _compacting = false;
      _compactionNotice = message;
    });
  }

  ContextMeter get _meter {
    if (widget.useCli) return const ContextMeter();
    final limit = widget.configuredLimit;
    return widget.session?.contextMeter(
          model: widget.model,
          role: widget.role,
          configuredLimit: limit,
        ) ??
        (limit != null && limit > 0
            ? ContextMeter(limit: limit, configured: true)
            : const ContextMeter());
  }

  ContextMeter? get _secondaryMeter {
    if (widget.useCli || widget.secondaryModel == null) return null;
    final limit = widget.secondaryConfiguredLimit;
    return widget.session?.contextMeter(
          model: widget.secondaryModel,
          role: widget.secondaryRole,
          configuredLimit: limit,
        ) ??
        (limit != null && limit > 0
            ? ContextMeter(limit: limit, configured: true)
            : const ContextMeter());
  }

  Widget _listenPopover(WidgetBuilder builder) {
    final session = widget.session;
    if (session == null) return builder(context);
    final live = session.head;
    final listenable = Listenable.merge([
      session.meterRevision,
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
      if (!_overlay.isShowing) _overlay.show();
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted && _open) _popoverFocus.requestFocus();
      });
    } else if (restoreFocus) {
      _popoverFocus.unfocus();
      _trigger.requestFocus();
    } else {
      _popoverFocus.unfocus();
      _trigger.unfocus();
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
      (meter.ratio ?? 0) > 0.8
      ? p.dangerFg
      : Theme.of(context).colorScheme.primary;

  Widget _buildPopoverContent(BuildContext context, FlintPalette p) {
    final session = widget.session;
    final live = session?.head;
    final meter = _meter;
    final ratio = meter.ratio;
    final summary = live?.summary;
    final hitRate = widget.useCli ? '不可用' : summary?.hitRate ?? '不可用';
    final costLabel = widget.useCli ? '外部 CLI 未知' : (summary?.cost ?? '费用未知');
    final status = [
      if (widget.useCli)
        '外部 CLI 未报告上下文'
      else if (meter.used == null)
        session?.contextHistoryUnavailable == true ? '历史用量暂不可用' : '暂无记录'
      else
        '${meter.previous ? '上次' : ''}${confidenceLabel(meter.confidence)}',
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
        ? '只读 CLI'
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
        if (!widget.useCli)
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
        if (!widget.useCli && session != null && session.command != null) ...[
          if (_compactionNotice case final notice?)
            Text(notice, style: FlintText.style(size: 12, color: p.muted)),
          FlintButton(
            key: const ValueKey('compact-context'),
            label: _compacting ? '正在压缩…' : '立即压缩上下文',
            tonal: true,
            expand: true,
            height: 32,
            fontSize: 12,
            onPressed:
                _compacting ||
                    widget.compactBlocked ||
                    session.generating.value != null
                ? null
                : () => unawaited(_compact()),
          ),
        ],
        if (trimNotice != null)
          Text(trimNotice, style: FlintText.style(size: 12, color: p.muted)),
        if (!widget.useCli &&
            session != null &&
            live != null &&
            session.canTrimTools(live))
          FlintButton(
            label: '裁剪工具输出释放上下文',
            tonal: true,
            expand: true,
            height: 32,
            fontSize: 12,
            onPressed: () => unawaited(session.trimTools(live)),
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
      final unconfigured =
          !widget.useCli &&
          widget.model == null &&
          meter.used == null &&
          meter.limit == null;

      return TapRegion(
        groupId: _overlay,
        onTapOutside: _open ? (_) => _toggle(false, restoreFocus: false) : null,
        child: OverlayPortal.overlayChildLayoutBuilder(
          controller: _overlay,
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
                    EdgeInsets.symmetric(horizontal: 8),
                  ),
                  minimumSize: const WidgetStatePropertyAll(Size(32, 32)),
                  backgroundColor: WidgetStateProperty.resolveWith((states) {
                    if (states.contains(WidgetState.pressed)) return p.pressed;
                    if (_open || states.contains(WidgetState.focused)) {
                      return p.active;
                    }
                    if (states.contains(WidgetState.hovered)) return p.hover;
                    return Colors.transparent;
                  }),
                  shape: WidgetStatePropertyAll(
                    RoundedRectangleBorder(
                      borderRadius: BorderRadius.circular(9),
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
                    child: Padding(
                      padding: const EdgeInsets.all(3),
                      child: FlintIcon(
                        FlintGlyph.close,
                        size: 11,
                        color: p.muted,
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
                  child: DecoratedBox(
                    position: DecorationPosition.foreground,
                    decoration: BoxDecoration(
                      borderRadius: BorderRadius.circular(10),
                      border: Border.all(color: p.fg.withValues(alpha: 0.1)),
                    ),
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
            ),
            if (onRemove != null)
              Positioned(
                top: -5,
                right: -5,
                child: GestureDetector(
                  behavior: HitTestBehavior.opaque,
                  onTap: onRemove,
                  child: MouseRegion(
                    cursor: SystemMouseCursors.click,
                    child: Container(
                      width: 18,
                      height: 18,
                      decoration: BoxDecoration(
                        color: p.fg,
                        shape: BoxShape.circle,
                        border: Border.all(color: p.surface, width: 1.5),
                      ),
                      alignment: Alignment.center,
                      child: FlintIcon(FlintGlyph.close, size: 10, color: p.bg),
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
                      icon: FlintGlyph.close,
                      tooltip: '关闭预览 (Esc)',
                      circular: true,
                      height: 30,
                      iconSize: 15,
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
