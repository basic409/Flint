import 'dart:async';

import 'package:material_ui/material_ui.dart';

import '../generated/protocol.dart';
import 'primitives.dart';
import 'settings.dart' show SettingsFieldFrame;
import 'tokens.dart';

class RuntimeEnvPanel extends StatelessWidget {
  const RuntimeEnvPanel({
    super.key,
    required this.workspace,
    required this.onCommand,
  });

  final Workspace? workspace;
  final Future<DesktopReply> Function(DesktopCommand) onCommand;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final current = workspace;
    return Container(
      width: double.infinity,
      padding: const EdgeInsets.all(18),
      decoration: BoxDecoration(
        color: p.bg,
        border: p.hairline,
        borderRadius: BorderRadius.circular(10),
      ),
      // Dispose drafts and ignore pending replies when switching workspaces.
      child: current == null
          ? Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              spacing: 8,
              children: [
                Text(
                  '尚未选择工作区',
                  style: FlintText.style(
                    size: 15,
                    color: p.fg,
                    weight: FontWeight.w600,
                  ),
                ),
                Text(
                  '请先在当前会话中选择工作区，再配置它的执行环境。',
                  style: FlintText.style(size: 13, color: p.muted),
                ),
              ],
            )
          : _RuntimeForm(
              key: ValueKey(current.workspaceId),
              workspace: current,
              onCommand: onCommand,
            ),
    );
  }
}

class _RuntimeForm extends StatefulWidget {
  const _RuntimeForm({
    super.key,
    required this.workspace,
    required this.onCommand,
  });

  final Workspace workspace;
  final Future<DesktopReply> Function(DesktopCommand) onCommand;

  @override
  State<_RuntimeForm> createState() => _RuntimeFormState();
}

enum _Mode { native, wsl2, docker }

class _RuntimeFormState extends State<_RuntimeForm> {
  final _wslDistro = TextEditingController();
  final _dockerImage = TextEditingController();
  final _wslFocus = FocusNode();
  final _dockerFocus = FocusNode();
  _Mode _mode = _Mode.native;
  bool _networkDisabled = true;
  bool _readOnlyRootfs = false;
  bool _loaded = false;
  bool _busy = false;
  String? _message;

  @override
  void initState() {
    super.initState();
    unawaited(_request());
    _wslDistro.addListener(_clearMessage);
    _dockerImage.addListener(_clearMessage);
  }

  @override
  void dispose() {
    _wslDistro.dispose();
    _dockerImage.dispose();
    _wslFocus.dispose();
    _dockerFocus.dispose();
    super.dispose();
  }

  void _clearMessage() {
    if (_message != null) setState(() => _message = null);
  }

  void _apply(WorkspaceRuntimeEnv env) {
    switch (env) {
      case WorkspaceRuntimeEnvNative():
        _mode = _Mode.native;
      case WorkspaceRuntimeEnvWsl2(:final distro):
        _mode = _Mode.wsl2;
        _wslDistro.text = distro;
      case WorkspaceRuntimeEnvDocker(
        :final image,
        :final networkDisabled,
        :final readOnlyRootfs,
      ):
        _mode = _Mode.docker;
        _dockerImage.text = image;
        _networkDisabled = networkDisabled;
        _readOnlyRootfs = readOnlyRootfs;
    }
  }

