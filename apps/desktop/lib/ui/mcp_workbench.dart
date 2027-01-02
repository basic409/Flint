part of 'settings.dart';

class _McpWorkbench extends StatefulWidget {
  const _McpWorkbench({
    super.key,
    required this.server,
    required this.scope,
    required this.locked,
    required this.onCommand,
    required this.onRemove,
  });

  final McpServer server;
  final String scope;
  final bool locked;
  final Future<DesktopReply> Function(DesktopCommand) onCommand;
  final VoidCallback? onRemove;

  @override
  State<_McpWorkbench> createState() => _McpWorkbenchState();
}

class _McpWorkbenchState extends State<_McpWorkbench>
    with AutomaticKeepAliveClientMixin {
  McpServerHealth? _health;
  Set<String> _disabled = {};
  bool _expanded = false;
  bool _testing = false;
  bool _saving = false;
  String? _saveError;

  @override
  bool get wantKeepAlive => true;

  bool get _busy => widget.locked || _testing || _saving;

  // A lost reply may follow a successful write. Refresh before replacing
  // the full list again, including exclusions absent from the current catalog.
  bool get _canToggle =>
      !_busy && _saveError == null && _health?.status == McpServerStatus.online;

  Future<void> _inspect() async {
    if (_busy) return;
    final id = widget.server.id;
    setState(() {
      _testing = true;
      _saveError = null;
    });
    McpServerHealth health;
    try {
      final reply = await widget.onCommand(
        DesktopCommandInspectMcpServer(id: id),
      );
      if (reply is! DesktopReplyMcpServerHealth || reply.health.id != id) {
        throw const FormatException();
      }
      health = reply.health;
    } on Object {
      health = McpServerHealth(
        id: id,
        status: McpServerStatus.offline,
        lastError: '未能获取连接状态，请重试',
      );
    }
    if (!mounted) return;
    setState(() {
      _testing = false;
      _health = health;
      _disabled = {
        ...health.disabledTools,
        for (final tool in health.tools)
          if (!tool.enabled) tool.name,
      };
      if (health.status != McpServerStatus.online || health.tools.isEmpty) {
        _expanded = false;
      }
    });
  }

  Future<void> _toggle(String name) async {
    if (!_canToggle) return;
    final previous = _disabled;
    final next = {...previous};
    if (!next.remove(name)) next.add(name);
    setState(() {
      _disabled = next;
      _saving = true;
      _saveError = null;
    });
    try {
      final reply = await widget.onCommand(
        DesktopCommandSetMcpToolPolicy(
          serverId: widget.server.id,
          disabledTools: next.toList()..sort(),
        ),
      );
      if (reply is! DesktopReplyAccepted) throw const FormatException();
    } on Object {
      if (!mounted) return;
      setState(() {
        _disabled = previous;
        _saveError = '未能保存工具设置，请重新测试连接后再试';
      });
    } finally {
      if (mounted) setState(() => _saving = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    super.build(context);
    final p = FlintPalette.of(context);
    final server = widget.server;
    final health = _health;
    final online = health?.status == McpServerStatus.online;
    final tools = health?.tools ?? const <McpToolInfo>[];
    final enabled = tools.where((t) => !_disabled.contains(t.name)).length;
    final status = switch (health?.status) {
      null => '未探测',
      McpServerStatus.online => '在线 · ${health!.toolCount} 个工具',
      McpServerStatus.offline => '离线',
      McpServerStatus.configError => '配置错误',
      McpServerStatus.pendingApproval => '待审批',
    };
    final muted = FlintText.style(size: 12, color: p.muted);
    return _SettingsCard(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Row(
            spacing: 12,
            children: [
              Expanded(
                child: Wrap(
                  crossAxisAlignment: WrapCrossAlignment.center,
                  spacing: 8,
                  runSpacing: 4,
                  children: [
                    Text(
                      server.id,
                      style: FlintText.style(
                        size: 15,
                        weight: FontWeight.w600,
                        color: p.fg,
                      ),
                    ),
                    Tooltip(
                      message: widget.scope,
                      child: Text(
                        widget.scope,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: muted,
                      ),
                    ),
                    Text(
                      server.endpoint != null ? 'SSE' : 'stdio',
                      style: muted,
                    ),
                    if (server.readOnly) Text('只读', style: muted),
                  ],
                ),
              ),
              FlintButton(
                icon: FlintGlyph.trash,
                tooltip: '解绑 MCP 服务',
                danger: true,
                onPressed: _busy ? null : widget.onRemove,
              ),
            ],
          ),
          const SizedBox(height: 8),
          Text(
            server.endpoint ?? [server.program, ...server.arguments].join(' '),
            style: FlintText.style(
              size: 12,
              color: p.muted,
              monospace: true,
              height: 1.5,
            ),
          ),
          const SizedBox(height: 12),
          Wrap(
            crossAxisAlignment: WrapCrossAlignment.center,
            spacing: 8,
            runSpacing: 8,
            children: [
              DecoratedBox(
                decoration: BoxDecoration(
                  color: online ? p.accentSurface : p.bg,
                  borderRadius: BorderRadius.circular(8),
                ),
                child: Padding(
                  padding: const EdgeInsets.symmetric(
                    horizontal: 8,
                    vertical: 4,
                  ),
                  child: Text(
                    status,
                    style: FlintText.style(
                      size: 12,
                      color: p.fg,
                      monospace: true,
                    ),
                  ),
                ),
              ),
              if (health?.latencyMs case final ms?)
                Text(
                  '$ms 毫秒',
                  style: FlintText.style(
                    size: 12,
                    monospace: true,
                    color: p.muted,
                  ),
                ),
              FlintButton(
                label: _testing ? '测试中…' : '测试连接',
                size: FlintButtonSize.toolbar,
                tonal: true,
                onPressed: _busy ? null : _inspect,
              ),
              if (online && tools.isNotEmpty)
                FlintButton(
                  label: '工具列表',
                  tonal: true,
                  selected: _expanded,
                  size: FlintButtonSize.toolbar,
                  trailingIcon: _expanded
                      ? FlintGlyph.chevronDown
                      : FlintGlyph.chevronRight,
                  onPressed: () => setState(() => _expanded = !_expanded),
                ),
            ],
          ),
          if (_saveError ?? health?.lastError case final error?)
            Padding(
              padding: const EdgeInsets.only(top: 8),
              child: Semantics(
                liveRegion: true,
                child: Text(error, style: muted),
              ),
            ),
          FlintAccordion(
            expanded: _expanded,
            child: Padding(
              padding: const EdgeInsets.only(top: 16),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                spacing: 12,
                children: [
                  Text(
                    _saving ? '正在保存…' : '已启用 $enabled 个工具。关闭后，模型无法调用该工具。',
                    style: muted,
                  ),
                  for (final tool in tools) _toolRow(tool, p),
                ],
              ),
            ),
          ),
        ],
      ),
    );
  }

  Widget _toolRow(McpToolInfo tool, FlintPalette p) => Row(
    spacing: 16,
    children: [
      Expanded(
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          spacing: 4,
          children: [
            Text(
              tool.name,
              style: FlintText.style(
                size: 13,
                color: p.fg,
                weight: FontWeight.w600,
                monospace: true,
              ),
            ),
            Text(
              [
                if (tool.readOnlyHint) '声明只读',
                tool.description.isEmpty ? '暂无说明' : tool.description,
              ].join(' · '),
              style: FlintText.style(size: 12, color: p.muted),
            ),
          ],
        ),
      ),
      Semantics(
        label: '启用 ${tool.name}',
        child: FlintSwitch(
          key: ValueKey('mcp-${widget.server.id}-${tool.name}'),
          value: !_disabled.contains(tool.name),
          onChanged: _canToggle ? () => unawaited(_toggle(tool.name)) : null,
        ),
      ),
    ],
  );
}
