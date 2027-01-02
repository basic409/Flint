import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import 'primitives.dart';
import 'tokens.dart';

final class AiChoiceOption {
  const AiChoiceOption({
    required this.key,
    required this.title,
    this.description,
  });

  final String key;
  final String title;
  final String? description;

  String get replyText => description == null || description!.isEmpty
      ? '$key. $title'
      : '$key. $title（$description）';
}

final class AiChoicePrompt {
  const AiChoicePrompt({
    required this.prompt,
    required this.options,
    this.allowMultiple = false,
  });

  final String prompt;
  final List<AiChoiceOption> options;
  final bool allowMultiple;
}

final _fencedCodePattern = RegExp(r'```[\s\S]*?```', multiLine: true);
final _numberedLinePattern = RegExp(
  r'^\s*(?:(\d{1,2})[\.、\)）]|[\(（](\d{1,2})[\)）]|([A-Fa-f])[\.、\)）])\s+(.+)$',
);
final _choiceIntentPattern = RegExp(
  r'(哪一项|哪一个|哪种|哪个|选哪|选择|回复编号|回复数字|告诉我|你想|你希望|倾向于|优先|接下来|继续哪|方案|选项|需要我|是否要|可以回复|请回复|请确认|直接回复|？|\?|which option|which one|choose|select|pick|reply with|let me know|prefer|would you like)',
  caseSensitive: false,
);
final _multiIntentPattern = RegExp(
  r'(多选|一项或多项|多个选项|可同时选|select all|multiple)',
  caseSensitive: false,
);

/// Detects when an assistant's latest reply presents a concise numbered or
/// lettered set of actionable choices for the user to pick from.
AiChoicePrompt? extractAiChoicePrompt(String raw) {
  final stripped = raw.replaceAll(_fencedCodePattern, '\n').trim();
  if (stripped.isEmpty) return null;

  final lines = [
    for (final line in stripped.split('\n'))
      if (line.trim().isNotEmpty) line.trim(),
  ];
  if (lines.length < 3) return null;

  // Locate the last contiguous run of numbered / lettered option lines near the
  // end of the reply (at most 3 trailing summary/instruction lines after it).
  int runEnd = -1;
  int runStart = -1;
  for (var i = lines.length - 1; i >= 0; i--) {
    if (_numberedLinePattern.hasMatch(lines[i])) {
      if (runEnd < 0) {
        if (lines.length - 1 - i > 3) return null;
        runEnd = i;
      }
      runStart = i;
    } else if (runEnd >= 0) {
      break;
    }
  }
  if (runStart < 0 || runEnd < 0) return null;

  final count = runEnd - runStart + 1;
  if (count < 2 || count > 6) return null;

  // Gather surrounding prompt & closing context to verify selection intent.
  final beforeLines = [
    for (var i = (runStart - 3).clamp(0, runStart); i < runStart; i++) lines[i],
  ];
  final afterLines = [for (var i = runEnd + 1; i < lines.length; i++) lines[i]];
  final contextText = [...beforeLines, ...afterLines].join('\n');
  if (!_choiceIntentPattern.hasMatch(contextText)) return null;

  final options = <AiChoiceOption>[];
  var expectedNum = 1;
  var expectedChar = 65; // 'A'
  bool? isNumeric;

  for (var i = runStart; i <= runEnd; i++) {
    final m = _numberedLinePattern.firstMatch(lines[i]);
    if (m == null) return null;
    final numKey = m.group(1) ?? m.group(2);
    final alphaKey = m.group(3);
    final body = (m.group(4) ?? '').trim();
    if (body.length < 2 || body.length > 160) return null;

    late final String key;
    if (numKey != null) {
      if (isNumeric == false) return null;
      isNumeric = true;
      final n = int.tryParse(numKey);
      if (n != expectedNum) return null;
      expectedNum++;
      key = '$n';
    } else if (alphaKey != null) {
      if (isNumeric == true) return null;
      isNumeric = false;
      final code = alphaKey.toUpperCase().codeUnitAt(0);
      if (code != expectedChar) return null;
      expectedChar++;
      key = alphaKey.toUpperCase();
    } else {
      return null;
    }

    final parsed = _splitOptionBody(body);
    options.add(
      AiChoiceOption(
        key: key,
        title: parsed.title,
        description: parsed.description,
      ),
    );
  }

  final rawPrompt = beforeLines.isNotEmpty ? beforeLines.last : '';
  final prompt = _cleanPromptHeading(rawPrompt);
  final allowMultiple = _multiIntentPattern.hasMatch(contextText);

  return AiChoicePrompt(
    prompt: prompt.isEmpty ? '请选择下一步' : prompt,
    options: List.unmodifiable(options),
    allowMultiple: allowMultiple,
  );
}

