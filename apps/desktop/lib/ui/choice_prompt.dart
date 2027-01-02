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

/// Clean, borderless interactive choice popover anchored directly above the
/// composer whenever the AI asks the user to choose among numbered options.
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

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final multi = widget.choice.allowMultiple;

    return Padding(
      padding: const EdgeInsets.only(bottom: 4),
      child: DecoratedBox(
        key: const ValueKey('ai-choice-popup'),
        decoration: BoxDecoration(
          color: p.popover,
          borderRadius: BorderRadius.circular(16),
        ),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Padding(
              padding: const EdgeInsets.fromLTRB(14, 10, 10, 8),
              child: Row(
                spacing: 8,
                children: [
                  FlintIcon(FlintGlyph.spark, size: 14, color: p.fg),
                  Expanded(
                    child: Text(
                      widget.choice.prompt,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: FlintText.style(
                        size: 13,
                        weight: FontWeight.w600,
                        color: p.fg,
                      ),
                    ),
                  ),
                  Text(
                    multi ? '可多选' : '点选即发',
                    style: FlintText.style(size: 11.5, color: p.muted),
                  ),
                  FlintButton(
                    key: const ValueKey('ai-choice-dismiss'),
                    icon: FlintGlyph.close,
                    tooltip: '收起选项 (Esc)',
                    height: FlintControl.compact,
                    iconSize: 13,
                    onPressed: widget.onDismiss,
                  ),
                ],
              ),
            ),
            ColoredBox(color: p.divider, child: const SizedBox(height: 1)),
            Padding(
              padding: const EdgeInsets.all(6),
              child: Column(
                mainAxisSize: MainAxisSize.min,
                crossAxisAlignment: CrossAxisAlignment.stretch,
                spacing: 2,
                children: [
                  for (final opt in widget.choice.options)
                    _ChoiceOptionRow(
                      key: ValueKey('ai-choice-opt-${opt.key}'),
                      option: opt,
                      multi: multi,
                      checked: _picked.contains(opt.key),
                      onTap: () {
                        if (multi) {
                          setState(() {
                            if (!_picked.remove(opt.key)) {
                              _picked.add(opt.key);
                            }
                          });
                        } else {
                          widget.onSelect(opt.replyText);
                        }
                      },
                      onFill: () => widget.onFill(opt.replyText),
                    ),
                ],
              ),
            ),
            if (multi)
              Padding(
                padding: const EdgeInsets.fromLTRB(12, 0, 10, 10),
                child: Row(
                  mainAxisAlignment: MainAxisAlignment.end,
                  spacing: 8,
                  children: [
                    if (_picked.isNotEmpty)
                      FlintButton(
                        label: '清空',
                        height: 28,
                        fontSize: 12,
                        onPressed: () => setState(_picked.clear),
                      ),
                    FlintButton(
                      key: const ValueKey('ai-choice-send-multi'),
                      label: _picked.isEmpty
                          ? '请选择至少一项'
                          : '发送已选 (${_picked.length})',
                      primary: _picked.isNotEmpty,
                      height: FlintControl.compact,
                      fontSize: 12.5,
                      onPressed: _picked.isEmpty ? null : _sendSelectedMultiple,
                    ),
                  ],
                ),
              ),
          ],
        ),
      ),
    );
  }
}

class _ChoiceOptionRow extends StatefulWidget {
  const _ChoiceOptionRow({
    super.key,
    required this.option,
    required this.multi,
    required this.checked,
    required this.onTap,
    required this.onFill,
  });

  final AiChoiceOption option;
  final bool multi;
  final bool checked;
  final VoidCallback onTap;
  final VoidCallback onFill;

  @override
  State<_ChoiceOptionRow> createState() => _ChoiceOptionRowState();
}

class _ChoiceOptionRowState extends State<_ChoiceOptionRow> {
  bool _hovered = false;
  bool _pressed = false;
  bool _fillHovered = false;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final active = widget.checked || _hovered || _pressed;
    final bg = _pressed
        ? p.popoverActive
        : widget.checked
        ? p.accentSurface
        : _hovered
        ? p.popoverHover
        : Colors.transparent;

    return MouseRegion(
      cursor: SystemMouseCursors.click,
      onEnter: (_) => setState(() => _hovered = true),
      onExit: (_) => setState(() {
        _hovered = false;
        _pressed = false;
      }),
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTapDown: (_) => setState(() => _pressed = true),
        onTapUp: (_) => setState(() => _pressed = false),
        onTapCancel: () => setState(() => _pressed = false),
        onTap: widget.onTap,
        child: Container(
          padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
          decoration: BoxDecoration(
            color: bg,
            borderRadius: BorderRadius.circular(10),
          ),
          child: Row(
            spacing: 10,
            children: [
              Container(
                width: 22,
                height: 22,
                alignment: Alignment.center,
                decoration: BoxDecoration(
                  color: widget.checked || _hovered ? p.accent : p.surface,
                  borderRadius: BorderRadius.circular(6),
                ),
                child: widget.multi && widget.checked
                    ? FlintIcon(FlintGlyph.check, size: 12, color: p.onAccent)
                    : Text(
                        widget.option.key,
                        style: FlintText.style(
                          size: 11.5,
                          weight: FontWeight.w600,
                          color: widget.checked || _hovered
                              ? p.onAccent
                              : p.muted,
                          monospace: true,
                        ),
                      ),
              ),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  mainAxisSize: MainAxisSize.min,
                  spacing: 2,
                  children: [
                    Text(
                      widget.option.title,
                      maxLines: 2,
                      overflow: TextOverflow.ellipsis,
                      style: FlintText.style(
                        size: 13.5,
                        weight: active ? FontWeight.w600 : FontWeight.w500,
                        color: p.fg,
                        height: 1.35,
                      ),
                    ),
                    if (widget.option.description case final desc?)
                      Text(
                        desc,
                        maxLines: 2,
                        overflow: TextOverflow.ellipsis,
                        style: FlintText.style(
                          size: 12,
                          color: p.muted,
                          height: 1.35,
                        ),
                      ),
                  ],
                ),
              ),
              if (!widget.multi)
                IgnorePointer(
                  ignoring: !_hovered,
                  child: AnimatedOpacity(
                    opacity: _hovered ? 1.0 : 0.0,
                    duration: FlintMotion.fast,
                    child: Row(
                      mainAxisSize: MainAxisSize.min,
                      spacing: 4,
                      children: [
                        Tooltip(
                          message: '填入输入框补充说明',
                          waitDuration: const Duration(milliseconds: 350),
                          child: MouseRegion(
                            cursor: SystemMouseCursors.click,
                            onEnter: (_) => setState(() => _fillHovered = true),
                            onExit: (_) => setState(() => _fillHovered = false),
                            child: GestureDetector(
                              behavior: HitTestBehavior.opaque,
                              onTap: widget.onFill,
                              child: Container(
                                height: FlintControl.compact,
                                padding: const EdgeInsets.symmetric(
                                  horizontal: 7,
                                ),
                                alignment: Alignment.center,
                                decoration: BoxDecoration(
                                  color: _fillHovered
                                      ? p.popoverActive
                                      : p.surface,
                                  borderRadius: BorderRadius.circular(6),
                                ),
                                child: Text(
                                  '填入',
                                  style: FlintText.style(
                                    size: 11.5,
                                    weight: FontWeight.w500,
                                    color: p.fg,
                                  ),
                                ),
                              ),
                            ),
                          ),
                        ),
                        FlintIcon(FlintGlyph.arrowUp, size: 14, color: p.fg),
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
