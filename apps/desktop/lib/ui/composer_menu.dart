part of 'composer.dart';

enum SlashCommand {
  goal('设定本会话目标', FlintGlyph.plan),
  newChat('新建会话', FlintGlyph.plus),
  mode('切换协作模式', FlintGlyph.chevronsUpDown),
  model('切换模型', FlintGlyph.spark),
  diff('查看文件变更', FlintGlyph.diff),
  skills('查看本地技能', FlintGlyph.spark);

  const SlashCommand(this.title, this.icon);
  final String title;
  final FlintGlyph icon;
  String get token => this == newChat ? '/new' : '/$name';
}

typedef _ModelChoice = ({String label, VoidCallback select});

class _ComposerMenu extends StatefulWidget {
  const _ComposerMenu({
    super.key,
    required this.composer,
    required this.onCompact,
    required this.compactDisabledTooltip,
    required this.modeDisabledTooltip,
    required this.modelDisabledTooltip,
    required this.modelChoices,
    required this.selectedModel,
  });
  final FlintComposer composer;
  final VoidCallback onCompact;
  final String? compactDisabledTooltip;
  final String? modeDisabledTooltip;
  final String? modelDisabledTooltip;
  final List<_ModelChoice> modelChoices;
  final int selectedModel;

  @override
  State<_ComposerMenu> createState() => _ComposerMenuState();
}

class _Suggestion {
  const _Suggestion({
    required this.id,
    required this.label,
    required this.icon,
    required this.apply,
    this.group,
    this.tooltip,
  });

  final String id;
  final String label;
  final FlintGlyph icon;
  final VoidCallback apply;
  final String? group;
  final String? tooltip;
}

