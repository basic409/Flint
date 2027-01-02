import 'dart:async';

import 'package:material_ui/material_ui.dart';

import '../generated/protocol.dart';
import 'primitives.dart';
import 'tokens.dart';

/// The inspector keys this card by session. Replies from a closed card can
/// never replace another chat's checklist.
class GoalCard extends StatefulWidget {
  const GoalCard({
    super.key,
    required this.chatId,
    required this.command,
    required this.editing,
    this.failedDraft,
    required this.onEditingChanged,
    required this.onSaveDraft,
    required this.titleFocus,
  });

  final String? chatId;
  final Future<DesktopReply> Function(DesktopCommand) command;
  final bool editing;
  final SessionGoal? failedDraft;
  final ValueChanged<bool> onEditingChanged;
  final Future<void> Function(SessionGoal) onSaveDraft;
  final FocusNode titleFocus;

  @override
  State<GoalCard> createState() => _GoalCardState();
}

class _GoalCardState extends State<GoalCard> {
  SessionGoal? _goal;
  bool _busy = false;
  bool _loaded = false;
  bool _damaged = false;
  String? _error;

  @override
  void initState() {
    super.initState();
    final id = widget.chatId;
    if (id == null) {
      _loaded = true;
    } else {
      unawaited(_run(DesktopCommandGetSessionGoal(chatId: id)));
    }
  }