  Future<void> _request([WorkspaceRuntimeEnv? env]) async {
    if (_busy) return;
    setState(() {
      _busy = true;
      _message = null;
    });
    final id = widget.workspace.workspaceId;
    try {
      final reply = await widget.onCommand(
        env == null
            ? DesktopCommandGetWorkspaceRuntimeEnv(workspaceId: id)
            : DesktopCommandSetWorkspaceRuntimeEnv(workspaceId: id, env: env),
      );
      if (!mounted) return;
      if (reply is! DesktopReplyWorkspaceRuntimeEnv ||
          reply.workspaceId != id) {
        throw const FormatException('运行环境响应无效');
      }
      _apply(reply.env);
      _loaded = true;
      if (env != null) _message = '已保存「${widget.workspace.displayName}」的运行环境';
    } on BackendErrorRejected catch (error) {
      _message = error.reason;
    } on Object {
      _message = env == null ? '读取工作区运行环境失败' : '保存失败，请检查本地服务后重试';
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  void _save() {
    switch (_mode) {
      case _Mode.native:
        unawaited(_request(const WorkspaceRuntimeEnvNative()));
      case _Mode.wsl2:
        final distro = _wslDistro.text;
        if (!RegExp(r'^[A-Za-z0-9._-]{1,64}$').hasMatch(distro) ||
            distro.startsWith('-') ||
            distro == '.' ||
            distro == '..') {
          setState(
            () => _message = '发行版名只能包含字母、数字、连字符、下划线和点，长度为 1–64 个字符，不能以连字符开头',
          );
          return;
        }
        unawaited(_request(WorkspaceRuntimeEnvWsl2(distro: distro)));
      case _Mode.docker:
        final image = _dockerImage.text;
        if (image.length > 512 ||
            !RegExp(r'^[A-Za-z0-9._:/@-]+$').hasMatch(image) ||
            image.contains('::') ||
            image.split('@').length > 2 ||
            image
                .split('/')
                .any(
                  (part) =>
                      !RegExp(r'^[A-Za-z0-9]').hasMatch(part) ||
                      RegExp(r'[.:@]$').hasMatch(part),
                )) {
          setState(() => _message = '请输入合法的 Docker 镜像名，例如 ubuntu:24.04');
          return;
        }
        unawaited(
          _request(
            WorkspaceRuntimeEnvDocker(
              image: image,
              networkDisabled: _networkDisabled,
              readOnlyRootfs: _readOnlyRootfs,
            ),
          ),
        );
    }
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final note = FlintText.style(size: 13, color: p.muted, height: 1.45);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 12,
      children: [
        Text(
          widget.workspace.displayName,
          style: FlintText.style(
            size: 15,
            color: p.fg,
            weight: FontWeight.w600,
          ),
        ),
        SelectableText(
          widget.workspace.rootPath,
          style: FlintText.style(size: 12, color: p.muted, monospace: true),
        ),
        Divider(height: 1, thickness: 1, color: p.divider),
        if (!_loaded && _busy) Text('正在读取工作区运行环境…', style: note),
        if (_loaded) ...[
          IgnorePointer(
            ignoring: _busy,
            child: FlintPillTabs(
              labels: const ['本机环境', 'WSL2 发行版', 'Docker 容器'],
              index: _mode.index,
              onChanged: (index) {
                if (_busy) return;
                setState(() {
                  _mode = _Mode.values[index];
                  _message = null;
                });
              },
            ),
          ),
          if (_mode == _Mode.wsl2)
            _field('WSL2 发行版', '例如 Ubuntu-24.04', _wslDistro, _wslFocus)
          else if (_mode == _Mode.docker) ...[
            _field('Docker 镜像', '例如 ubuntu:24.04', _dockerImage, _dockerFocus),
            _toggle(
              '禁用容器网络',
              _networkDisabled,
              () => _networkDisabled = !_networkDisabled,
            ),
            _toggle(
              '将容器文件系统设为只读',
              _readOnlyRootfs,
              () => _readOnlyRootfs = !_readOnlyRootfs,
            ),
            Text(
              '仅挂载当前工作区，不启用特权模式，也不挂载 Docker 控制接口。即使容器文件系统设为只读，工作区仍可写。',
              style: note,
            ),
          ],
        ],
        if (_message != null) Text(_message!, style: note),
        if (_loaded || !_busy)
          Align(
            alignment: Alignment.centerRight,
            child: FlintButton(
              label: !_loaded
                  ? '重新读取'
                  : _busy
                  ? '保存中…'
                  : '保存运行环境',
              primary: true,
              expand: true,
              onPressed: _busy
                  ? null
                  : _loaded
                  ? _save
                  : () => unawaited(_request()),
            ),
          ),
      ],
    );
  }

  Widget _field(
    String label,
    String hint,
    TextEditingController controller,
    FocusNode focus,
  ) => Column(
    crossAxisAlignment: CrossAxisAlignment.start,
    spacing: 6,
    children: [
      Text(
        label,
        style: FlintText.style(size: 13, color: FlintPalette.of(context).muted),
      ),
      SettingsFieldFrame(
        child: FlintField(
          controller: controller,
          focusNode: focus,
          hint: hint,
          onRail: true,
          enabled: !_busy,
        ),
      ),
    ],
  );

  Widget _toggle(String label, bool value, VoidCallback change) => Row(
    spacing: 12,
    children: [
      Expanded(
        child: Text(
          label,
          style: FlintText.style(size: 14, color: FlintPalette.of(context).fg),
        ),
      ),
      FlintSwitch(
        value: value,
        onChanged: _busy
            ? null
            : () => setState(() {
                change();
                _message = null;
              }),
      ),
    ],
  );
}
