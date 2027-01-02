part of 'settings.dart';

// Keyed by workspace so a switch discards both the draft and pending replies.
class _WorkspaceMemories extends StatefulWidget {
  const _WorkspaceMemories({
    required super.key,
    required this.workspace,
    required this.onCommand,
  });

  final Workspace workspace;
  final Future<DesktopReply> Function(DesktopCommand) onCommand;

  @override
  State<_WorkspaceMemories> createState() => _WorkspaceMemoriesState();
}

class _WorkspaceMemoriesState extends State<_WorkspaceMemories> {
  final _title = TextEditingController();
  final _content = TextEditingController();
  final _titleFocus = FocusNode();
  final _contentFocus = FocusNode();
  List<WorkspaceMemory>? _notes;
  bool _busy = false;
  String? _error;
  int? _deleting;
  bool _editing = false;
  int? _editId;
  bool _enabled = true;
  bool _pinned = false;

  int get _workspaceId => widget.workspace.workspaceId;

  @override
  void initState() {
    super.initState();
    unawaited(_request());
  }

  @override
  void dispose() {
    _title.dispose();
    _content.dispose();
    _titleFocus.dispose();
    _contentFocus.dispose();
    super.dispose();
  }

  void _reset() {
    _editing = false;
    _deleting = null;
    _error = null;
    _title.clear();
    _content.clear();
  }

