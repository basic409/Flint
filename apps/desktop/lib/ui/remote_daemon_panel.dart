import 'package:material_ui/material_ui.dart';

import '../ipc/connection_supervisor.dart';
import '../ipc/remote_profiles.dart';
import 'primitives.dart';
import 'tokens.dart';

extension on DaemonHealth {
  String get label => switch (state) {
    DaemonHealthState.untested => '未检测',
    DaemonHealthState.checking => '检测中…',
    DaemonHealthState.reachable =>
      latencyMs == null ? '可达' : '可达 · $latencyMs ms',
    DaemonHealthState.unreachable => '无法连接',
    DaemonHealthState.timedOut => '连接超时',
    DaemonHealthState.disabled => '已停用',
    DaemonHealthState.invalid => '配置无效',
    DaemonHealthState.unsupported => '暂不支持',
  };
}

/// Live transport status. A manual reachability probe is independent of it.
class DaemonConnectionPill extends StatelessWidget {
  const DaemonConnectionPill({
    super.key,
    required this.profile,
    required this.status,
    this.latencyMs,
    required this.onManage,
    required this.onRetry,
  });

  final DaemonEndpointProfile profile;
  final ConnectionStatus status;
  final int? latencyMs;
  final VoidCallback onManage;
  final VoidCallback onRetry;

  @override
  Widget build(BuildContext context) {
    final destination = switch (profile.kind) {
      DaemonEndpointKind.localDefault => '本机',
      DaemonEndpointKind.loopbackTcp => '远端 · ${profile.name}',
      DaemonEndpointKind.unixSocket => profile.name,
    };
    final label = switch (status.phase) {
      ConnectionPhase.connected => '已连接',
      ConnectionPhase.connecting => '正在连接…',
      ConnectionPhase.reconnecting => '正在重连…',
      ConnectionPhase.disconnected => '已断开',
    };
    final text = '$destination（$label）';
    final latency =
        status.phase == ConnectionPhase.connected && latencyMs != null
        ? '$latencyMs ms'
        : null;
    final action = switch (status.phase) {
      ConnectionPhase.reconnecting => '立即重连（第 ${status.attempt} 次）',
      ConnectionPhase.disconnected => '立即重连',
      _ => '管理连接',
    };
    return LayoutBuilder(
      builder: (context, constraints) {
        final em = MediaQuery.textScalerOf(context).scale(12);
        final width = constraints.maxWidth;
        final timeWidth = latency == null ? 0.0 : latency.length * em + 6;
        final timeOnly = latency != null && width < timeWidth + 3 * em + 8;
        // Preserve the state and timing before spending width on a long name.
        final room = width - timeWidth;
        final compact = room < text.runes.length * em + 20;
        final tight = room < 9 * em;
        final caption = switch (status.phase) {
          _ when timeOnly => latency,
          ConnectionPhase.reconnecting when tight => '重连',
          _ when tight => label,
          _ when compact => '$label · $destination',
          _ => text,
        };
        return ClipRRect(
          borderRadius: BorderRadius.circular(14),
          child: FlintButton(
            label: caption,
            trailing: latency != null && !timeOnly
                ? Text(latency, style: FlintText.style(size: 12))
                : null,
            tooltip: [
              action,
              text,
              if (latency != null) '最近一次请求往返 $latency',
            ].join('\n'),
            tonal: true,
            height: FlintControl.compact,
            fontSize: 12,
            padding: EdgeInsets.symmetric(horizontal: tight ? 4 : 10),
            onPressed: status.canRetry ? onRetry : onManage,
          ),
        );
      },
    );
  }
}

class DaemonStatusButton extends StatelessWidget {
  const DaemonStatusButton({
    super.key,
    required this.store,
    required this.onPressed,
  });

  final DaemonProfileStore store;
  final VoidCallback onPressed;

  @override
  Widget build(BuildContext context) => ListenableBuilder(
    listenable: store,
    builder: (context, _) {
      final profile = store.active;
      final health = store.healthFor(profile.id);
      final label = '${profile.name} · ${health.label}';
      return FlintButton(
        label: label,
        icon: FlintGlyph.link,
        tooltip: '管理连接与检测结果\n$label',
        expand: true,
        alignment: Alignment.centerLeft,
        height: FlintControl.compact,
        fontSize: 12,
        iconSize: 14,
        onPressed: onPressed,
      );
    },
  );
}

class RemoteDaemonPanel extends StatefulWidget {
  const RemoteDaemonPanel({super.key, required this.store});

  final DaemonProfileStore store;

  @override
  State<RemoteDaemonPanel> createState() => _RemoteDaemonPanelState();
}

class _RemoteDaemonPanelState extends State<RemoteDaemonPanel> {
  DaemonEndpointProfile? _editing;
  String? _deleting;
  String? _error;
  bool _saving = false;

