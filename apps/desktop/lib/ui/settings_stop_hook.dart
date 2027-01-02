part of 'settings.dart';

class _StopHookSection extends StatefulWidget {
  const _StopHookSection({
    required this.workspaces,
    required this.activeWorkspaceId,
    required this.onCommand,
  });

  final List<Workspace> workspaces;
  final int? activeWorkspaceId;
  final Future<DesktopReply> Function(DesktopCommand) onCommand;

  @override
  State<_StopHookSection> createState() => _StopHookSectionState();
}

class _StopHookSectionState extends State<_StopHookSection> {
  int? _workspaceId;
  bool _busy = false;
  String? _message;
  List<StopHookPresetInfo>? _results;
  StopHookPresetInfo? _saved;
  bool? _verifierRegistered;
  StopHookPresetInfo? _draft;
  final _scroll = ScrollController();
  final _program = TextEditingController();
  final _args = TextEditingController();
  final _timeout = TextEditingController();
  final _programFocus = FocusNode();
  final _argsFocus = FocusNode();
  final _timeoutFocus = FocusNode();

  @override
  void initState() {
    super.initState();
    final projects = widget.workspaces;
    if (projects.any((w) => w.workspaceId == widget.activeWorkspaceId)) {
      _workspaceId = widget.activeWorkspaceId;
    } else if (projects.length == 1) {
      _workspaceId = projects.single.workspaceId;
    }
    if (_workspaceId case final id?) {
      unawaited(_request(DesktopCommandGetStopHook(workspaceId: id)));
    }
  }

  @override
  void dispose() {
    _scroll.dispose();
    _program.dispose();
    _args.dispose();
    _timeout.dispose();
    _programFocus.dispose();
    _argsFocus.dispose();
    _timeoutFocus.dispose();
    super.dispose();
  }

  void _fill(StopHookPresetInfo? preset) {
    _draft = preset;
    _program.text = preset?.program ?? '';
    _args.text = preset?.args.join(' ') ?? '';
    _timeout.text = preset?.timeoutSecs.toString() ?? '';
  }

