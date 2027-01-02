part of 'settings.dart';

class _PluginsSection extends StatefulWidget {
  const _PluginsSection({
    required this.workspaces,
    required this.activeWorkspaceId,
    required this.onCommand,
  });

  final List<Workspace> workspaces;
  final int? activeWorkspaceId;
  final Future<DesktopReply> Function(DesktopCommand) onCommand;

  @override
  State<_PluginsSection> createState() => _PluginsSectionState();
}

enum _PluginAction { read, write }

class _PluginsSectionState extends State<_PluginsSection> {
  int? _workspaceId;
  DesktopReplyPlugins? _inventory;
  String? _error;
  _PluginAction? _pending;
  bool get _busy => _pending != null;
  int _request = 0;

  @override
  void initState() {
    super.initState();
    _select(widget.activeWorkspaceId);
  }

  @override
  void didUpdateWidget(_PluginsSection oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.activeWorkspaceId != widget.activeWorkspaceId ||
        _workspaceId != null &&
            !widget.workspaces.any((w) => w.workspaceId == _workspaceId)) {
      _select(widget.activeWorkspaceId);
    }
  }

  void _select(int? id) {
    _workspaceId = widget.workspaces.any((w) => w.workspaceId == id)
        ? id
        : null;
    _inventory = null;
    unawaited(_refresh());
  }

  Future<void> _refresh([DesktopCommandSetPluginEnabled? change]) async {
    // Overrides are shared across workspaces. Keep the write alive when the
    // selection changes and let its readback use the latest workspace ID.
    if (_pending == _PluginAction.write) return;
    final request = ++_request;
    setState(() {
      _pending = change == null ? _PluginAction.read : _PluginAction.write;
      _error = null;
    });
    var saved = false;
    try {
      if (change != null) {
        final result = await widget.onCommand(change);
        if (!mounted || request != _request) return;
        if (result is! DesktopReplyAccepted) {
          throw StateError('Unexpected reply');
        }
        saved = true;
        _pending = _PluginAction.read;
      }
      // Re-read even after a reset. The selected manifest determines the default.
      final result = await widget.onCommand(
        DesktopCommandListPlugins(workspaceId: _workspaceId),
      );
      if (!mounted || request != _request) return;
      if (result is! DesktopReplyPlugins) throw StateError('Unexpected reply');
      _inventory = result;
    } on Object catch (error) {
      if (!mounted || request != _request) return;
      if (saved || change == null || error is! BackendErrorRejected) {
        _inventory = null;
      }
      final reason = error is BackendErrorRejected
          ? error.reason
          : '请检查服务连接后刷新。';
      _error = saved
          ? '偏好已保存，无法刷新插件列表。$reason'
          : change != null
          ? '未能确认插件状态。$reason'
          : '无法加载插件列表。$reason';
    } finally {
      if (mounted && request == _request) {
        setState(() => _pending = null);
      }
    }
  }

  void _change(PluginInfo plugin, bool? enabled) {
    if (_busy || _inventory?.plugins.contains(plugin) != true) return;
    unawaited(
      _refresh(
        DesktopCommandSetPluginEnabled(
          dirName: plugin.dirName,
          enabled: enabled,
        ),
      ),
    );
  }

  Widget _header(FlintPalette p) {
    final projects = widget.workspaces;
    final labels = ['仅全局插件', for (final w in projects) w.displayName];
    final index = projects.indexWhere((w) => w.workspaceId == _workspaceId) + 1;
    final plugins = _inventory?.plugins;
    final note = FlintText.style(size: 13, color: p.muted, height: 1.5);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        _SectionHeader(
          title: '插件管理',
          subtitle:
              '运行 flint plugins init <name> 创建插件包。启用后，Hook 仍需单独通过 BLAKE3 信任授权。',
          trailing: FlintButton(
            icon: FlintGlyph.refresh,
            label: '刷新',
            tooltip: '刷新插件列表',
            tonal: true,
            onPressed: _busy ? null : () => unawaited(_refresh()),
          ),
        ),
        Padding(
          padding: const EdgeInsets.only(top: 4, bottom: 20),
          child: Wrap(
            spacing: 14,
            runSpacing: 8,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              if (projects.isNotEmpty)
                FlintPopoverMenu(
                  icon: FlintGlyph.folder,
                  label: labels[index],
                  options: labels,
                  subtitles: {
                    for (final (i, w) in projects.indexed) i + 1: w.rootPath,
                  },
                  index: index,
                  onSelected: _busy
                      ? null
                      : (i) => _select(
                          i == 0 ? null : projects[i - 1].workspaceId,
                        ),
                ),
              Text(index == 0 ? '仅显示全局插件。' : '显示工作区和全局插件。', style: note),
              Text('相同目录 ID 的插件共享启停偏好。', style: note),
            ],
          ),
        ),
        if (_error case final error?)
          Padding(
            padding: const EdgeInsets.only(bottom: 14),
            child: Semantics(
              liveRegion: true,
              child: Text(error, style: note.copyWith(color: p.dangerFg)),
            ),
          ),
        if (plugins == null && _busy)
          Text('正在读取插件…', style: note)
        else if (plugins != null &&
            plugins.isEmpty &&
            _inventory!.diagnostics.isEmpty)
          const _EmptySettingsCard(
            title: '尚未发现插件',
            subtitle: '创建插件包后，刷新列表即可查看。',
          ),
      ],
    );
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final plugins = _inventory?.plugins ?? const <PluginInfo>[];
    final diagnostics = _inventory?.diagnostics ?? const <PluginDiagnostic>[];
    return ListView.builder(
      padding: const EdgeInsets.fromLTRB(28, 24, 28, 36),
      itemCount: 1 + plugins.length + diagnostics.length,
      itemBuilder: (context, index) {
        if (index == 0) return _header(p);
        if (index <= plugins.length) {
          final plugin = plugins[index - 1];
          return _PluginCard(
            key: ValueKey(plugin.dirName),
            plugin: plugin,
            onChanged: _busy ? null : (enabled) => _change(plugin, enabled),
          );
        }
        final issue = diagnostics[index - plugins.length - 1];
        return _SettingsCard(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            spacing: 6,
            children: [
              Text(
                issue.path.endsWith('/plugin.json') ? '插件清单异常' : '插件诊断',
                style: FlintText.style(
                  size: 14,
                  color: p.dangerFg,
                  weight: FontWeight.w600,
                ),
              ),
              Text(issue.path, style: FlintText.code.copyWith(color: p.fg)),
              Text(
                issue.reason,
                style: FlintText.style(size: 13, color: p.muted, height: 1.5),
              ),
            ],
          ),
        );
      },
    );
  }
}