  Future<void> _request([DesktopCommand? change]) async {
    if (_busy) return;
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      if (change != null) {
        final reply = await widget.onCommand(change);
        if (!mounted) return;
        final accepted = switch (change) {
          DesktopCommandUpsertWorkspaceMemory(:final id) =>
            reply is DesktopReplyWorkspaceMemorySaved &&
                reply.workspaceId == _workspaceId &&
                (id == null || reply.memory.id == id),
          DesktopCommandDeleteWorkspaceMemory() =>
            reply is DesktopReplyAccepted,
          _ => false,
        };
        if (!accepted) throw const FormatException();
        // Re-read the host's redacted, ordered list. If that fails, retry
        // only the read, never the already accepted write.
        setState(() {
          _reset();
          _notes = null;
        });
      }
      final reply = await widget.onCommand(
        DesktopCommandListWorkspaceMemories(workspaceId: _workspaceId),
      );
      if (!mounted) return;
      if (reply is! DesktopReplyWorkspaceMemories ||
          reply.workspaceId != _workspaceId) {
        throw const FormatException();
      }
      _notes = reply.memories;
    } on BackendErrorRejected catch (e) {
      _error = e.reason;
    } on Object {
      _error = _notes == null ? '无法读取项目记忆' : '更改失败，请检查本地服务后重试';
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  void _edit([WorkspaceMemory? note]) {
    setState(() {
      _error = null;
      _deleting = null;
      _editing = true;
      _editId = note?.id;
      _title.text = note?.title ?? '';
      _content.text = note?.content ?? '';
      _enabled = note?.enabled ?? true;
      _pinned = note?.pinned ?? false;
    });
    _titleFocus.requestFocus();
  }

  void _save() {
    final title = _title.text.trim();
    final content = _content.text;
    if (title.isEmpty ||
        title.runes.length > 96 ||
        content.trim().isEmpty ||
        content.runes.length > 2048) {
      setState(() => _error = '请填写标题（最多 96 个字符）和内容（最多 2048 个字符）');
      return;
    }
    unawaited(
      _request(
        DesktopCommandUpsertWorkspaceMemory(
          workspaceId: _workspaceId,
          id: _editId,
          memory: WorkspaceMemoryDraft(
            title: title,
            content: content,
            pinned: _pinned,
            enabled: _enabled,
          ),
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final notes = _notes;
    final small = FlintText.style(size: 13, color: p.muted);
    return ListView(
      key: ValueKey(_editing),
      padding: const EdgeInsets.fromLTRB(28, 20, 28, 36),
      children: [
        _SectionHeader(
          title: widget.workspace.displayName,
          subtitle: '启用的记忆可能随本工作区的对话发送给模型，仅供参考。请勿填写敏感信息。',
          trailing: notes == null || _editing
              ? null
              : FlintButton(
                  icon: FlintGlyph.plus,
                  label: '添加记忆',
                  size: FlintButtonSize.toolbar,
                  disabledTooltip: notes.length >= 32
                      ? '每个工作区最多保存 32 条记忆'
                      : null,
                  onPressed: _busy || notes.length >= 32 ? null : _edit,
                ),
        ),
        if (notes == null) ...[
          Text(_error ?? '正在读取项目记忆…', style: small),
          if (!_busy)
            Align(
              alignment: Alignment.centerLeft,
              child: FlintButton(label: '重新读取', onPressed: _request),
            ),
        ] else if (_editing)
          _editor(small)
        else if (notes.isEmpty)
          const _EmptySettingsCard(
            title: '暂无项目记忆',
            subtitle: '可以记录构建步骤、项目约定或常见问题。',
          )
        else
          for (final note in notes) _row(note, p, small),
      ],
    );
  }

  Widget _editor(TextStyle small) => _SettingsCard(
    child: Column(
      spacing: 14,
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        _FormRow(
          label: '标题',
          child: FlintField(
            controller: _title,
            focusNode: _titleFocus,
            enabled: !_busy,
            hint: '例如「构建步骤」',
            onRail: true,
          ),
        ),
        _FormRow(
          label: '内容',
          child: FlintField(
            controller: _content,
            focusNode: _contentFocus,
            enabled: !_busy,
            hint: '记录项目细节',
            minLines: 3,
            maxLines: 6,
            onRail: true,
          ),
        ),
        _ToggleRow(
          title: '启用',
          subtitle: '关闭后保留记录，不再提供给模型。',
          value: _enabled,
          onChanged: _busy ? null : () => setState(() => _enabled = !_enabled),
        ),
        Divider(
          height: 1,
          thickness: 1,
          color: FlintPalette.of(context).divider,
        ),
        _ToggleRow(
          title: '置顶',
          subtitle: '上下文空间有限时优先使用。',
          value: _pinned,
          onChanged: _busy ? null : () => setState(() => _pinned = !_pinned),
        ),
        if (_error != null) Text(_error!, style: small),
        Wrap(
          alignment: WrapAlignment.end,
          spacing: 8,
          children: [
            FlintButton(
              label: '取消',
              onPressed: _busy ? null : () => setState(_reset),
            ),
            FlintButton(
              label: '保存记忆',
              primary: true,
              onPressed: _busy ? null : _save,
            ),
          ],
        ),
      ],
    ),
  );

  Widget _row(WorkspaceMemory note, FlintPalette p, TextStyle small) {
    final hidden = note.title == '[redacted]' && note.content == '[redacted]';
    final deleting = _deleting == note.id;
    return _SettingsCard(
      key: ValueKey(note.id),
      child: Row(
        spacing: 8,
        children: [
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              spacing: 4,
              children: [
                Text(
                  hidden ? '内容已隐藏' : note.title,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: FlintText.style(
                    size: 14,
                    weight: FontWeight.w600,
                    color: p.fg,
                  ),
                ),
                Text(
                  deleting
                      ? (_error ?? '删除后无法恢复')
                      : [
                          if (note.pinned) '置顶',
                          if (!note.enabled) '已停用',
                          if (!hidden) note.content else '仅可删除',
                        ].join(' · '),
                  maxLines: deleting ? null : 1,
                  overflow: deleting ? null : TextOverflow.ellipsis,
                  style: small,
                ),
              ],
            ),
          ),
          if (deleting) ...[
            FlintButton(
              label: '取消',
              onPressed: _busy ? null : () => setState(_reset),
            ),
            FlintButton(
              label: '确认删除',
              onPressed: _busy
                  ? null
                  : () => _request(
                      DesktopCommandDeleteWorkspaceMemory(
                        workspaceId: _workspaceId,
                        id: note.id,
                      ),
                    ),
            ),
          ] else ...[
            if (!hidden)
              FlintButton(
                icon: FlintGlyph.edit,
                tooltip: '编辑记忆',
                onPressed: _busy ? null : () => _edit(note),
              ),
            FlintButton(
              icon: FlintGlyph.trash,
              tooltip: '删除记忆',
              onPressed: _busy
                  ? null
                  : () => setState(() {
                      _deleting = note.id;
                      _error = null;
                    }),
            ),
          ],
        ],
      ),
    );
  }
}
