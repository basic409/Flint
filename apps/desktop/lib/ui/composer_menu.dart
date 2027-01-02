part of 'composer.dart';

enum SlashCommand {
  goal('设定本会话目标', FlintGlyph.plan),
  newChat('新建会话', FlintGlyph.plus),
  mode('切换协作模式', FlintGlyph.chevronsUpDown),
  diff('查看文件变更', FlintGlyph.diff),
  skills('查看本地技能', FlintGlyph.spark);

  const SlashCommand(this.title, this.icon);
  final String title;
  final FlintGlyph icon;
  String get token => this == newChat ? '/new' : '/$name';
}

class _ComposerMenu extends StatefulWidget {
  const _ComposerMenu({
    super.key,
    required this.composer,
    required this.onCompact,
    required this.compactDisabledTooltip,
    required this.modeDisabledTooltip,
  });
  final FlintComposer composer;
  final VoidCallback onCompact;
  final String? compactDisabledTooltip;
  final String? modeDisabledTooltip;

  @override
  State<_ComposerMenu> createState() => _ComposerMenuState();
}

typedef _Suggestion = ({
  String id,
  String label,
  FlintGlyph icon,
  VoidCallback apply,
});

class _ComposerMenuState extends State<_ComposerMenu> {
  static const _gap = 4.0;
  static final _height = FlintButtonSize.compact.height + _gap;
  final _scroll = ScrollController();
  FlintComposer get composer => widget.composer;
  Timer? _delay;
  int _revision = 0;
  int _selected = 0;
  TextRange? _token;
  bool _slash = false;
  bool _modes = false;
  bool _waiting = false;
  String? _notice;
  List<WorkspaceFileEntry> _files = const [];
  List<SkillMeta> _skills = const [];

  @override
  void initState() {
    super.initState();
    composer.controller.addListener(_changed);
    _read();
  }

  @override
  void didUpdateWidget(_ComposerMenu oldWidget) {
    super.didUpdateWidget(oldWidget);
    final old = oldWidget.composer;
    if (old.controller != composer.controller) {
      old.controller.removeListener(_changed);
      composer.controller.addListener(_changed);
    }
    if (old.controller != composer.controller ||
        old.selectedWorkspace?.workspaceId !=
            composer.selectedWorkspace?.workspaceId ||
        old.session != composer.session) {
      _dismiss();
      _read();
    }
  }

  @override
  void dispose() {
    _delay?.cancel();
    composer.controller.removeListener(_changed);
    _scroll.dispose();
    super.dispose();
  }

  void _changed() => setState(_read);

  void _dismiss() {
    _revision++;
    _delay?.cancel();
    _modes = _slash = _waiting = false;
    _notice = null;
    _token = null;
    _selected = 0;
    _files = const [];
    _skills = const [];
  }

  void _read() {
    final value = composer.controller.value;
    final selection = value.selection;
    if (!selection.isValid ||
        !selection.isCollapsed ||
        isComposingText(value)) {
      _dismiss();
      return;
    }
    final end = selection.extentOffset;
    final text = value.text;
    if (text.startsWith('/') &&
        end == text.length &&
        !text.contains(RegExp(r'\s'))) {
      final starting = !_slash;
      if (starting) _dismiss();
      _token = TextRange(start: 0, end: end);
      _slash = true;
      _modes = false;
      _selected = 0;
      if (starting && composer.command != null) {
        _waiting = true;
        unawaited(_loadSkills(_revision));
      }
    } else {
      _dismiss();
      final workspace = composer.selectedWorkspace?.workspaceId;
      if (workspace == null ||
          composer.command == null ||
          composer.onMention == null ||
          end == 0) {
        return;
      }
      final start = text.lastIndexOf('@', end - 1);
      if (start < 0 ||
          (start > 0 && RegExp(r'[\w.+@-]').hasMatch(text[start - 1]))) {
        return;
      }
      final query = text.substring(start + 1, end);
      if (query.contains(RegExp(r'\s'))) return;
      _token = TextRange(start: start, end: end);
      _waiting = true;
      final revision = _revision;
      _delay = Timer(
        const Duration(milliseconds: 160),
        () => _search(workspace, query, revision),
      );
    }
    if (_scroll.hasClients) _scroll.jumpTo(0);
  }