class _PluginCard extends StatelessWidget {
  const _PluginCard({super.key, required this.plugin, required this.onChanged});

  final PluginInfo plugin;
  final ValueChanged<bool?>? onChanged;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    Widget pill(String label, {bool scope = false}) => Container(
      padding: const EdgeInsets.symmetric(horizontal: 9, vertical: 3),
      decoration: BoxDecoration(
        color: scope ? p.accentSurface : p.bg,
        borderRadius: BorderRadius.circular(20),
      ),
      child: Text(
        label,
        style: FlintText.style(
          size: 12,
          height: 1.4,
          weight: scope ? FontWeight.w500 : FontWeight.w400,
          color: scope ? p.fg : p.muted,
        ),
      ),
    );

    final details = Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 10,
      children: [
        Wrap(
          crossAxisAlignment: WrapCrossAlignment.center,
          spacing: 10,
          runSpacing: 6,
          children: [
            Text(
              plugin.name,
              maxLines: 2,
              overflow: TextOverflow.ellipsis,
              style: FlintText.style(
                size: 16,
                weight: FontWeight.w600,
                color: p.fg,
              ),
            ),
            pill(
              plugin.scope == PluginScope.workspace ? '工作区' : '全局',
              scope: true,
            ),
            if (plugin.shadowsGlobal) pill('覆盖全局', scope: true),
            if (plugin.name != plugin.dirName)
              Text(
                plugin.dirName,
                style: FlintText.code.copyWith(color: p.muted),
              ),
          ],
        ),
        Wrap(
          spacing: 6,
          runSpacing: 6,
          children: [
            pill('Hooks ${plugin.hooks}'),
            pill('Skills ${plugin.skills}'),
            pill('Rules ${plugin.rules}'),
            pill('MCP ${plugin.mcp}'),
          ],
        ),
      ],
    );
    final actions = Row(
      mainAxisSize: MainAxisSize.min,
      spacing: 12,
      children: [
        if (plugin.enabledOverride != null)
          FlintButton(
            label: '恢复默认',
            tooltip: '恢复 ${plugin.dirName} 的默认状态',
            size: FlintButtonSize.toolbar,
            onPressed: onChanged == null ? null : () => onChanged!(null),
          ),
        Semantics(
          label: '启用插件 ${plugin.dirName}',
          child: FlintSwitch(
            value: plugin.enabled,
            onChanged: onChanged == null
                ? null
                : () => onChanged!(!plugin.enabled),
          ),
        ),
      ],
    );
    return _SettingsCard(
      child: LayoutBuilder(
        builder: (context, bounds) => bounds.maxWidth < 500
            ? Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 10,
                children: [details, actions],
              )
            : Row(
                spacing: 12,
                children: [
                  Expanded(child: details),
                  actions,
                ],
              ),
      ),
    );
  }
}