String _cleanPromptHeading(String raw) {
  var s = raw.trim();
  s = s.replaceFirst(RegExp(r'^#{1,4}\s+'), '');
  s = s.replaceAll('**', '');
  s = s.replaceFirst(RegExp(r'[：:]+$'), '').trim();
  if (s.length > 48) {
    final q = s.lastIndexOf('？');
    if (q >= 8 && q <= 48) return s.substring(0, q + 1);
    return '${s.substring(0, 47)}…';
  }
  return s;
}

({String title, String? description}) _splitOptionBody(String raw) {
  // Handle "**Bold title**：description" or "**Bold title** - description"
  final boldMatch = RegExp(r'^\*\*(.+?)\*\*\s*(?:[：:\-—]\s*(.+))?$')
      .firstMatch(raw);
  if (boldMatch != null) {
    final title = _trimTerminalPunctuation(boldMatch.group(1)!.trim());
    final desc = boldMatch.group(2)?.trim();
    return (
      title: title,
      description: (desc == null || desc.isEmpty) ? null : desc,
    );
  }

  final plain = raw.replaceAll('**', '').trim();
  for (final sep in ['：', ': ', ' — ', ' - ']) {
    final idx = plain.indexOf(sep);
    if (idx >= 2 && idx <= 26) {
      final head = plain.substring(0, idx).trim();
      final tail = plain.substring(idx + sep.length).trim();
      if (head.isNotEmpty && tail.isNotEmpty) {
        return (title: head, description: tail);
      }
    }
  }
  return (title: _trimTerminalPunctuation(plain), description: null);
}

String _trimTerminalPunctuation(String s) =>
    s.replaceFirst(RegExp(r'[。；;]+$'), '').trim();

/// Keep decisions local to the focused card. In particular a draft in the
/// composer or an editor in a different pane must never approve a request.
bool _pressed(KeyEvent event, LogicalKeyboardKey key) =>
    event is KeyDownEvent &&
    !event.synthesized &&
    !editorIsComposing &&
    SingleActivator(key).accepts(event, HardwareKeyboard.instance);

bool _confirm(KeyEvent event) =>
    _pressed(event, LogicalKeyboardKey.enter) ||
    _pressed(event, LogicalKeyboardKey.numpadEnter);

/// Approval details always come from the pending review, never the live draft.
class FlintDecisionCard extends StatefulWidget {
  const FlintDecisionCard({
    super.key,
    required this.title,
    required this.details,
    required this.risk,
    required this.confirmLabel,
    required this.onConfirm,
    required this.onReject,
    this.disabledReason,
  });

  final String title;
  final List<(String, String)> details;
  final String risk;
  final String confirmLabel;
  final VoidCallback? onConfirm;
  final VoidCallback? onReject;
  final String? disabledReason;

  @override
  State<FlintDecisionCard> createState() => _FlintDecisionCardState();
}

class _FlintDecisionCardState extends State<FlintDecisionCard> {
  final _focus = FocusNode(debugLabel: 'Pending review');

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted || ModalRoute.isCurrentOf(context) == false) return;
      if (focusedEditor == null) _focus.requestFocus();
    });
  }

  @override
  void dispose() {
    _focus.dispose();
    super.dispose();
  }

  KeyEventResult _onKey(FocusNode node, KeyEvent event) {
    if (_pressed(event, LogicalKeyboardKey.escape)) {
      widget.onReject?.call();
      return KeyEventResult.handled;
    }
    // Tab moves to individual buttons. Let their own activation win.
    if (node.hasPrimaryFocus && _confirm(event)) {
      widget.onConfirm?.call();
      return KeyEventResult.handled;
    }
    return KeyEventResult.ignored;
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    // Older daemons may prefix the human-readable warning with a policy code.
    final risk = approvalRiskLabel(widget.risk);
    final code = FlintText.style(
      size: 12.5,
      monospace: true,
      color: p.fg,
      height: 1.45,
    );
    return FlintHairline(
      radius: FlintCorners.card,
      child: Focus(
        focusNode: _focus,
        onKeyEvent: _onKey,
        child: Container(
          padding: const EdgeInsets.all(FlintCorners.cardInset),
          decoration: BoxDecoration(
            color: p.popover,
            borderRadius: BorderRadius.circular(FlintCorners.card),
          ),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            spacing: 12,
            children: [
              Row(
                spacing: 8,
                children: [
                  FlintIcon(FlintGlyph.shield, size: 16, color: p.fg),
                  Expanded(
                    child: Semantics(
                      header: true,
                      liveRegion: true,
                      child: Text(
                        widget.title,
                        style: FlintText.style(
                          size: 15,
                          weight: FontWeight.w600,
                          color: p.fg,
                        ),
                      ),
                    ),
                  ),
                ],
              ),
              // Very long argument lists and commit subjects stay selectable
              // without pushing the risk and decision actions off screen.
              ConstrainedBox(
                constraints: BoxConstraints(
                  maxHeight: (MediaQuery.sizeOf(context).height * 0.4).clamp(
                    160.0,
                    360.0,
                  ),
                ),
                child: SingleChildScrollView(
                  primary: false,
                  child: SelectionArea(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.stretch,
                      spacing: 8,
                      children: [
                        for (final (label, value) in widget.details)
                          Row(
                            crossAxisAlignment: CrossAxisAlignment.start,
                            spacing: 8,
                            children: [
                              SizedBox(
                                width: 52,
                                child: Text(
                                  label,
                                  style: FlintText.style(
                                    size: 12,
                                    height: 1.5,
                                    color: p.muted,
                                  ),
                                ),
                              ),
                              Expanded(child: Text(value, style: code)),
                            ],
                          ),
                      ],
                    ),
                  ),
                ),
              ),
              if (risk.isNotEmpty)
                Container(
                  padding: const EdgeInsets.all(12),
                  decoration: BoxDecoration(
                    color: p.surface,
                    borderRadius: BorderRadius.circular(FlintButtonSize.radius),
                  ),
                  child: Text(
                    '风险提示 · $risk',
                    style: FlintText.style(
                      size: 13,
                      height: 1.45,
                      weight: FontWeight.w600,
                      color: p.fg,
                    ),
                  ),
                ),
              Wrap(
                alignment: WrapAlignment.end,
                spacing: 8,
                runSpacing: 8,
                children: [
                  FlintButton(
                    label: '拒绝',
                    tooltip: '拒绝 (Esc)',
                    tonal: true,
                    onPressed: widget.onReject,
                  ),
                  FlintButton(
                    label: widget.confirmLabel,
                    primary: true,
                    tooltip: '${widget.confirmLabel} (Enter)',
                    disabledTooltip: widget.disabledReason,
                    onPressed: widget.onConfirm,
                  ),
                ],
              ),
            ],
          ),
        ),
      ),
    );
  }
}