  Future<void> _search(int workspace, String query, int revision) async {
    try {
      final reply = await composer.command!(
        DesktopCommandListWorkspaceFiles(
          workspaceId: workspace,
          query: query,
          limit: 24,
        ),
      );
      if (!mounted || revision != _revision) return;
      if (reply is! DesktopReplyWorkspaceFiles) throw const FormatException();
      setState(() {
        _waiting = false;
        _files = reply.entries;
        if (_files.isEmpty) _notice = '没有匹配的文件或目录';
      });
    } on Object {
      if (!mounted || revision != _revision) return;
      setState(() {
        _waiting = false;
        _notice = '无法检索工作区，请重试';
      });
    }
  }

  Future<void> _loadSkills(int revision) async {
    try {
      final reply = await composer.command!(
        DesktopCommandListSkills(
          workspaceId: composer.selectedWorkspace?.workspaceId,
        ),
      );
      if (mounted && revision == _revision && reply is DesktopReplySkills) {
        setState(() => _skills = reply.skills);
      }
    } on Object {
      // Built-in commands and templates remain available offline.
    } finally {
      if (mounted && revision == _revision) _waiting = false;
    }
  }

  void _replace(String replacement, {bool dismiss = true}) {
    final range = _token;
    final value = composer.controller.value;
    if (range == null || isComposingText(value)) return;
    composer.controller.value = value
        .replaced(range, replacement)
        .copyWith(
          selection: TextSelection.collapsed(
            offset: range.start + replacement.length,
          ),
          composing: TextRange.empty,
        );
    if (dismiss) setState(_dismiss);
    composer.focusNode.requestFocus();
  }

  void _run(SlashCommand command) {
    if (command == SlashCommand.mode) {
      setState(() {
        _modes = true;
        _selected = 0;
      });
      if (_scroll.hasClients) _scroll.jumpTo(0);
      return;
    }
    _replace('');
    composer.onSlash?.call(command);
  }

  List<_Suggestion> get _options {
    final range = _token;
    if (range == null) return const [];
    if (!_slash) {
      return [
        for (final file in _files)
          (
            id: 'mention-${file.relativePath}',
            label: file.relativePath,
            icon: file.isDir ? FlintGlyph.folder : FlintGlyph.fileCode,
            apply: () {
              _replace('');
              composer.onMention!(
                '${file.relativePath}${file.isDir ? '/' : ''}',
              );
            },
          ),
      ];
    }
    if (_modes) {
      final canPlan =
          composer.settings.resolveModel(composer.settings.routing.planner) !=
          null;
      return [
        (
          id: 'mode-planner',
          icon: FlintGlyph.plan,
          label: composer.orchestrating
              ? '切换到单模型执行'
              : canPlan
              ? '切换到编排协作'
              : '前往设置配置编排模型',
          apply: () {
            _replace('');
            if (canPlan || composer.orchestrating) {
              composer.onToggleOrchestration(!composer.orchestrating);
            } else {
              composer.onSlash?.call(SlashCommand.mode);
            }
          },
        ),
        if (composer.selectedWorkspace != null &&
            !composer.useCli &&
            composer.onSelectApprovalMode != null &&
            (composer.approvalMode == AgentMode.sandboxAuto ||
                composer.approvalMode == AgentMode.fullAuto))
          for (final mode in [AgentMode.sandboxAuto, AgentMode.fullAuto])
            (
              id: 'mode-${mode.name}',
              icon: FlintGlyph.shield,
              label: mode == AgentMode.sandboxAuto
                  ? '受控审批 · 敏感操作需确认'
                  : '自主执行 · 工作区内自动运行',
              apply: () {
                _replace('');
                composer.onSelectApprovalMode!(mode);
              },
            ),
      ];
    }
    final query = composer.controller.text.substring(1).toLowerCase();
    bool matches(String name) => name.toLowerCase().contains(query);
    return [
      if ('compact'.startsWith(query))
        (
          id: 'slash-compact',
          label: composer.useCli || composer.session?.command == null
              ? '/compact  请先打开模型会话'
              : '/compact  压缩上下文',
          icon: FlintGlyph.bolt,
          apply: widget.onCompact,
        ),
      for (final action in SlashCommand.values)
        if (matches(action.token) && composer.onSlash != null)
          (
            id: 'slash-${action.name}',
            label: '${action.token}   ${action.title}',
            icon: action.icon,
            apply: () => _run(action),
          ),
      for (final template in composer.promptTemplates)
        if (template.name.toLowerCase() != 'compact' && matches(template.name))
          (
            id: 'slash-tpl-${template.name}',
            label: '/${template.name}',
            icon: FlintGlyph.quote,
            apply: () => _replace(template.content),
          ),
      for (final skill in _skills)
        if (skill.enabled && matches('skill:${skill.name}'))
          (
            id: 'slash-skill-${skill.name}',
            label:
                '/skill:${skill.name}   ${skill.source == SkillSource.workspace ? '工作区' : '用户'} · ${skill.description}',
            icon: FlintGlyph.spark,
            apply: () {
              final token = RegExp(r'[\s"]').hasMatch(skill.name)
                  ? jsonEncode(skill.name)
                  : skill.name;
              _replace('/skill:$token ');
            },
          ),
    ];
  }

