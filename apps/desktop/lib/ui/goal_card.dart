import 'dart:async';

import 'package:material_ui/material_ui.dart';

import '../generated/protocol.dart';
import 'orchestration_handoff.dart' show orchestrationTheme;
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
  bool _expanded = true;
  bool _collapsing = false;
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
    final saved = _goal;
    setState(() {
      if (command is DesktopCommandToggleGoalCriterion && saved != null) {
        _goal = SessionGoal(
          objective: saved.objective,
          status: saved.status,
          criteria: [
            for (final item in saved.criteria)
              if (item.id == command.criterionId)
                GoalCriterion(id: item.id, text: item.text, done: command.done)
              else
                item,
          ],
        );
      }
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
        if (command is DesktopCommandSetSessionGoal) _expanded = true;
      });
      if (command is DesktopCommandSetSessionGoal) {
        widget.onEditingChanged(false);
      }
    } on Object catch (error) {
      if (!mounted) return;
      setState(() {
        _goal = saved;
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
    if (widget.editing) {
      // The inline editor shares the workbench's field surfaces and keyboard
      // focus rings. Match the neutral palette's red channel at paint time.
      const red = <double>[1, 0, 0, 0, 0];
      const alpha = <double>[0, 0, 0, 1, 0];
      return ColorFiltered(
        colorFilter: const ColorFilter.matrix([
          ...red,
          ...red,
          ...red,
          ...alpha,
        ]),
        child: _content(context),
      );
    }
    return Theme(
      data: orchestrationTheme(context, true),
      child: Builder(builder: _content),
    );
  }

  Widget _content(BuildContext context) {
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
      padding: EdgeInsets.all(widget.editing ? 10 : 6),
      decoration: BoxDecoration(
        color: widget.editing ? p.surface : p.bg,
        border: widget.editing ? null : p.hairline,
        borderRadius: BorderRadius.circular(10),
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
          else
            Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                Row(
                  children: [
                    Expanded(child: _header(context, goal)),
                    if (_expanded) ...[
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
                            : () => _run(
                                DesktopCommandSetSessionGoal(chatId: id),
                              ),
                      ),
                    ],
                  ],
                ),
                _body(
                  context,
                  Padding(
                    padding: const EdgeInsets.fromLTRB(6, 4, 6, 6),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.stretch,
                      children: [
                        Text(
                          goal.objective,
                          style: FlintText.style(
                            size: 15,
                            height: 1.45,
                            weight: FontWeight.w600,
                            color: p.fg,
                          ),
                        ),
                        if (goal.criteria.isNotEmpty) ...[
                          const SizedBox(height: 12),
                          DecoratedBox(
                            decoration: BoxDecoration(color: p.divider),
                            child: const SizedBox(height: 1),
                          ),
                          const SizedBox(height: 8),
                          for (final item in goal.criteria)
                            _criterion(p, item, () => toggle(item)),
                        ],
                      ],
                    ),
                  ),
                ),
              ],
            ),
        ],
      ),
    );
  }

  Widget _body(BuildContext context, Widget child) {
    if (MediaQuery.disableAnimationsOf(context)) {
      return _expanded ? child : const SizedBox.shrink();
    }
    // Keep the checklist painted behind the shrinking clip until the last
    // frame. Dropping it on tap would animate an empty rectangle.
    return ClipRect(
      child: AnimatedSize(
        duration: FlintMotion.close,
        curve: FlintMotion.easeOut,
        alignment: Alignment.topCenter,
        onEnd: () {
          if (_collapsing) setState(() => _collapsing = false);
        },
        child: _expanded || _collapsing
            ? ExcludeFocus(
                excluding: !_expanded,
                child: Align(
                  alignment: Alignment.topCenter,
                  heightFactor: _expanded ? 1 : 0,
                  child: child,
                ),
              )
            : const SizedBox.shrink(),
      ),
    );
  }

  Widget _header(BuildContext context, SessionGoal goal) {
    final p = FlintPalette.of(context);
    final done = goal.criteria.where((c) => c.done).length;
    final total = goal.criteria.length;
    final completed = goal.status == GoalStatus.completed;
    final label = completed ? '会话目标 · 已完成' : '会话目标';
    return Semantics(
      expanded: _expanded,
      child: TextButton(
        key: const ValueKey('goal-expand'),
        onPressed: () => setState(() {
          _expanded = !_expanded;
          _collapsing = !_expanded && !MediaQuery.disableAnimationsOf(context);
        }),
        style: TextButton.styleFrom(
          minimumSize: const Size(0, 32),
          padding: const EdgeInsets.symmetric(horizontal: 6),
          tapTargetSize: MaterialTapTargetSize.shrinkWrap,
          shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(6)),
          foregroundColor: p.fg,
          elevation: 0,
          overlayColor: Colors.transparent,
          splashFactory: NoSplash.splashFactory,
          animationDuration: FlintMotion.resolve(context, FlintMotion.hover),
          backgroundBuilder: (context, states, child) => AnimatedContainer(
            duration: FlintMotion.resolve(context, FlintMotion.hover),
            curve: FlintMotion.easeOut,
            decoration: BoxDecoration(
              borderRadius: BorderRadius.circular(6),
              color: states.contains(WidgetState.pressed)
                  ? p.pressed
                  : states.contains(WidgetState.hovered) ||
                        states.contains(WidgetState.focused)
                  ? p.hover
                  : p.bg,
            ),
            child: child,
          ),
        ),
        child: LayoutBuilder(
          builder: (context, box) => Row(
            spacing: 6,
            children: [
              AnimatedRotation(
                turns: _expanded ? .25 : 0,
                duration: FlintMotion.resolve(context, FlintMotion.close),
                curve: FlintMotion.easeOut,
                child: FlintIcon(
                  FlintGlyph.chevronRight,
                  size: 14,
                  color: p.muted,
                ),
              ),
              Expanded(
                child: Text(
                  _expanded ? label : goal.objective,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: FlintText.style(
                    size: _expanded ? 12 : 13,
                    color: _expanded ? p.muted : p.fg,
                    weight: FontWeight.w600,
                  ),
                ),
              ),
              if (total > 0) ...[
                SizedBox(
                  width: (box.maxWidth * .18).clamp(8.0, 56.0),
                  child: ClipRRect(
                    borderRadius: BorderRadius.circular(1),
                    child: ColoredBox(
                      color: p.active,
                      child: Align(
                        alignment: Alignment.centerLeft,
                        child: FractionallySizedBox(
                          widthFactor: done / total,
                          child: ColoredBox(
                            key: const ValueKey('goal-progress'),
                            color: p.fg,
                            child: const SizedBox(height: 2),
                          ),
                        ),
                      ),
                    ),
                  ),
                ),
                ConstrainedBox(
                  constraints: BoxConstraints(maxWidth: box.maxWidth * .4),
                  child: FittedBox(
                    fit: BoxFit.scaleDown,
                    child: Text(
                      '$done/$total',
                      semanticsLabel: '验收清单，已完成 $done 项，共 $total 项',
                      style: FlintText.style(
                        size: 12,
                        monospace: true,
                        color: p.fg,
                      ),
                    ),
                  ),
                ),
              ],
            ],
          ),
        ),
      ),
    );
  }

  Widget _criterion(FlintPalette p, GoalCriterion item, VoidCallback toggle) {
    final cursor = _busy ? SystemMouseCursors.basic : SystemMouseCursors.click;
    return MergeSemantics(
      child: Padding(
        padding: const EdgeInsets.symmetric(vertical: 2),
        child: Row(
          spacing: 4,
          children: [
            SizedBox.square(
              dimension: FlintButtonSize.compact.height,
              child: FlintFocusRing(
                child: Checkbox(
                  key: ValueKey('goal-check-${item.id}'),
                  mouseCursor: cursor,
                  overlayColor: const WidgetStatePropertyAll(
                    Colors.transparent,
                  ),
                  fillColor: WidgetStateProperty.resolveWith(
                    (states) =>
                        states.contains(WidgetState.selected) ? p.fg : p.active,
                  ),
                  checkColor: p.bg,
                  side: BorderSide.none,
                  shape: RoundedRectangleBorder(
                    borderRadius: BorderRadius.circular(5),
                  ),
                  materialTapTargetSize: MaterialTapTargetSize.shrinkWrap,
                  value: item.done,
                  onChanged: _busy ? null : (_) => toggle(),
                ),
              ),
            ),
            Expanded(
              child: MouseRegion(
                cursor: cursor,
                child: GestureDetector(
                  behavior: HitTestBehavior.opaque,
                  excludeFromSemantics: true,
                  onTap: _busy ? null : toggle,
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
    _form.currentState!.save();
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
      return _GoalField(
        fieldKey: ValueKey(key),
        initial: initial,
        hint: hint,
        limit: limit,
        enabled: !widget.busy,
        focusNode: title ? widget.titleFocus : null,
        onChanged: changed,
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

class _GoalField extends StatefulWidget {
  const _GoalField({
    required this.fieldKey,
    required this.initial,
    required this.hint,
    required this.limit,
    required this.enabled,
    required this.focusNode,
    required this.onChanged,
  });

  final Key fieldKey;
  final String initial;
  final String hint;
  final int limit;
  final bool enabled;
  final FocusNode? focusNode;
  final ValueChanged<String> onChanged;

  @override
  State<_GoalField> createState() => _GoalFieldState();
}

class _GoalFieldState extends State<_GoalField> {
  late final _controller = TextEditingController(text: widget.initial);
  final _focus = FocusNode();

  @override
  void initState() {
    super.initState();
    if (widget.focusNode != null || widget.initial.isEmpty) {
      (widget.focusNode ?? _focus).requestFocus();
    }
  }

  @override
  void dispose() {
    _controller.dispose();
    _focus.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return FormField<String>(
      onSaved: (_) => widget.onChanged(_controller.text),
      validator: (_) {
        final text = _controller.text.trim();
        if (text.isEmpty) return '请输入${widget.hint}';
        if (text.runes.length > widget.limit) {
          return '请控制在 ${widget.limit} 个字以内';
        }
        if (RegExp(r'[\x00-\x09\x0b\x0c\x0e-\x1f\x7f-\x9f]').hasMatch(text)) {
          return '请移除特殊控制字符';
        }
        return null;
      },
      builder: (field) => Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 4,
        children: [
          FlintFocusRing(
            child: FlintField(
              key: widget.fieldKey,
              controller: _controller,
              focusNode: widget.focusNode ?? _focus,
              enabled: widget.enabled,
              hint: widget.hint,
              radius: 8,
              fontSize: 13,
              onRail: true,
              outlined: true,
            ),
          ),
          if (field.errorText case final error?)
            Text(error, style: FlintText.style(size: 12, color: p.muted)),
        ],
      ),
    );
  }
}