  void _edit(DaemonEndpointProfile? profile) {
    setState(() {
      _editing = profile;
      _deleting = null;
      _error = null;
    });
  }

  Future<void> _save(Future<void> Function() change) async {
    if (_saving) return;
    setState(() {
      _saving = true;
      _error = null;
    });
    try {
      await change();
      if (mounted) _edit(null);
    } on FormatException catch (error) {
      if (mounted) setState(() => _error = error.message);
    } on Object {
      if (mounted) setState(() => _error = '保存失败，原配置未变。请检查磁盘空间和目录权限。');
    } finally {
      if (mounted) setState(() => _saving = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final store = widget.store;
    final p = FlintPalette.of(context);
    return ListenableBuilder(
      listenable: store,
      builder: (context, _) {
        final editing = _editing;
        return ListView(
          key: ValueKey(editing?.id),
          padding: const EdgeInsets.fromLTRB(28, 24, 28, 36),
          children: [
            Wrap(
              alignment: WrapAlignment.spaceBetween,
              crossAxisAlignment: WrapCrossAlignment.center,
              spacing: 12,
              runSpacing: 8,
              children: [
                Text(
                  editing == null
                      ? '连接管理'
                      : editing.name.isEmpty
                      ? '新增连接'
                      : '编辑连接',
                  style: FlintText.style(
                    size: 22,
                    weight: FontWeight.w600,
                    color: p.fg,
                  ),
                ),
                if (editing == null)
                  FlintButton(
                    label: '新增连接',
                    icon: FlintGlyph.plus,
                    primary: true,
                    onPressed: _saving || store.readOnly
                        ? null
                        : () => _edit(
                            DaemonEndpointProfile(
                              id: 'endpoint-${DateTime.now().microsecondsSinceEpoch}',
                              name: '',
                              kind: DaemonEndpointKind.loopbackTcp,
                              host: '127.0.0.1',
                            ),
                          ),
                  ),
              ],
            ),
            const SizedBox(height: 8),
            Text(
              '如需连接远端服务，请先使用本机 SSH 端口转发，将远端服务映射到环回地址。Unix 套接字目前仅支持连通性检测。',
              style: FlintText.style(color: p.muted, height: 1.55),
            ),
            const SizedBox(height: 16),
            if (editing == null) ...[
              Text(
                '默认检测连接 · ${store.active.name}',
                style: FlintText.style(color: p.fg, weight: FontWeight.w600),
              ),
              const SizedBox(height: 4),
              Text(
                '切换默认连接会立即加载对应服务的会话，并清空当前草稿。侧栏显示最近一次连通性检测结果。',
                style: FlintText.style(size: 13, color: p.muted),
              ),
              if (_error ?? store.warning case final message?)
                Padding(
                  padding: const EdgeInsets.only(top: 12),
                  child: Text(message, style: FlintText.style(color: p.fg)),
                ),
            ],
            const SizedBox(height: 16),
            if (editing != null)
              _EndpointEditor(
                profile: editing,
                error: _error ?? store.warning,
                saving: _saving,
                onCancel: () => _edit(null),
                onSave: (profile) => _save(() => store.upsert(profile)),
              )
            else
              for (final profile in store.profiles) _card(p, profile),
          ],
        );
      },
    );
  }

  Widget _card(FlintPalette p, DaemonEndpointProfile profile) {
    final store = widget.store;
    final id = profile.id;
    final health = store.healthFor(id);
    final current = id == store.active.id;
    final endpoint = switch (profile.kind) {
      DaemonEndpointKind.localDefault => null,
      DaemonEndpointKind.loopbackTcp =>
        profile.host == '::1'
            ? '[::1]:${profile.port}'
            : '${profile.host}:${profile.port}',
      DaemonEndpointKind.unixSocket => profile.socketPath,
    };
    final detail = FlintText.style(size: 13, color: p.muted);
    return Container(
      key: ValueKey('daemon-$id'),
      margin: const EdgeInsets.only(bottom: 14),
      padding: const EdgeInsets.symmetric(horizontal: 18, vertical: 16),
      decoration: BoxDecoration(
        color: p.surface,
        borderRadius: BorderRadius.circular(14),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          Row(
            spacing: 10,
            children: [
              Expanded(
                child: Text(
                  profile.name,
                  style: FlintText.style(
                    size: 15,
                    color: p.fg,
                    weight: FontWeight.w600,
                  ),
                ),
              ),
              if (current) FlintIcon(FlintGlyph.check, color: p.fg),
              Text(health.label, style: detail),
            ],
          ),
          if (endpoint != null) Text(endpoint, style: detail),
          if (profile.note.isNotEmpty) Text(profile.note, style: detail),
          if (health.reason case final reason?) Text(reason, style: detail),
          Wrap(
            spacing: 6,
            runSpacing: 6,
            children: [
              if (_deleting == id) ...[
                FlintButton(
                  label: '确认删除',
                  primary: true,
                  onPressed: _saving
                      ? null
                      : () => _save(() => store.remove(id)),
                ),
                FlintButton(
                  label: '取消',
                  onPressed: _saving
                      ? null
                      : () => setState(() => _deleting = null),
                ),
              ] else ...[
                FlintButton(
                  label: '检测连通性',
                  tonal: true,
                  onPressed:
                      _saving ||
                          !profile.enabled ||
                          health.state == DaemonHealthState.checking
                      ? null
                      : () => store.probe(id),
                ),
                if (!current)
                  FlintButton(
                    label: '设为默认',
                    onPressed:
                        _saving ||
                            !profile.enabled ||
                            profile.kind == DaemonEndpointKind.unixSocket
                        ? null
                        : () => _save(() => store.setActive(id)),
                  ),
                if (profile.kind != DaemonEndpointKind.localDefault) ...[
                  FlintButton(
                    label: '编辑',
                    onPressed: _saving ? null : () => _edit(profile),
                  ),
                  FlintButton(
                    label: '删除',
                    onPressed: _saving
                        ? null
                        : () => setState(() => _deleting = id),
                  ),
                ],
              ],
            ],
          ),
        ],
      ),
    );
  }
}

class _EndpointEditor extends StatefulWidget {
  const _EndpointEditor({
    required this.profile,
    required this.error,
    required this.onSave,
    required this.onCancel,
    required this.saving,
  });