  void _choose(StopHookPresetInfo preset) {
    setState(() {
      _message = null;
      _fill(preset);
    });
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted || !_scroll.hasClients || _draft != preset) return;
      if (MediaQuery.disableAnimationsOf(context)) {
        _scroll.jumpTo(_scroll.position.maxScrollExtent);
        return;
      }
      unawaited(
        _scroll.animateTo(
          _scroll.position.maxScrollExtent,
          duration: const Duration(milliseconds: 180),
          curve: FlintMotion.easeOut,
        ),
      );
    });
  }

  void _selectWorkspace(int index) {
    final id = widget.workspaces[index].workspaceId;
    if (id == _workspaceId) return;
    setState(() {
      _workspaceId = id;
      _saved = null;
      _verifierRegistered = null;
      _results = null;
      _fill(null);
    });
    unawaited(_request(DesktopCommandGetStopHook(workspaceId: id)));
  }

  Future<void> _request(DesktopCommand command) async {
    final id = _workspaceId;
    setState(() {
      _busy = true;
      _message = null;
      if (command is DesktopCommandDetectStopHookPresets) _results = null;
    });
    try {
      final reply = await widget.onCommand(command);
      if (!mounted || id != _workspaceId) return;
      setState(() {
        if (reply is DesktopReplyStopHookPresets) {
          _results = reply.presets;
          if (_draft != null && !reply.presets.any((p) => p.id == _draft!.id)) {
            _fill(null);
            _message = '原预设已不可用，请检查项目目录或重新选择。';
          }
        } else if (reply is DesktopReplyStopHook) {
          _saved = reply.preset;
          _verifierRegistered = reply.verifierRegistered;
          _fill(_saved);
          if (command is DesktopCommandSaveStopHook) _message = '已保存验证预设';
          if (command is DesktopCommandClearStopHook) _message = '已关闭验证预设';
        }
      });
    } on BackendErrorRejected catch (e) {
      if (mounted && id == _workspaceId) setState(() => _message = e.reason);
    } on Object {
      if (mounted && id == _workspaceId) {
        setState(() => _message = '无法访问项目验证设置，请检查本地服务');
      }
    } finally {
      if (mounted && id == _workspaceId) setState(() => _busy = false);
    }
  }

  void _save() {
    final secs = int.tryParse(_timeout.text.trim(), radix: 10);
    if (secs == null || secs < 1 || secs > 3600) {
      setState(() => _message = '超时时间应为 1 至 3600 秒');
      return;
    }
    unawaited(
      _request(
        DesktopCommandSaveStopHook(
          workspaceId: _workspaceId!,
          presetId: _draft!.id,
          timeoutSecs: secs,
        ),
      ),
    );
  }

  String _title(StopHookPresetInfo preset) {
    final name = switch (preset.stack) {
      'rust' => 'Rust',
      'node' => 'Node.js',
      'python' => 'Python',
      'flutter' => 'Flutter',
      'go' => 'Go',
      _ => preset.labelZh,
    };
    return '$name · ${[preset.program, ...preset.args].join(' ')}';
  }

  Widget _suggestions(List<StopHookPresetInfo> results, TextStyle note) {
    if (results.isEmpty) {
      return Text('未在项目根目录及两层子目录中找到验证预设。', style: note);
    }
    return ConstrainedBox(
      constraints: const BoxConstraints(maxHeight: 240),
      child: ListView.separated(
        primary: false,
        shrinkWrap: true,
        itemCount: results.length,
        separatorBuilder: (_, _) => const SizedBox(height: 8),
        itemBuilder: (context, index) {
          final preset = results[index];
          return Wrap(
            spacing: 12,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              FlintButton(
                size: FlintButtonSize.toolbar,
                label: _title(preset),
                tooltip: '填充预设。${preset.descriptionZh}',
                selected: _draft?.id == preset.id,
                onPressed: _busy ? null : () => _choose(preset),
              ),
              Text(
                '${preset.timeoutSecs} 秒 · ${preset.relativeWorkdir}',
                style: note,
              ),
            ],
          );
        },
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final note = FlintText.style(size: 13, color: p.muted, height: 1.5);
    final projects = widget.workspaces;
    final index = projects.indexWhere((w) => w.workspaceId == _workspaceId);
    return ListView(
      controller: _scroll,
      padding: const EdgeInsets.fromLTRB(28, 24, 28, 36),
      children: [
        const _SectionHeader(
          title: '任务结束前验证',
          subtitle: '预设默认关闭，点击后仅填充到表单，保存后生效。检测只查看项目文件名，不会运行脚本。',
        ),
        if (projects.isEmpty)
          const _EmptySettingsCard(
            title: '尚未添加工作区',
            subtitle: '请先添加项目，再检测验证预设。',
          )
        else
          _SettingsCard(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              spacing: 10,
              children: [
                _FormRow(
                  label: '工作区',
                  child: FlintPopoverMenu(
                    label: index < 0 ? '选择工作区' : projects[index].displayName,
                    options: [
                      for (final project in projects) project.displayName,
                    ],
                    index: index,
                    expand: true,
                    onSelected: _busy ? null : _selectWorkspace,
                  ),
                ),
                if (_saved case final saved?) ...[
                  Text(
                    '已保存 · ${_title(saved)} · ${saved.timeoutSecs} 秒 · ${saved.relativeWorkdir}',
                    style: note,
                  ),
                  FlintButton(
                    size: FlintButtonSize.toolbar,
                    label: '关闭已保存的预设',
                    onPressed: _busy || index < 0
                        ? null
                        : () => unawaited(
                            _request(
                              DesktopCommandClearStopHook(
                                workspaceId: _workspaceId!,
                              ),
                            ),
                          ),
                  ),
                ],
                FlintButton(
                  icon: FlintGlyph.search,
                  tonal: true,
                  label: '检测项目验证预设',
                  onPressed: _busy || index < 0
                      ? null
                      : () => unawaited(
                          _request(
                            DesktopCommandDetectStopHookPresets(
                              workspaceId: projects[index].workspaceId,
                            ),
                          ),
                        ),
                ),
                if (_results case final results?) ...[
                  if (results.isNotEmpty)
                    Text('点击命令填充预设，再确认项目目录和超时时间。', style: note),
                  _suggestions(results, note),
                ],
              ],
            ),
          ),
        if (_draft case final preset? when index >= 0)
          _SettingsCard(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 12,
              children: [
                Text(
                  preset.descriptionZh,
                  style: FlintText.style(size: 14, color: p.fg),
                ),
                _FormRow(
                  label: '相对目录',
                  child: Text(
                    preset.relativeWorkdir == '.'
                        ? '项目根目录'
                        : preset.relativeWorkdir,
                    style: note,
                  ),
                ),
                _FormRow(
                  label: '程序',
                  child: FlintField(
                    controller: _program,
                    focusNode: _programFocus,
                    enabled: false,
                  ),
                ),
                _FormRow(
                  label: '参数',
                  child: FlintField(
                    controller: _args,
                    focusNode: _argsFocus,
                    enabled: false,
                    hint: '无',
                  ),
                ),
                _FormRow(
                  label: '超时（秒）',
                  child: FlintField(
                    controller: _timeout,
                    focusNode: _timeoutFocus,
                    enabled: !_busy,
                    onRail: true,
                  ),
                ),
                Text(
                  _verifierRegistered == false
                      ? '此工作区尚未注册验证程序。可以保存预设，注册后才能运行，每次运行仍需审批。'
                      : '仅供能识别预设参数的受信验证程序使用，每次运行仍需审批。',
                  style: note,
                ),
                Align(
                  alignment: Alignment.centerLeft,
                  child: FlintButton(
                    label: '保存验证预设',
                    primary: true,
                    onPressed: _busy ? null : _save,
                  ),
                ),
              ],
            ),
          ),
        if (_message case final message?) Text(message, style: note),
      ],
    );
  }
}