class _ComposerMenuState extends State<_ComposerMenu> {
  static const _gap = 4.0;
  static final _height = FlintButtonSize.compact.height + _gap;
  final _scroll = ScrollController();
  FlintComposer get composer => widget.composer;
  Timer? _delay;
  int _revision = 0;
  String? _selectedId;
  TextRange? _token;
  bool _slash = false;
  bool _wholeDraft = false;
  String _query = '';
  SlashCommand? _submenu;
  int _pending = 0;
  bool _inserting = false;
  TextEditingValue _previous = TextEditingValue.empty;
  TextEditingValue? _replacedSelection;
  String? _notice;
  List<WorkspaceFileEntry> _files = const [];
  List<SkillMeta> _skills = const [];
  List<PromptSnippet> _snippets = const [];
  List<_Suggestion> _snippetRows = const [];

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
        old.snippetStore != composer.snippetStore ||
        old.selectedWorkspace?.workspaceId !=
            composer.selectedWorkspace?.workspaceId ||
        old.session != composer.session) {
      _dismiss();
      _replacedSelection = null;
      _previous = TextEditingValue.empty;
      _read();
    } else if (old.promptTemplates != composer.promptTemplates) {
      _revealAfterUpdate();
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
    _slash = false;
    _wholeDraft = false;
    _query = '';
    _submenu = null;
    _pending = 0;
    _notice = null;
    _token = null;
    _selectedId = null;
    _files = const [];
    _skills = const [];
    _snippets = const [];
    _snippetRows = const [];
  }

  void _trackSelection(TextEditingValue value) {
    final previous = _previous;
    _previous = value;
    final selection = value.selection;
    final text = value.text;
    // Remember a selection replaced by a literal slash. The query itself
    // must never become the value of {{selection}}.
    final old = previous.selection;
    if (old.isValid &&
        !old.isCollapsed &&
        selection.end == old.start + 1 &&
        text == previous.text.replaceRange(old.start, old.end, '/')) {
      _replacedSelection = previous;
    }
    if (_replacedSelection case final source?) {
      final start = source.selection.start;
      if (!selection.isCollapsed ||
          selection.end <= start ||
          !text.startsWith('/', start) ||
          text.substring(0, start) != source.text.substring(0, start) ||
          text.substring(selection.end) !=
              source.text.substring(source.selection.end)) {
        _replacedSelection = null;
      }
    }
  }

  void _read() {
    final value = composer.controller.value;
    _trackSelection(value);
    final selection = value.selection;
    final text = value.text;
    if (!selection.isValid ||
        !selection.isCollapsed ||
        isComposingText(value)) {
      _dismiss();
      return;
    }
    final end = selection.extentOffset;
    final start = end == 0 ? -1 : text.lastIndexOf('/', end - 1);
    if (start >= 0 &&
        (start == 0 ||
            start == _replacedSelection?.selection.start ||
            RegExp(r'\s').hasMatch(text[start - 1])) &&
        !text.substring(start, end).contains(RegExp(r'\s'))) {
      final whole =
          start == 0 && end == text.length && _replacedSelection == null;
      final starting =
          !_slash || _token?.start != start || whole != _wholeDraft;
      if (starting) _dismiss();
      _token = TextRange(start: start, end: end);
      _slash = true;
      _wholeDraft = whole;
      _query = text.substring(start + 1, end).toLowerCase();
      _filterSnippets();
      _submenu = null;
      _selectedId = null;
      if (starting) {
        _pending++;
        unawaited(_loadSnippets(_revision));
        if (_wholeDraft && composer.command != null) {
          _pending++;
          unawaited(_loadSkills(_revision));
        }
      }
    } else {
      _replacedSelection = null;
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
      _pending++;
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
        _pending--;
        _files = reply.entries;
        if (_files.isEmpty) _notice = '没有匹配的文件或目录';
      });
    } on Object {
      if (!mounted || revision != _revision) return;
      setState(() {
        _pending--;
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
        _skills = reply.skills;
      }
    } on Object {
      // Built-in commands and templates remain available offline.
    } finally {
      if (mounted && revision == _revision) setState(() => _pending--);
    }
  }

  Future<void> _loadSnippets(int revision) async {
    try {
      final library = await composer.snippetStore.load();
      if (mounted && revision == _revision) {
        _snippets = library.items;
        _filterSnippets();
        _revealAfterUpdate();
      }
    } on Object {
      // A local store failure must not block commands or workspace templates.
    } finally {
      if (mounted && revision == _revision) setState(() => _pending--);
    }
  }

  bool _matches(String value) =>
      _query.isEmpty || value.toLowerCase().contains(_query);

  // Searching the full library can touch up to 1 MB. Do it on query or data
  // changes only, never during layout or while moving through the results.
  void _filterSnippets() {
    _snippetRows = [
      for (final (index, snippet) in _snippets.indexed)
        if (_matches('提示模板') ||
            _matches(snippet.title) ||
            _matches(snippet.category) ||
            _matches(snippet.id ?? '') ||
            _matches(snippet.body))
          _Suggestion(
            group: '提示模板',
            id: 'slash-snippet-${snippet.id ?? '#$index'}',
            label: '${snippet.title} · ${snippet.category}',
            tooltip: snippet.body.length > 200
                ? '${snippet.body.substring(0, 200)}…'
                : snippet.body,
            icon: FlintGlyph.quote,
            apply: () => unawaited(_insertSnippet(snippet)),
          ),
    ];
  }

  void _replace(String replacement, {bool dismiss = true, TextRange? target}) {
    final range = target ?? _token;
    final value = composer.controller.value;
    if (range == null || isComposingText(value)) return;
    _replacedSelection = null;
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

  Future<void> _insertSnippet(PromptSnippet snippet) async {
    if (_inserting || _token == null) return;
    // Leave the original selection in the editor while collecting variables.
    // Cancel and native undo can then return to the user's text.
    final source = _replacedSelection;
    if (source != null) composer.controller.value = source;
    final before = composer.controller.value;
    final revision = _revision;
    _inserting = true;
    try {
      final text = await expandPromptSnippet(
        context,
        snippet: snippet,
        selection: source?.selection.textInside(source.text) ?? '',
        file: composer.activeFile,
      );
      if (!mounted ||
          revision != _revision ||
          composer.controller.value != before) {
        return;
      }
      if (text != null) {
        _replace(text, target: source?.selection);
      } else {
        composer.focusNode.requestFocus();
      }
    } finally {
      _inserting = false;
    }
  }

  void _run(SlashCommand command) {
    if (command == SlashCommand.mode ||
        (command == SlashCommand.model && widget.modelChoices.isNotEmpty)) {
      setState(() {
        _submenu = command;
        _selectedId = null;
      });
      if (_scroll.hasClients) _scroll.jumpTo(0);
      return;
    }
    _replace('');
    composer.onSlash?.call(command);
  }

  List<_Suggestion> get _options {
    if (_token == null) return const [];
    if (!_slash) {
      return [
        for (final file in _files)
          _Suggestion(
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
    if (_submenu == SlashCommand.model) {
      return [
        for (final (i, choice) in widget.modelChoices.indexed)
          _Suggestion(
            id: 'model-$i',
            icon: widget.selectedModel == i
                ? FlintGlyph.check
                : FlintGlyph.spark,
            label: choice.label,
            apply: () {
              _replace('');
              choice.select();
            },
          ),
        _Suggestion(
          id: 'model-settings',
          icon: FlintGlyph.settings,
          label: '管理模型与厂商…',
          apply: () {
            _replace('');
            composer.onOpenSettings();
          },
        ),
      ];
    }
    if (_submenu == SlashCommand.mode) {
      final canPlan =
          composer.settings.resolveModel(composer.settings.routing.planner) !=
          null;
      return [
        _Suggestion(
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
            _Suggestion(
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
    return [
      if (_wholeDraft && ('compact'.startsWith(_query) || _matches('压缩上下文')))
        _Suggestion(
          group: '内置命令',
          id: 'slash-compact',
          label: composer.useCli || composer.session?.command == null
              ? '/compact  请先打开模型会话'
              : '/compact  压缩上下文',
          icon: FlintGlyph.bolt,
          apply: widget.onCompact,
        ),
      for (final action in SlashCommand.values)
        if (_wholeDraft &&
            composer.onSlash != null &&
            (_matches(action.token) || _matches(action.title)))
          _Suggestion(
            group: '内置命令',
            id: 'slash-${action.name}',
            label: '${action.token}   ${action.title}',
            icon: action.icon,
            apply: () => _run(action),
          ),
      for (final template in composer.promptTemplates)
        if (_matches(template.name) || _matches('提示模板'))
          _Suggestion(
            group: '提示模板',
            id: 'slash-tpl-${template.name}',
            label:
                '/${template.name} · ${template.workspaceId == null ? '用户' : '工作区'}',
            icon: FlintGlyph.quote,
            apply: () => _replace(template.content),
          ),
      ..._snippetRows,
      for (final skill in _skills)
        if (_wholeDraft &&
            skill.enabled &&
            (_matches('skill:${skill.name}') ||
                _matches(skill.description) ||
                _matches('本地技能')))
          _Suggestion(
            group: '本地技能',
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
    if (_submenu == SlashCommand.mode || id == 'slash-mode') {
      return widget.modeDisabledTooltip;
    }
    if (_submenu == SlashCommand.model || id == 'slash-model') {
      return widget.modelDisabledTooltip;
    }
    return null;
  }

  int _selectedIndex(List<_Suggestion> items) => _selectedId == null
      ? 0
      : math.max(0, items.indexWhere((item) => item.id == _selectedId));

  bool handle(LogicalKeyboardKey key) {
    if (_token == null) return false;
    if (key == LogicalKeyboardKey.escape) {
      if (_replacedSelection case final source?) {
        composer.controller.value = source;
      }
      setState(_dismiss);
      return true;
    }
    final choose =
        key == LogicalKeyboardKey.enter ||
        key == LogicalKeyboardKey.numpadEnter ||
        key == LogicalKeyboardKey.tab;
    if (!choose &&
        key != LogicalKeyboardKey.arrowDown &&
        key != LogicalKeyboardKey.arrowUp) {
      return false;
    }
    final items = _options;
    if (items.isEmpty) return (_pending > 0 || _browseTemplates) && choose;
    final current = _selectedIndex(items);
    if (choose) {
      final item = items[current];
      if (_disabledReason(item.id) != null) return true;
      if (item.id == 'slash-compact' && key == LogicalKeyboardKey.tab) {
        // Keep the row open so Enter or a click can run the completed command.
        _replace('/compact', dismiss: false);
      } else {
        item.apply();
      }
      return true;
    }
    final next =
        (current + (key == LogicalKeyboardKey.arrowDown ? 1 : -1)) %
        items.length;
    setState(() => _selectedId = items[next].id);
    _reveal(next);
    return true;
  }

  // A delayed library or workspace reply can shift the selected skill.
  void _revealAfterUpdate() {
    if (_selectedId == null) return;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted && _selectedId != null) _reveal(_selectedIndex(_options));
    });
  }

  void _reveal(int index) {
    if (_scroll.hasClients) {
      final top = index * _height;
      final bottom = top + _height - _scroll.position.viewportDimension;
      _scroll.jumpTo(_scroll.offset.clamp(bottom, top));
    }
  }

  bool get _browseTemplates => _slash && (_query == '模板' || _query == '提示模板');

  Widget _option(_Suggestion item, bool selected) {
    final reason = _disabledReason(item.id);
    final button = FlintButton(
      key: ValueKey(item.id),
      label: item.label,
      icon: item.icon,
      tooltip: item.tooltip ?? item.label,
      selected: selected,
      alignment: Alignment.centerLeft,
      size: FlintButtonSize.compact,
      disabledTooltip: reason,
      showLockBadge: reason != null,
      onPressed: reason == null ? item.apply : null,
    );
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: _gap / 2),
      child: Semantics(
        selected: selected,
        label: item.group,
        child: selected
            ? FlintFocusRing(focusNode: composer.focusNode, child: button)
            : button,
      ),
    );
  }

  // The first six visible rows can all be commands. Keep the group names
  // visible alongside the single scrollable list, including its offscreen rows.
  Widget _groups(Map<String, int> starts, List<_Suggestion> items, int active) {
    if (starts.length == 1) {
      return SizedBox(
        height: _height,
        child: Center(
          child: Text(
            starts.keys.single,
            style: FlintText.style(
              size: 12,
              color: FlintPalette.of(context).muted,
            ),
          ),
        ),
      );
    }
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        for (final entry in starts.entries)
          Padding(
            padding: const EdgeInsets.symmetric(vertical: _gap / 2),
            child: FlintButton(
              label: entry.key,
              size: FlintButtonSize.compact,
              selected: entry.key == items[active].group,
              onPressed: () {
                setState(() => _selectedId = items[entry.value].id);
                if (_scroll.hasClients) {
                  _scroll.jumpTo(
                    math.min(
                      entry.value * _height,
                      _scroll.position.maxScrollExtent,
                    ),
                  );
                }
                composer.focusNode.requestFocus();
              },
            ),
          ),
      ],
    );
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final items = _options;
    final active = _selectedIndex(items);
    final starts = <String, int>{
      for (final (i, item) in items.indexed)
        if (item.group != null && (i == 0 || items[i - 1].group != item.group))
          item.group!: i,
    };
    final notice = _browseTemplates && _pending == 0
        ? '请在设置的「常用提示模板」中添加模板。'
        : _notice;
    final radius = BorderRadius.circular(12);
    const groupWidth = 78.0;
    return FlintAccordion(
      expanded: items.isNotEmpty || notice != null,
      child: Align(
        alignment: Alignment.centerLeft,
        child: TextFieldTapRegion(
          child: Container(
            width:
                FlintButtonSize.compact.maxWidth +
                8 +
                (starts.isEmpty ? 0 : groupWidth + _gap),
            padding: const EdgeInsets.all(4),
            decoration: BoxDecoration(color: p.popover, borderRadius: radius),
            foregroundDecoration: ShapeDecoration(
              shape: RoundedRectangleBorder(
                borderRadius: radius,
                side: BorderSide(
                  color: p.fg.withValues(alpha: .065),
                  width: .6,
                ),
              ),
            ),
            child: items.isEmpty
                ? Padding(
                    padding: const EdgeInsets.all(8),
                    child: Text(
                      notice ?? '',
                      style: FlintText.style(size: 13, color: p.muted),
                    ),
                  )
                // Keep the caret, IME and sole keyboard tab stop in the editor.
                : ExcludeFocus(
                    child: SizedBox(
                      height: math.min(
                        math.min(items.length, 6) * _height,
                        math.max(
                          starts.length * _height,
                          MediaQuery.sizeOf(context).height * .28,
                        ),
                      ),
                      child: Row(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        spacing: _gap,
                        children: [
                          if (starts.isNotEmpty)
                            SizedBox(
                              width: groupWidth,
                              child: _groups(starts, items, active),
                            ),
                          Expanded(
                            child: ListView.builder(
                              controller: _scroll,
                              itemExtent: _height,
                              itemCount: items.length,
                              itemBuilder: (context, i) =>
                                  _option(items[i], i == active),
                            ),
                          ),
                        ],
                      ),
                    ),
                  ),
          ),
        ),
      ),
    );
  }
}