  final DaemonEndpointProfile profile;
  final String? error;
  final ValueChanged<DaemonEndpointProfile> onSave;
  final VoidCallback onCancel;
  final bool saving;

  @override
  State<_EndpointEditor> createState() => _EndpointEditorState();
}

class _EndpointEditorState extends State<_EndpointEditor> {
  late final _name = TextEditingController(text: widget.profile.name);
  late final _host = TextEditingController(
    text: widget.profile.host ?? '127.0.0.1',
  );
  late final _port = TextEditingController(
    text: widget.profile.port?.toString(),
  );
  late final _path = TextEditingController(text: widget.profile.socketPath);
  late final _note = TextEditingController(text: widget.profile.note);
  late final _focus = {
    for (final input in [_name, _host, _port, _path, _note]) input: FocusNode(),
  };
  late bool _tcp = widget.profile.kind == DaemonEndpointKind.loopbackTcp;
  late bool _enabled = widget.profile.enabled;

  @override
  void dispose() {
    for (final entry in _focus.entries) {
      entry.key.dispose();
      entry.value.dispose();
    }
    super.dispose();
  }

  void _submit() {
    widget.onSave(
      DaemonEndpointProfile(
        id: widget.profile.id,
        name: _name.text,
        kind: _tcp
            ? DaemonEndpointKind.loopbackTcp
            : DaemonEndpointKind.unixSocket,
        host: _tcp ? _host.text : null,
        port: _tcp && RegExp(r'^[0-9]+$').hasMatch(_port.text)
            ? int.tryParse(_port.text)
            : null,
        socketPath: _tcp ? null : _path.text,
        enabled: _enabled,
        note: _note.text,
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    Widget field(String label, TextEditingController input, String hint) => Row(
      spacing: 12,
      children: [
        SizedBox(
          width: 84,
          child: Text(label, style: FlintText.style(color: p.muted)),
        ),
        Expanded(
          child: FlintField(
            key: ValueKey(label),
            controller: input,
            focusNode: _focus[input]!,
            hint: hint,
            enabled: !widget.saving,
          ),
        ),
      ],
    );
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 14,
      children: [
        field('连接名称', _name, '例如，开发机'),
        FlintPillTabs(
          labels: const ['本机端口转发', 'Unix 套接字'],
          index: _tcp ? 0 : 1,
          onChanged: (i) {
            if (!widget.saving) setState(() => _tcp = i == 0);
          },
        ),
        if (_tcp) ...[
          field('本机地址', _host, '127.0.0.1、localhost 或 ::1'),
          field('本机端口', _port, '1 到 65535'),
        ] else
          field('套接字路径', _path, '本机绝对路径'),
        field('备注', _note, '选填，明文保存，请勿填写密码或密钥'),
        Row(
          spacing: 12,
          children: [
            Text('启用此连接', style: FlintText.style(color: p.fg)),
            FlintSwitch(
              value: _enabled,
              onChanged: widget.saving
                  ? null
                  : () => setState(() => _enabled = !_enabled),
            ),
          ],
        ),
        if (widget.error case final error?)
          Text(error, style: FlintText.style(color: p.fg)),
        Row(
          mainAxisAlignment: MainAxisAlignment.end,
          spacing: 8,
          children: [
            FlintButton(
              label: '取消',
              onPressed: widget.saving ? null : widget.onCancel,
            ),
            FlintButton(
              label: '保存连接',
              primary: true,
              onPressed: widget.saving ? null : _submit,
            ),
          ],
        ),
      ],
    );
  }
}