class FlintChoicePopupCard extends StatefulWidget {
  const FlintChoicePopupCard({
    super.key,
    required this.choice,
    required this.onSelect,
    required this.onFill,
    required this.onDismiss,
  });

  final AiChoicePrompt choice;
  final ValueChanged<String> onSelect;
  final ValueChanged<String> onFill;
  final VoidCallback onDismiss;

  @override
  State<FlintChoicePopupCard> createState() => _FlintChoicePopupCardState();
}

class _FlintChoicePopupCardState extends State<FlintChoicePopupCard> {
  final Set<String> _picked = {};

  @override
  void didUpdateWidget(FlintChoicePopupCard oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.choice != widget.choice) {
      _picked.clear();
    }
  }

  void _sendSelectedMultiple() {
    if (_picked.isEmpty) return;
    final chosen = [
      for (final opt in widget.choice.options)
        if (_picked.contains(opt.key)) opt.replyText,
    ];
    if (chosen.isEmpty) return;
    widget.onSelect(chosen.join('\n'));
  }

  void _choose(AiChoiceOption option) {
    if (!widget.choice.allowMultiple) {
      widget.onSelect(option.replyText);
      return;
    }
    setState(() {
      if (!_picked.remove(option.key)) _picked.add(option.key);
    });
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final multi = widget.choice.allowMultiple;
    final maxHeight = (MediaQuery.sizeOf(context).height * 0.44).clamp(
      144.0,
      400.0,
    );

    return Focus(
      canRequestFocus: false,
      onKeyEvent: (_, event) {
        if (!_pressed(event, LogicalKeyboardKey.escape)) {
          return KeyEventResult.ignored;
        }
        widget.onDismiss();
        return KeyEventResult.handled;
      },
      child: Padding(
        padding: const EdgeInsets.only(bottom: 8),
        child: FlintHairline(
          radius: FlintCorners.card,
          child: Container(
            key: const ValueKey('ai-choice-popup'),
            constraints: BoxConstraints(maxHeight: maxHeight),
            decoration: BoxDecoration(
              color: p.popover,
              borderRadius: BorderRadius.circular(FlintCorners.card),
            ),
            padding: const EdgeInsets.all(FlintCorners.cardInset),
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 8,
              children: [
                Flexible(
                  child: SingleChildScrollView(
                    primary: false,
                    child: Column(
                      mainAxisSize: MainAxisSize.min,
                      crossAxisAlignment: CrossAxisAlignment.stretch,
                      spacing: 8,
                      children: [
                        Row(
                          spacing: 8,
                          children: [
                            FlintIcon(FlintGlyph.spark, size: 16, color: p.fg),
                            Expanded(
                              child: Semantics(
                                header: true,
                                child: Text(
                                  widget.choice.prompt,
                                  style: FlintText.style(
                                    size: 14,
                                    weight: FontWeight.w600,
                                    color: p.fg,
                                  ),
                                ),
                              ),
                            ),
                            Text(
                              multi ? '可多选' : '点选即发',
                              style: FlintText.style(size: 12, color: p.muted),
                            ),
                            FlintButton(
                              key: const ValueKey('ai-choice-dismiss'),
                              icon: FlintGlyph.close,
                              tooltip: '收起选项 (Esc)',
                              onPressed: widget.onDismiss,
                            ),
                          ],
                        ),
                        for (final option in widget.choice.options)
                          _ChoiceOptionRow(
                            key: ValueKey('ai-choice-opt-${option.key}'),
                            option: option,
                            autofocus: option == widget.choice.options.first,
                            checked: multi
                                ? _picked.contains(option.key)
                                : null,
                            onTap: () => _choose(option),
                            onFill: () => widget.onFill(option.replyText),
                            onConfirm: multi && _picked.isNotEmpty
                                ? _sendSelectedMultiple
                                : null,
                          ),
                      ],
                    ),
                  ),
                ),
                if (multi)
                  Wrap(
                    alignment: WrapAlignment.end,
                    spacing: 8,
                    runSpacing: 8,
                    children: [
                      if (_picked.isNotEmpty)
                        FlintButton(
                          label: '清空',
                          tonal: true,
                          onPressed: () => setState(_picked.clear),
                        ),
                      FlintButton(
                        key: const ValueKey('ai-choice-send-multi'),
                        label: _picked.isEmpty
                            ? '请选择至少一项'
                            : '发送已选 (${_picked.length})',
                        primary: true,
                        tooltip: '发送已选 (Enter)',
                        onPressed: _picked.isEmpty
                            ? null
                            : _sendSelectedMultiple,
                      ),
                    ],
                  ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

class _ChoiceOptionRow extends StatelessWidget {
  const _ChoiceOptionRow({
    super.key,
    required this.option,
    required this.autofocus,
    required this.checked,
    required this.onTap,
    required this.onFill,
    required this.onConfirm,
  });

  final AiChoiceOption option;
  final bool autofocus;
  final bool? checked;
  final VoidCallback onTap;
  final VoidCallback onFill;
  final VoidCallback? onConfirm;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final selected = checked == true;
    return Row(
      spacing: 8,
      children: [
        Expanded(
          child: Focus(
            canRequestFocus: false,
            onKeyEvent: (_, event) {
              if (onConfirm == null || !_confirm(event)) {
                return KeyEventResult.ignored;
              }
              onConfirm!();
              return KeyEventResult.handled;
            },
            child: FlintFocusRing(
              child: Semantics(
                checked: checked,
                child: TextButton(
                  autofocus: autofocus,
                  onPressed: onTap,
                  style: ButtonStyle(
                    animationDuration: FlintMotion.instant,
                    minimumSize: const WidgetStatePropertyAll(Size(0, 36)),
                    padding: const WidgetStatePropertyAll(
                      EdgeInsets.symmetric(horizontal: 12, vertical: 8),
                    ),
                    shape: WidgetStatePropertyAll(
                      RoundedRectangleBorder(
                        borderRadius: BorderRadius.circular(
                          FlintButtonSize.radius,
                        ),
                      ),
                    ),
                    backgroundColor: WidgetStateProperty.resolveWith((states) {
                      if (states.contains(WidgetState.pressed)) {
                        return p.pressed;
                      }
                      if (selected) return p.accentSurface;
                      return states.contains(WidgetState.hovered)
                          ? p.hover
                          : p.surface;
                    }),
                  ),
                  child: Row(
                    spacing: 12,
                    children: [
                      SizedBox.square(
                        dimension: 20,
                        child: Center(
                          child: selected
                              ? FlintIcon(
                                  FlintGlyph.check,
                                  size: 14,
                                  color: p.fg,
                                )
                              : Text(
                                  option.key,
                                  style: FlintText.style(
                                    size: 13,
                                    monospace: true,
                                    color: p.muted,
                                  ),
                                ),
                        ),
                      ),
                      Expanded(
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          mainAxisSize: MainAxisSize.min,
                          spacing: 4,
                          children: [
                            Text(
                              option.title,
                              style: FlintText.style(
                                size: 14,
                                weight: FontWeight.w500,
                                color: p.fg,
                                height: 1.35,
                              ),
                            ),
                            if (option.description case final description?)
                              Text(
                                description,
                                style: FlintText.style(
                                  size: 12,
                                  monospace: true,
                                  color: p.muted,
                                  height: 1.45,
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
          ),
        ),
        if (checked == null)
          FlintButton(
            label: '填入',
            size: FlintButtonSize.standard,
            padding: const EdgeInsets.symmetric(horizontal: 10),
            tooltip: '填入输入框补充说明',
            tonal: true,
            onPressed: onFill,
          ),
      ],
    );
  }
}