  Future<void> _run(DesktopCommand command) async {
    if (_busy) return;
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      final reply = await widget.command(command);
      if (!mounted) return;
      if (reply is! DesktopReplySessionGoal || reply.chatId != widget.chatId) {
        throw const FormatException();
      }
      setState(() {
        _loaded = true;
        _damaged = false;
        _goal = reply.goal;
      });
      if (command is DesktopCommandSetSessionGoal) {
        widget.onEditingChanged(false);
      }
    } on Object catch (error) {
      if (!mounted) return;
      setState(() {
        if (command is DesktopCommandGetSessionGoal &&
            error is BackendErrorRejected) {
          _damaged = true;
          _error = error.reason;
        } else {
          _error = _loaded ? '保存失败，请重试' : '无法读取会话目标';
        }
      });
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _save(SessionGoal value) async {
    final id = widget.chatId;
    if (id != null) {
      await _run(DesktopCommandSetSessionGoal(chatId: id, goal: value));
      return;
    }
    setState(() => _busy = true);
    try {
      await widget.onSaveDraft(value);
    } on Object {
      if (mounted) setState(() => _error = '未能保存目标，请重试');
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final goal = _goal;
    final id = widget.chatId;
    void edit(bool editing) {
      setState(() => _error = null);
      widget.onEditingChanged(editing);
    }

    void toggle(GoalCriterion item) {
      if (_busy || id == null) return;
      unawaited(
        _run(
          DesktopCommandToggleGoalCriterion(
            chatId: id,
            criterionId: item.id,
            done: !item.done,
          ),
        ),
      );
    }

    return Container(
      padding: const EdgeInsets.all(10),
      decoration: BoxDecoration(
        color: p.surface,
        borderRadius: BorderRadius.circular(12),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          if (_error != null)
            Text(_error!, style: FlintText.style(size: 12, color: p.muted))
          else if (widget.failedDraft != null)
            Text(
              '目标保存未确认，草稿已保留',
              style: FlintText.style(size: 12, color: p.muted),
            ),
          if (!_loaded && !(_damaged && widget.editing)) ...[
            FlintButton(
              label: _busy ? '正在读取目标…' : '重新读取目标',
              size: FlintButtonSize.standard,
              icon: FlintGlyph.refresh,
              onPressed: _busy
                  ? null
                  : () => _run(DesktopCommandGetSessionGoal(chatId: id!)),
            ),
            if (_damaged)
              FlintButton(
                key: const ValueKey('goal-repair'),
                label: '重新设置目标',
                size: FlintButtonSize.standard,
                onPressed: _busy ? null : () => edit(true),
              ),
          ] else if (widget.editing)
            _GoalEditor(
              key: ObjectKey(widget.failedDraft ?? goal),
              goal: widget.failedDraft ?? goal,
              busy: _busy,
              onCancel: () => edit(false),
              onSave: _save,
              titleFocus: widget.titleFocus,
            )
          else if (goal == null || id == null)
            FlintButton(
              key: const ValueKey('goal-add'),
              label: '设定本会话目标',
              icon: FlintGlyph.plus,
              alignment: Alignment.centerLeft,
              expand: true,
              size: FlintButtonSize.standard,
              fontSize: 13,
              onPressed: () => edit(true),
            )
          else ...[
            Row(
              spacing: 4,
              children: [
                Expanded(
                  child: Text(
                    goal.status == GoalStatus.completed ? '会话目标 · 已完成' : '会话目标',
                    style: FlintText.style(size: 12, color: p.muted),
                  ),
                ),
                FlintButton(
                  key: const ValueKey('goal-edit'),
                  tooltip: '编辑目标',
                  icon: FlintGlyph.edit,
                  size: FlintButtonSize.toolbar,
                  onPressed: _busy ? null : () => edit(true),
                ),
                FlintButton(
                  key: const ValueKey('goal-clear'),
                  tooltip: '清空目标',
                  icon: FlintGlyph.trash,
                  size: FlintButtonSize.toolbar,
                  onPressed: _busy
                      ? null
                      : () => _run(DesktopCommandSetSessionGoal(chatId: id)),
                ),
              ],
            ),
            Text(
              goal.objective,
              style: FlintText.style(
                size: 15,
                height: 1.45,
                weight: FontWeight.w600,
                color: p.fg,
              ),
            ),
            if (goal.criteria.isNotEmpty)
              Text(
                '验收清单  ${goal.criteria.where((c) => c.done).length} / ${goal.criteria.length}',
                style: FlintText.style(size: 12, color: p.muted),
              ),
            for (final item in goal.criteria)
              MergeSemantics(
                child: Row(
                  spacing: 4,
                  children: [
                    SizedBox.square(
                      dimension: FlintButtonSize.compact.height,
                      child: FlintFocusRing(
                        child: Checkbox(
                          key: ValueKey('goal-check-${item.id}'),
                          mouseCursor: _busy
                              ? SystemMouseCursors.basic
                              : SystemMouseCursors.click,
                          overlayColor: const WidgetStatePropertyAll(
                            Colors.transparent,
                          ),
                          fillColor: WidgetStateProperty.resolveWith(
                            (states) => states.contains(WidgetState.selected)
                                ? p.fg
                                : p.popover,
                          ),
                          checkColor: p.surface,
                          side: BorderSide.none,
                          materialTapTargetSize:
                              MaterialTapTargetSize.shrinkWrap,
                          value: item.done,
                          onChanged: _busy ? null : (_) => toggle(item),
                        ),
                      ),
                    ),
                    Expanded(
                      child: MouseRegion(
                        cursor: _busy
                            ? SystemMouseCursors.basic
                            : SystemMouseCursors.click,
                        child: GestureDetector(
                          behavior: HitTestBehavior.opaque,
                          excludeFromSemantics: true,
                          onTap: _busy ? null : () => toggle(item),
                          child: Text(
                            item.text,
                            style: FlintText.style(
                              size: 13,
                              height: 1.4,
                              color: item.done ? p.muted : p.fg,
                            ),
                          ),
                        ),
                      ),
                    ),
                  ],
                ),
              ),
          ],
        ],
      ),
    );
  }
}

class _GoalEditor extends StatefulWidget {
  const _GoalEditor({
    super.key,
    required this.goal,
    required this.busy,
    required this.onCancel,
    required this.onSave,
    required this.titleFocus,
  });
  final SessionGoal? goal;
  final bool busy;
  final VoidCallback onCancel;
  final ValueChanged<SessionGoal> onSave;
  final FocusNode titleFocus;

  @override
  State<_GoalEditor> createState() => _GoalEditorState();
}

class _GoalEditorState extends State<_GoalEditor> {
  final _form = GlobalKey<FormState>();
  late String _title = widget.goal?.objective ?? '';
  late bool _completed = widget.goal?.status == GoalStatus.completed;
  late final _items = [...?widget.goal?.criteria];
  int _sequence = 0;