  String? _disabledReason(String id) {
    if (id == 'slash-compact') return widget.compactDisabledTooltip;
    if (_modes || id == 'slash-mode') return widget.modeDisabledTooltip;
    return null;
  }

  bool handle(LogicalKeyboardKey key) {
    if (_token == null) return false;
    if (key == LogicalKeyboardKey.escape) {
      setState(_dismiss);
      return true;
    }
    final items = _options;
    final choose =
        key == LogicalKeyboardKey.enter ||
        key == LogicalKeyboardKey.numpadEnter ||
        key == LogicalKeyboardKey.tab;
    if (items.isEmpty) return _waiting && choose;
    if (choose) {
      final item = items[_selected % items.length];
      if (_disabledReason(item.id) != null) return true;
      if (item.id == 'slash-compact' && key == LogicalKeyboardKey.tab) {
        // Keep the row open so Enter or a click can run the completed command.
        _replace('/compact', dismiss: false);
      } else {
        item.apply();
      }
      return true;
    }
    if (key != LogicalKeyboardKey.arrowDown &&
        key != LogicalKeyboardKey.arrowUp) {
      return false;
    }
    setState(
      () => _selected =
          (_selected + (key == LogicalKeyboardKey.arrowDown ? 1 : -1)) %
          items.length,
    );
    if (_scroll.hasClients) {
      final top = _selected * _height;
      final bottom = top + _height - _scroll.position.viewportDimension;
      _scroll.jumpTo(_scroll.offset.clamp(bottom, top));
    }
    return true;
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final items = _options;
    return FlintAccordion(
      expanded: items.isNotEmpty || _notice != null,
      child: Align(
        alignment: Alignment.centerLeft,
        child: TextFieldTapRegion(
          child: Container(
            width: FlintButtonSize.compact.maxWidth + 8,
            padding: const EdgeInsets.all(4),
            decoration: BoxDecoration(
              color: p.popover,
              borderRadius: BorderRadius.circular(12),
            ),
            child: items.isEmpty
                ? Padding(
                    padding: const EdgeInsets.all(8),
                    child: Text(
                      _notice ?? '',
                      style: FlintText.style(size: 13, color: p.muted),
                    ),
                  )
                : SizedBox(
                    height: math.min(
                      items.length * _height,
                      math.min(
                        6 * _height,
                        MediaQuery.sizeOf(context).height * .28,
                      ),
                    ),
                    child: ListView.builder(
                      controller: _scroll,
                      itemExtent: _height,
                      itemCount: items.length,
                      itemBuilder: (context, index) {
                        final item = items[index];
                        final reason = _disabledReason(item.id);
                        final selected = index == _selected % items.length;
                        final button = FlintButton(
                          key: ValueKey(item.id),
                          label: item.label,
                          icon: item.icon,
                          tooltip: item.label,
                          selected: selected,
                          alignment: Alignment.centerLeft,
                          size: FlintButtonSize.compact,
                          disabledTooltip: reason,
                          showLockBadge: reason != null,
                          onPressed: reason == null ? item.apply : null,
                        );
                        // Arrow keys move the active option while the editor
                        // keeps the caret, IME and sole keyboard tab stop.
                        return Padding(
                          padding: const EdgeInsets.symmetric(
                            vertical: _gap / 2,
                          ),
                          child: ExcludeFocus(
                            child: Semantics(
                              selected: selected,
                              child: selected
                                  ? FlintFocusRing(
                                      focusNode: composer.focusNode,
                                      child: button,
                                    )
                                  : button,
                            ),
                          ),
                        );
                      },
                    ),
                  ),
          ),
        ),
      ),
    );
  }
}
