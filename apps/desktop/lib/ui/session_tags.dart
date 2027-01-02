import 'package:material_ui/material_ui.dart';

import 'primitives.dart';
import 'tokens.dart';

String? matchingSessionTag(List<String>? tags, String? selected) {
  if (selected == null || tags == null) return null;
  final key = selected.toLowerCase();
  for (final item in tags) {
    if (item.toLowerCase() == key) return item;
  }
  return null;
}

class FlintSessionTagFilter extends StatelessWidget {
  const FlintSessionTagFilter({
    super.key,
    required this.tags,
    required this.selected,
    required this.onSelected,
  });

  final List<String> tags;
  final String? selected;
  final ValueChanged<String?>? onSelected;

  @override
  Widget build(BuildContext context) {
    final index = selected == null ? -1 : tags.indexOf(selected!);
    return FlintPopoverMenu(
      compact: true,
      label: index < 0 ? '全部标签' : tags[index],
      options: ['全部标签', ...tags],
      index: index + 1,
      onSelected: onSelected == null
          ? null
          : (i) => onSelected!(i == 0 ? null : tags[i - 1]),
    );
  }
}

class FlintSessionTagsDialog extends StatefulWidget {
  const FlintSessionTagsDialog({super.key, required this.initial});

  final List<String> initial;

  @override
  State<FlintSessionTagsDialog> createState() => _FlintSessionTagsDialogState();
}

class _FlintSessionTagsDialogState extends State<FlintSessionTagsDialog> {
  late final List<String> _tags = [...widget.initial];
  final _controller = TextEditingController();

  @override
  void dispose() {
    _controller.dispose();
    super.dispose();
  }

  String? _error;

  bool _add(String raw) {
    if (isComposingText(_controller.value)) return false;
    if (RegExp(
      r'[\x00-\x1f\x7f-\x9f\u061c\u200b-\u200f\u2028-\u202e\u2060\u2066-\u2069\ufeff]',
    ).hasMatch(raw)) {
      setState(() => _error = '标签不能包含控制字符或不可见格式字符');
      return false;
    }
    final tag = raw.trim().replaceAll(RegExp(r'\s+'), ' ');
    if (tag.isNotEmpty && matchingSessionTag(_tags, tag) == null) {
      if (tag.runes.length > 24 || _tags.length >= 8) {
        setState(() => _error = '最多 8 个标签，每个限 24 个可见字符');
        return false;
      }
      _tags.add(tag);
    }
    setState(() => _error = null);
    _controller.clear();
    return true;
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return AlertDialog(
      elevation: 0,
      scrollable: true,
      backgroundColor: p.popover,
      surfaceTintColor: Colors.transparent,
      shape: p.popoverShape(16),
      title: Text('会话标签', style: FlintText.style(size: 16, color: p.fg)),
      content: SizedBox(
        width: 360,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Wrap(
              spacing: 6,
              runSpacing: 6,
              children: [
                for (final tag in _tags)
                  InputChip(
                    side: BorderSide.none,
                    backgroundColor: p.surface,
                    deleteIconColor: p.muted,
                    label: Text(
                      tag,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: FlintText.style(size: 13, color: p.fg),
                    ),
                    onDeleted: () => setState(() => _tags.remove(tag)),
                  ),
              ],
            ),
            const SizedBox(height: 10),
            Focus(
              onKeyEvent: (_, _) => isComposingText(_controller.value)
                  ? KeyEventResult.skipRemainingHandlers
                  : KeyEventResult.ignored,
              child: FlintFocusRing(
                child: TextField(
                  selectionControls: desktopTextSelectionHandleControls,
                  controller: _controller,
                  autofocus: true,
                  onEditingComplete: () {},
                  style: FlintText.style(size: 14, color: p.fg),
                  decoration: InputDecoration(
                    errorText: _error,
                    errorStyle: FlintText.style(size: 12, color: p.fg),
                    hintText: '输入标签后按 Enter',
                    filled: true,
                    fillColor: p.surface,
                    border: InputBorder.none,
                    isDense: true,
                  ),
                  onSubmitted: _add,
                ),
              ),
            ),
            Text(
              '${_tags.length}/8 个标签',
              style: FlintText.style(size: 12, color: p.muted),
            ),
          ],
        ),
      ),
      actions: [
        FlintButton(label: '取消', onPressed: () => Navigator.pop(context)),
        FlintButton(
          label: '保存',
          primary: true,
          onPressed: () {
            if (_add(_controller.text)) {
              Navigator.pop(context, List<String>.of(_tags));
            }
          },
        ),
      ],
    );
  }
}