  void _add() {
    String id;
    do {
      id =
          'c${DateTime.now().microsecondsSinceEpoch.toRadixString(36)}-${++_sequence}';
    } while (_items.any((c) => c.id == id));
    setState(() => _items.add(GoalCriterion(id: id, text: '', done: false)));
  }

  void _save() {
    if (!_form.currentState!.validate()) return;
    widget.onSave(
      SessionGoal(
        objective: _title.trim(),
        status: _completed ? GoalStatus.completed : GoalStatus.active,
        criteria: [
          for (final c in _items)
            GoalCriterion(id: c.id, text: c.text.trim(), done: c.done),
        ],
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    Widget field(
      String key,
      String initial,
      String hint,
      int limit,
      ValueChanged<String> changed, {
      bool title = false,
    }) {
      final border = OutlineInputBorder(
        borderRadius: BorderRadius.circular(8),
        borderSide: BorderSide.none,
      );
      return FlintFocusRing(
        child: TextFormField(
          selectionControls: desktopTextSelectionHandleControls,
          key: ValueKey(key),
          initialValue: initial,
          enabled: !widget.busy,
          focusNode: title ? widget.titleFocus : null,
          autofocus: title,
          minLines: 1,
          maxLines: 4,
          cursorColor: p.fg,
          style: FlintText.style(size: 13, color: p.fg),
          decoration: InputDecoration(
            hintText: hint,
            filled: true,
            fillColor: p.popover,
            isDense: true,
            border: border,
            enabledBorder: border,
            disabledBorder: border,
            errorBorder: border,
            focusedBorder: border,
            focusedErrorBorder: border,
            errorStyle: FlintText.style(size: 12, color: p.muted),
          ),
          onChanged: changed,
          validator: (value) {
            final text = value?.trim() ?? '';
            if (text.isEmpty) return '请输入$hint';
            if (text.runes.length > limit) return '请控制在 $limit 个字以内';
            if (RegExp(r'[\x00-\x09\x0b\x0c\x0e-\x1f\x7f-\x9f]')
                .hasMatch(text)) {
              return '请移除特殊控制字符';
            }
            return null;
          },
        ),
      );
    }

    return Form(
      key: _form,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          Text(
            '会话目标',
            style: FlintText.style(
              size: 13,
              weight: FontWeight.w600,
              color: p.fg,
            ),
          ),
          field(
            'goal-title',
            _title,
            '目标',
            512,
            (value) => _title = value,
            title: true,
          ),
          for (var i = 0; i < _items.length; i++)
            Row(
              key: ValueKey(_items[i].id),
              spacing: 4,
              children: [
                Expanded(
                  child: field('goal-item-$i', _items[i].text, '验收项', 256, (
                    value,
                  ) {
                    final old = _items[i];
                    _items[i] = GoalCriterion(
                      id: old.id,
                      text: value,
                      done: old.done,
                    );
                  }),
                ),
                FlintButton(
                  icon: FlintGlyph.close,
                  size: FlintButtonSize.compact,
                  tooltip: '移除验收项',
                  onPressed: widget.busy
                      ? null
                      : () => setState(() => _items.removeAt(i)),
                ),
              ],
            ),
          if (_items.length < 20)
            FlintButton(
              label: '添加验收项',
              size: FlintButtonSize.toolbar,
              icon: FlintGlyph.plus,
              fontSize: 13,
              onPressed: widget.busy ? null : _add,
            ),
          Row(
            children: [
              Expanded(
                child: Text(
                  '目标已完成',
                  style: FlintText.style(size: 13, color: p.muted),
                ),
              ),
              FlintSwitch(
                value: _completed,
                onChanged: widget.busy
                    ? null
                    : () => setState(() => _completed = !_completed),
              ),
            ],
          ),
          Wrap(
            alignment: WrapAlignment.end,
            spacing: 8,
            runSpacing: 8,
            children: [
              FlintButton(
                label: '取消',
                size: FlintButtonSize.standard,
                fontSize: 13,
                onPressed: widget.busy ? null : widget.onCancel,
              ),
              FlintButton(
                key: const ValueKey('goal-save'),
                label: '保存目标',
                size: FlintButtonSize.standard,
                primary: true,
                fontSize: 13,
                onPressed: widget.busy ? null : _save,
              ),
            ],
          ),
        ],
      ),
    );
  }
}
