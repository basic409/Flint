import 'dart:async';

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../budget_monitor.dart';
import '../generated/protocol.dart';
import '../ipc/daemon_transport.dart';
import '../ipc/history_pipe.dart';
import '../ipc/remote_profiles.dart';
import '../session_controller.dart' show CompressionLabel;
import 'config_template.dart';
import 'desktop_shortcuts.dart';
import 'markdown.dart';
import 'mcp_registration.dart';
import 'mcp_templates.dart';
import 'primitives.dart';
import 'prompt_snippets.dart';
import 'remote_daemon_panel.dart';
import 'runtime_env_panel.dart';
import 'tokens.dart';
import 'updates.dart';

part 'mcp_workbench.dart';
part 'settings_memory.dart';
part 'settings_plugins.dart';
part 'settings_stop_hook.dart';

enum SettingsPage { providers, routing, skills, updates, connections }

/// Full-screen borderless Settings overlay (`Esc` to close) with left vertical
/// `FlintPillTabs` navigation, single-child `FlintFadeIn(offsetY: 0)` section
/// transitions (zero ghosting / zero vertical jump), and downward `FlintAccordion`
/// disclosures for remote model lists, custom pricing, and input price tiers.
class FlintSettings extends StatefulWidget {
  const FlintSettings({
    super.key,
    required this.settings,
    this.budgetSummary,
    required this.dark,
    required this.onToggleTheme,
    this.hideToTray = true,
    this.onToggleHideToTray,
    this.workspaces = const [],
    this.activeWorkspaceId,
    this.reviewCommand,
    this.openPipe,
    this.updates,
    this.showUpdates = false,
    this.initialPage = SettingsPage.providers,
    this.workspaceId,
    this.profiles,
    this.transport,
    this.showConnections = false,
    this.showRouting = false,
    this.shortcutRequest = 0,
    this.snippetStore = const PromptSnippetStore(),
    required this.onCommand,
    required this.onSettingsUpdated,
    required this.onClose,
  });

  final DesktopSettings settings;
  final BudgetSummary? budgetSummary;
  final FlintUpdates? updates;
  final bool showUpdates;
  final SettingsPage initialPage;
  final int? workspaceId;
  final DaemonProfileStore? profiles;
  final DaemonTransport? transport;
  final bool showConnections;
  final bool showRouting;
  final int shortcutRequest;
  final PromptSnippetStore snippetStore;
  final bool dark;
  final VoidCallback onToggleTheme;
  final bool hideToTray;
  final VoidCallback? onToggleHideToTray;
  final List<Workspace> workspaces;
  final int? activeWorkspaceId;
  final Future<DesktopReply> Function(DesktopCommand)? reviewCommand;
  final HistoryPipeOpener? openPipe;
  final Future<DesktopReply> Function(DesktopCommand) onCommand;
  final ValueChanged<DesktopSettings> onSettingsUpdated;
  final VoidCallback onClose;

  @override
  State<FlintSettings> createState() => _FlintSettingsState();
}

class _FlintSettingsState extends State<FlintSettings> {
  static const _workspaceSection = 5;
  static const _updatesSection = 6;
  static const _cliSection = 7;
  static const _budgetSection = 8;
  static const _skillsSection = 9;
  static const _stopHookSection = 10;
  static const _snippetsSection = 11;
  static const _connectionsSection = 12;
  static const _pluginsSection = 13;

  static const _sections = [
    (
      label: '厂商与密钥',
      icon: FlintGlyph.link,
      keywords: 'provider key api openai responses anthropic gemini 端点 厂商 密钥 协议 模板 导入 导出 JSON',
    ),
    (
      label: '模型与费率',
      icon: FlintGlyph.spark,
      keywords: 'model price context 模型 费率 价格 上下文',
    ),
    (
      label: '编排与路由',
      icon: FlintGlyph.plan,
      keywords: 'routing planner executor compact 编排 路由 摘要 上下文 压缩 阈值',
    ),
    (
      label: 'MCP 服务',
      icon: FlintGlyph.terminal,
      keywords: 'mcp 预设 模板 stdio sse tool server 工具 服务 插件',
    ),
    (
      label: '常规与快捷键',
      icon: FlintGlyph.settings,
      keywords: 'general theme shortcut tray 常规 主题 快捷键 托盘 后台 关闭 退出',
    ),
    (
      label: '工作区设置',
      icon: FlintGlyph.folder,
      keywords:
          'workspace runtime native wsl2 docker memory 工作区运行环境 容器 发行版 项目记忆',
    ),
    (
      label: '应用更新',
      icon: FlintGlyph.download,
      keywords: 'update version release 检查更新 版本 升级 下载 重启',
    ),
    (
      label: '本地 CLI 引擎',
      icon: FlintGlyph.terminal,
      keywords: 'codex claude code antigravity gemini cli 订阅 探测 自定义',
    ),
    (
      label: '预算与上下文',
      icon: FlintGlyph.shield,
      keywords: 'budget cost context 美元 上限 费用 每日 提醒',
    ),
    (
      label: '本地技能',
      icon: FlintGlyph.spark,
      keywords: 'skills skill.md 本地 技能 工作区',
    ),
    (
      label: '项目验证',
      icon: FlintGlyph.shield,
      keywords: 'stop hook 验证 预设 测试 rust node.js python flutter go',
    ),
    (
      label: '常用提示模板',
      icon: FlintGlyph.quote,
      keywords: 'prompt snippet template 片段 提示词 变量 分类 模板 导入 导出 json',
    ),
    (
      label: '连接与远端服务',
      icon: FlintGlyph.link,
      keywords: 'remote daemon ssh tcp unix socket 连接管理 本机 端口 转发 套接字 连通性',
    ),
    (
      label: '插件',
      icon: FlintGlyph.bolt,
      keywords: 'plugins hooks skills rules mcp 插件包 钩子 技能 规则 启用 停用',
    ),
  ];

  List<DetectedCliEngine>? _detected;
  bool _addingCli = false;
  final _cliName = TextEditingController();
  final _cliProgram = TextEditingController();
  final _cliArgs = TextEditingController();
  final _cliNameFocus = FocusNode();
  final _cliProgramFocus = FocusNode();
  final _cliArgsFocus = FocusNode();

  late final _profiles = widget.profiles ?? DaemonProfileStore.memory();
  final _scope = FocusScopeNode();
  final _searchCtrl = TextEditingController();
  final _searchFocus = FocusNode();

  int _section = 0;
  bool _showMemories = false;
  double _sectionDir = 1.0;
  String? _banner;
  String _lastBanner = '';
  bool _bannerError = false;
  bool _busy = false;
  final _threshold = TextEditingController();
  final _thresholdFocus = FocusNode();
  static const _thresholdChoices = ['64K', '100K', '200K', '75%', '自定义'];
  bool _customThreshold = false;
  String? _thresholdError;
  final _sessionCap = TextEditingController();
  final _dailyCap = TextEditingController();
  final _sessionCapFocus = FocusNode();
  final _dailyCapFocus = FocusNode();
  late int _warnPercent;
  late bool _confirmBudget;
  BudgetSummary? _today;
  int _dailyRequest = 0;

  // Provider form
  FlintConfigTemplate? _pendingTemplate;
  bool _templateForm = false;
  bool _editingProvider = false;
  String? _editingProviderId;
  final _provName = TextEditingController();
  final _provNameFocus = FocusNode();
  final _provUrl = TextEditingController();
  final _provUrlFocus = FocusNode();
  final _provKey = TextEditingController();
  final _provKeyFocus = FocusNode();
  ByokFormat _provFormat = ByokFormat.openAiCompatible;
  bool _provEnabled = true;

  // Model form & remote fetch
  String? _fetchProviderId;
  bool _fetchingModels = false;
  bool _remoteExpanded = false;
  List<RemoteModel> _remoteModels = const [];

  bool _editingModel = false;
  String? _editingModelKey;
  String? _modelProviderId;
  final _modelId = TextEditingController();
  final _modelIdFocus = FocusNode();
  final _modelName = TextEditingController();
  final _modelNameFocus = FocusNode();
  final _modelCtx = TextEditingController();
  final _modelCtxFocus = FocusNode();
  bool _modelReasoning = true;
  bool _modelEnabled = true;
  bool _customPricing = false;
  List<PriceCatalogEntry>? _priceCatalog;
  PriceCatalogEntry? _filledQuote;
  bool _loadingCatalog = false;
  final _inPrice = TextEditingController();
  final _inPriceFocus = FocusNode();
  final _outPrice = TextEditingController();
  final _outPriceFocus = FocusNode();
  final _cacheReadPrice = TextEditingController();
  final _cacheReadPriceFocus = FocusNode();
  final _cacheWritePrice = TextEditingController();
  final _cacheWritePriceFocus = FocusNode();
  final _multiplier = TextEditingController(text: '1');
  final _multiplierFocus = FocusNode();

  bool _useTier = false;
  final _tierStart = TextEditingController();
  final _tierStartFocus = FocusNode();
  final _tierIn = TextEditingController();
  final _tierInFocus = FocusNode();
  final _tierOut = TextEditingController();
  final _tierOutFocus = FocusNode();
  final _tierRead = TextEditingController();
  final _tierReadFocus = FocusNode();
  final _tierWrite = TextEditingController();
  final _tierWriteFocus = FocusNode();

  // MCP servers & connection-bound approval state
  List<McpServer> _mcpServers = const [];
  bool _mcpLoaded = false;
  bool _loadingMcp = false;
  bool _addingMcp = false;
  final _mcpInFlight = <String>{};
  final _mcpId = TextEditingController();
  final _mcpIdFocus = FocusNode();
  final _mcpProgram = TextEditingController();
  final _mcpProgramFocus = FocusNode();
  final _mcpArgs = TextEditingController();
  final _mcpArgsFocus = FocusNode();
  bool _mcpUseSse = false;
  final _mcpEndpoint = TextEditingController();
  final _mcpEndpointFocus = FocusNode();
  int? _mcpWorkspaceId;
  bool _mcpReadOnly = false;
  DesktopReviewSession? _mcpReviewPipe;
  DesktopReplyMcpApproval? _pendingMcpApproval;

  // Editable persisted shortcuts
  static const _shortcutActions = FlintShortcut.values;
  late final Map<String, TextEditingController> _shortcutCtrls = {
    for (final s in _shortcutActions) s.action: TextEditingController(),
  };
  late final Map<String, FocusNode> _shortcutFoci = {
    for (final s in _shortcutActions) s.action: FocusNode(),
  };

  @override
  void initState() {
    super.initState();
    _section = switch (widget.initialPage) {
      SettingsPage.skills => _skillsSection,
      SettingsPage.connections => _connectionsSection,
      SettingsPage.routing => 2,
      SettingsPage.updates when widget.updates != null => _updatesSection,
      _ => 0,
    };
    if (widget.showRouting) _section = 2;
    if (widget.shortcutRequest > 0) _showShortcutEditor();
    if (widget.showUpdates && widget.updates != null) {
      _section = _updatesSection;
    }
    if (widget.showConnections) _section = _connectionsSection;
    _fetchProviderId = widget.settings.providers.firstOrNull?.id;
    _modelProviderId = widget.settings.providers.firstOrNull?.id;
    _modelId.addListener(_discardStaleQuote);
    _syncThreshold(widget.settings.compression);
    _syncBudget(widget.settings.budget);
    _syncShortcutControllers(widget.settings.shortcuts);
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) _scope.requestFocus();
    });
  }

  @override
  void didUpdateWidget(FlintSettings oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.shortcutRequest > 0 &&
        widget.shortcutRequest != oldWidget.shortcutRequest) {
      _showShortcutEditor();
    }
    if (oldWidget.settings.providers != widget.settings.providers) {
      _discardStaleQuote();
    }
    if (!widget.settings.budget.sameAs(oldWidget.settings.budget)) {
      _syncBudget(widget.settings.budget);
    }
    if (widget.budgetSummary != oldWidget.budgetSummary) {
      _dailyRequest++;
      _today = widget.budgetSummary;
    }
    final config = widget.settings.compression;
    if (oldWidget.settings.compression.thresholdLabel !=
            config.thresholdLabel ||
        oldWidget.settings.compression.autoEnabled != config.autoEnabled) {
      _syncThreshold(config);
    }
    if (oldWidget.settings.shortcuts != widget.settings.shortcuts) {
      _syncShortcutControllers(widget.settings.shortcuts);
    }
  }

  void _showShortcutEditor() {
    _searchCtrl.clear();
    _section = 4;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted || _section != 4) return;
      final first = _shortcutFoci[FlintShortcut.newSession.action]!;
      first.requestFocus();
      if (first.context case final field?) {
        unawaited(Scrollable.ensureVisible(field, alignment: 0.3));
      }
    });
  }

  void _syncShortcutControllers(List<ShortcutBinding>? saved) {
    final bindings = DesktopShortcuts(saved);
    for (final s in _shortcutActions) {
      _shortcutCtrls[s.action]!.text = bindings.editableChord(s);
    }
  }

  Future<void> _closeMcpPipe() async {
    final pipe = _mcpReviewPipe;
    _mcpReviewPipe = null;
    if (pipe != null) {
      try {
        await pipe.close();
      } on Object {
        // Ignore close failures on dispose.
      }
    }
  }

  @override
  void dispose() {
    unawaited(_closeMcpPipe());
    if (widget.profiles == null) _profiles.dispose();
    _scope.dispose();
    _searchCtrl.dispose();
    _searchFocus.dispose();
    _threshold.dispose();
    _thresholdFocus.dispose();
    for (final c in [
      _sessionCap,
      _dailyCap,
      _provName,
      _provUrl,
      _provKey,
      _modelId,
      _modelName,
      _modelCtx,
      _inPrice,
      _outPrice,
      _cacheReadPrice,
      _cacheWritePrice,
      _multiplier,
      _tierStart,
      _tierIn,
      _tierOut,
      _tierRead,
      _tierWrite,
      _cliName,
      _cliProgram,
      _cliArgs,
      _mcpId,
      _mcpProgram,
      _mcpArgs,
      _mcpEndpoint,
      ..._shortcutCtrls.values,
    ]) {
      c.dispose();
    }
    for (final f in [
      _sessionCapFocus,
      _dailyCapFocus,
      _provNameFocus,
      _provUrlFocus,
      _provKeyFocus,
      _modelIdFocus,
      _modelNameFocus,
      _modelCtxFocus,
      _inPriceFocus,
      _outPriceFocus,
      _cacheReadPriceFocus,
      _cacheWritePriceFocus,
      _multiplierFocus,
      _tierStartFocus,
      _tierInFocus,
      _tierOutFocus,
      _tierReadFocus,
      _tierWriteFocus,
      _cliNameFocus,
      _cliProgramFocus,
      _cliArgsFocus,
      _mcpIdFocus,
      _mcpProgramFocus,
      _mcpArgsFocus,
      _mcpEndpointFocus,
      ..._shortcutFoci.values,
    ]) {
      f.dispose();
    }
    super.dispose();
  }

  void _flash(String message, {bool error = false}) {
    if (!mounted) return;
    setState(() {
      _banner = message;
      _lastBanner = message;
      _bannerError = error;
    });
  }

  Future<DesktopReply?> _run(DesktopCommand cmd, {String? okMessage}) async {
    if (_busy) return null;
    final updateSettings = widget.onSettingsUpdated;
    setState(() {
      _busy = true;
      _banner = null;
    });
    try {
      final reply = await widget.onCommand(cmd);
      // A saved limit also applies when the panel closed during the write.
      if (reply is DesktopReplySettings &&
          (mounted || cmd is DesktopCommandSetBudgetConfig)) {
        updateSettings(reply.settings);
      }
      if (!mounted) return null;
      if (okMessage != null) _flash(okMessage);
      return reply;
    } on BackendErrorRejected catch (e) {
      _flash(e.reason, error: true);
      return null;
    } on Object {
      _flash('请求失败，请检查本地服务和填写的内容', error: true);
      return null;
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _openTemplate() async {
    final current = widget.settings;
    final setup = await showDialog<FlintTemplateSetup>(
      context: context,
      barrierDismissible: false,
      builder: (_) => FlintConfigTemplateDialog(
        settings: current,
        onImport: (preview) async {
          if (!mounted ||
              widget.settings != current ||
              !await _importTemplate(preview)) {
            throw StateError('设置已更改或导入未完成');
          }
        },
      ),
    );
    if (!mounted || setup == null) return;
    if (widget.settings != current) {
      _flash('设置已更改，请重新预览模板');
      return;
    }
    _prefillProvider(setup.template, setup.provider);
  }

  Future<bool> _importTemplate(FlintTemplatePreview preview) async {
    if (_busy || preview.providersToConfigure.isNotEmpty) return false;
    for (final command in preview.commands) {
      if (!mounted || await _run(command) is! DesktopReplySettings) {
        return false;
      }
    }
    if (!mounted) return false;
    setState(() => _pendingTemplate = null);
    _flash('已导入配置模板');
    return true;
  }

  void _prefillProvider(
    FlintConfigTemplate template,
    FlintTemplateProvider provider,
  ) {
    final existing = widget.settings.providers
        .where((p) => p.name == provider.name)
        .firstOrNull;
    setState(() {
      _pendingTemplate = template;
      _templateForm = true;
      _editingProvider = true;
      _editingProviderId = existing?.id;
      _provEnabled = existing?.enabled ?? true;
      _provName.text = provider.name;
      _provFormat = provider.format;
      _provUrl.text = provider.baseUrl;
      _provKey.clear();
      _banner = null;
    });
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted && _templateForm) _provKeyFocus.requestFocus();
    });
  }

  Widget _resumeTemplate(FlintConfigTemplate template, FlintPalette p) {
    FlintTemplatePreview? preview;
    String? error;
    try {
      preview = template.preview(widget.settings);
    } on FormatException catch (e) {
      error = e.message;
    }
    final next = preview?.providersToConfigure.firstOrNull;
    return Padding(
      padding: const EdgeInsets.only(bottom: 12),
      child: Wrap(
        crossAxisAlignment: WrapCrossAlignment.center,
        spacing: 8,
        runSpacing: 8,
        children: [
          if (error != null)
            Text(error, style: FlintText.style(size: 13, color: p.muted))
          else if (next != null)
            FlintButton(
              label: '继续补填「${next.name}」的密钥',
              tonal: true,
              onPressed: _busy ? null : () => _prefillProvider(template, next),
            )
          else
            FlintButton(
              label: '模板已就绪，点击继续导入模型与路由',
              tonal: true,
              onPressed: _busy ? null : () => _importTemplate(preview!),
            ),
          FlintButton(
            label: '取消',
            onPressed: _busy
                ? null
                : () => setState(() => _pendingTemplate = null),
          ),
        ],
      ),
    );
  }

  void _openProviderEditor([ProviderConfig? existing]) {
    setState(() {
      _templateForm = false;
      _editingProvider = true;
      _editingProviderId = existing?.id;
      _provName.text = existing?.name ?? '';
      _provUrl.text = existing?.baseUrl ?? '';
      _provKey.clear();
      _provFormat = existing?.format ?? ByokFormat.openAiCompatible;
      _provEnabled = existing?.enabled ?? true;
    });
  }

  Future<void> _saveProvider() async {
    final name = _provName.text.trim();
    final url = _provUrl.text.trim();
    if (name.isEmpty || url.isEmpty) {
      _flash('请填写厂商名称和接口地址', error: true);
      return;
    }
    final id =
        _editingProviderId ??
        'p-${DateTime.now().millisecondsSinceEpoch.toRadixString(36)}';
    final key = _provKey.text.trim();
    if (_templateForm && key.isEmpty) {
      _flash('请先填写厂商密钥，再继续导入模板', error: true);
      _provKeyFocus.requestFocus();
      return;
    }
    final reply = await _run(
      DesktopCommandSaveProvider(
        provider: ProviderConfig(
          id: id,
          name: name,
          format: _provFormat,
          baseUrl: url,
          enabled: _provEnabled,
        ),
        credential: key.isEmpty ? null : key,
      ),
      okMessage: _templateForm ? null : '已保存厂商「$name」',
    );
    if (reply != null && mounted) {
      _provKey.clear();
      setState(() {
        _templateForm = false;
        _editingProvider = false;
        _fetchProviderId ??= id;
        _modelProviderId ??= id;
      });
    }
  }

  Future<void> _testProvider(ProviderConfig p) async {
    final reply = await _run(DesktopCommandTestProvider(providerId: p.id));
    if (reply is DesktopReplyProviderStatus) {
      final ok = reply.status >= 200 && reply.status < 300;
      _flash('${p.name} 连通性测试：HTTP ${reply.status}', error: !ok);
    }
  }

  Future<void> _fetchRemoteModels() async {
    final pid = _fetchProviderId ?? widget.settings.providers.firstOrNull?.id;
    if (pid == null || _fetchingModels) return;
    setState(() {
      _fetchingModels = true;
      _banner = null;
    });
    try {
      final reply = await widget.onCommand(
        DesktopCommandFetchModels(providerId: pid),
      );
      if (!mounted) return;
      if (reply is DesktopReplyModels) {
        setState(() {
          _remoteModels = reply.models;
          _remoteExpanded = true;
        });
        _flash('已拉取 ${reply.models.length} 个远端模型');
      }
    } on BackendErrorRejected catch (e) {
      _flash(e.reason, error: true);
    } on Object {
      _flash('获取远端模型列表失败', error: true);
    } finally {
      if (mounted) setState(() => _fetchingModels = false);
    }
  }

  static const _formats = [
    (
      format: ByokFormat.openAiCompatible,
      label: 'OpenAI Chat Completions',
      badge: 'OpenAI Chat',
      urlHint: 'https://api.openai.com/v1',
      note: '标准 /v1/chat/completions 接口，兼容 DeepSeek、Kimi、Qwen、OpenRouter、Ollama 与多数中转站。',
    ),
    (
      format: ByokFormat.openAiResponses,
      label: 'OpenAI Responses',
      badge: 'OpenAI Responses',
      urlHint: 'https://api.openai.com/v1/responses',
      note: 'OpenAI /v1/responses 原生接口，支持 GPT-5 / Codex / o 系列深度思考与结构化工具条目。',
    ),
    (
      format: ByokFormat.anthropic,
      label: 'Anthropic Messages',
      badge: 'Anthropic',
      urlHint: 'https://api.anthropic.com/v1',
      note: 'Anthropic /v1/messages 接口，支持 Claude 思考预算与提示词缓存。',
    ),
    (
      format: ByokFormat.gemini,
      label: 'Google Gemini',
      badge: 'Gemini',
      urlHint: 'https://generativelanguage.googleapis.com/v1beta',
      note: 'Google Gemini /v1beta 流式接口，凭据仅通过谷歌专用密钥请求头发送，绝不拼入 URL。',
    ),
  ];

  static ({
    ByokFormat format,
    String label,
    String badge,
    String urlHint,
    String note,
  })
  _formatMeta(ByokFormat format) =>
      _formats.firstWhere((item) => item.format == format);

  static int _formatIndex(ByokFormat format) =>
      _formats.indexWhere((item) => item.format == format);

  // Older settings omit the switch. Keep their overrides when editing a model.
  static bool _hasCustomPricing(ModelConfig model) =>
      model.customPricing ??
      (model.multiplier != '1' ||
          model.inputPrice != null ||
          model.outputPrice != null ||
          model.cacheReadPrice != null ||
          model.cacheWritePrice != null);

  void _openModelEditor({ModelConfig? existing, RemoteModel? fromRemote}) {
    setState(() {
      _filledQuote = null;
      _editingModel = true;
      _editingModelKey = existing == null
          ? null
          : '${existing.providerId}:${existing.modelId}';
      _modelProviderId =
          existing?.providerId ??
          _fetchProviderId ??
          widget.settings.providers.firstOrNull?.id;
      _modelId.text = existing?.modelId ?? fromRemote?.modelId ?? '';
      _modelName.text = existing?.displayName ?? fromRemote?.displayName ?? '';
      _modelCtx.text =
          (existing?.contextLimit ?? fromRemote?.inputTokenLimit)?.toString() ??
          '';
      _modelReasoning = existing?.supportsReasoning ?? true;
      _modelEnabled = existing?.enabled ?? true;
      _customPricing = existing != null && _hasCustomPricing(existing);
      _inPrice.text = existing?.inputPrice ?? '';
      _outPrice.text = existing?.outputPrice ?? '';
      _cacheReadPrice.text = existing?.cacheReadPrice ?? '';
      _cacheWritePrice.text = existing?.cacheWritePrice ?? '';
      _multiplier.text = existing?.multiplier ?? '1';
      final tier = existing?.inputTier;
      _useTier = tier != null;
      _tierStart.text = tier?.startsAt.toString() ?? '';
      _tierIn.text = tier?.inputPrice ?? '';
      _tierOut.text = tier?.outputPrice ?? '';
      _tierRead.text = tier?.cacheReadPrice ?? '';
      _tierWrite.text = tier?.cacheWritePrice ?? '';
    });
    if (_customPricing) unawaited(_loadPriceCatalog());
  }

  Future<void> _loadPriceCatalog() async {
    if (_loadingCatalog || _priceCatalog != null) return;
    _loadingCatalog = true;
    try {
      final reply = await widget.onCommand(
        const DesktopCommandGetPriceCatalog(),
      );
      if (mounted && reply is DesktopReplyPriceCatalog) {
        setState(() => _priceCatalog = reply.entries);
      }
    } on Object {
      // Manual pricing also works with older daemons without a catalog.
    } finally {
      _loadingCatalog = false;
    }
  }

  // Use the same exact vendor aliases and optional model prefix as PriceBook.
  static String _catalogKey(String value) {
    final key = value.trim();
    // PriceBook only folds ASCII. Unicode case folding can create false matches.
    return key.codeUnits.any((c) => c > 127) ? key : key.toLowerCase();
  }

  static String _vendor(String value) => switch (_catalogKey(value)) {
    'alibaba' => 'qwen',
    'zai' => 'zhipu',
    'x-ai' => 'xai',
    final id => id,
  };

  PriceCatalogEntry? _quote(ProviderConfig provider, String modelId) {
    final catalog = _priceCatalog;
    if (catalog == null) return null;
    final id = _vendor(provider.id);
    // Providers created in Settings have opaque local IDs.
    final vendor = catalog.any((entry) => entry.provider == id)
        ? id
        : _vendor(provider.name);
    final parts = _catalogKey(modelId).split('/');
    if (parts.length > 2 ||
        parts.length == 2 &&
            (parts.first.trim() != parts.first ||
                _vendor(parts.first) != vendor)) {
      return null;
    }
    return catalog
        .where(
          (entry) => entry.provider == vendor && entry.modelId == parts.last,
        )
        .firstOrNull;
  }

  // Don't silently save the previous model's quote for a new model. Keep
  // individual rates that the user has edited since filling the reference.
  void _discardStaleQuote() {
    final old = _filledQuote;
    if (old == null) return;
    final provider = widget.settings.providers
        .where((item) => item.id == _modelProviderId)
        .firstOrNull;
    if (provider != null && _quote(provider, _modelId.text) == old) return;
    _filledQuote = null;
    if (_inPrice.text == old.inputPrice) _inPrice.clear();
    if (_outPrice.text == old.outputPrice) _outPrice.clear();
    if (_cacheReadPrice.text == old.cacheReadPrice) _cacheReadPrice.clear();
    if (_cacheWritePrice.text == old.cacheWritePrice) _cacheWritePrice.clear();
  }

  Widget _referencePrice(FlintPalette p, ProviderConfig provider) {
    return ValueListenableBuilder(
      valueListenable: _modelId,
      builder: (context, value, _) {
        final quote = _quote(provider, value.text);
        if (quote == null) return const SizedBox.shrink();
        final version = quote.catalogVersion.replaceFirst(
          RegExp(r'^text-usd-'),
          '',
        );
        final rates = [
          if (quote.inputPrice case final rate?) '输入 \$$rate',
          if (quote.outputPrice case final rate?) '输出 \$$rate',
        ];
        if (rates.isEmpty) return const SizedBox.shrink();
        return Wrap(
          spacing: 12,
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            Text(
              '内置参考价（$version）：${rates.join(' / ')}',
              style: FlintText.style(size: 13, color: p.muted),
            ),
            FlintButton(
              label: '填入参考价',
              tooltip: '按每百万个词元的美元价格填入，未收录的单价保留原值。保存模型后生效。',
              size: FlintButtonSize.toolbar,
              tonal: true,
              onPressed: () {
                _filledQuote = quote;
                if (quote.inputPrice case final rate?) {
                  _inPrice.text = rate;
                }
                if (quote.outputPrice case final rate?) {
                  _outPrice.text = rate;
                }
                if (quote.cacheReadPrice case final rate?) {
                  _cacheReadPrice.text = rate;
                }
                if (quote.cacheWritePrice case final rate?) {
                  _cacheWritePrice.text = rate;
                }
              },
            ),
          ],
        );
      },
    );
  }

  String? _opt(TextEditingController c) {
    final t = c.text.trim();
    return t.isEmpty ? null : t;
  }

  Future<void> _saveModel() async {
    final pid = _modelProviderId ?? widget.settings.providers.firstOrNull?.id;
    final mid = _modelId.text.trim();
    final name = _modelName.text.trim().isEmpty ? mid : _modelName.text.trim();
    if (pid == null || mid.isEmpty) {
      _flash('请选择厂商并填写模型 ID', error: true);
      return;
    }
    final ctx = _modelCtx.text.trim().isEmpty
        ? null
        : int.tryParse(_modelCtx.text.trim());
    if (_modelCtx.text.trim().isNotEmpty && (ctx == null || ctx <= 0)) {
      _flash('上下文容量须为正整数', error: true);
      return;
    }
    InputPriceTier? tier;
    if (_customPricing && _useTier) {
      final start = int.tryParse(_tierStart.text.trim());
      if (start == null || start <= 0) {
        _flash('阶梯起始 Token 数须为正整数', error: true);
        return;
      }
      tier = InputPriceTier(
        startsAt: start,
        inputPrice: _opt(_tierIn),
        outputPrice: _opt(_tierOut),
        cacheReadPrice: _opt(_tierRead),
        cacheWritePrice: _opt(_tierWrite),
      );
    }
    final reply = await _run(
      DesktopCommandSaveModel(
        model: ModelConfig(
          providerId: pid,
          modelId: mid,
          displayName: name,
          contextLimit: ctx,
          supportsReasoning: _modelReasoning,
          customPricing: _customPricing,
          inputPrice: _customPricing ? _opt(_inPrice) : null,
          outputPrice: _customPricing ? _opt(_outPrice) : null,
          cacheReadPrice: _customPricing ? _opt(_cacheReadPrice) : null,
          cacheWritePrice: _customPricing ? _opt(_cacheWritePrice) : null,
          inputTier: tier,
          multiplier: _customPricing && _multiplier.text.trim().isNotEmpty
              ? _multiplier.text.trim()
              : '1',
          enabled: _modelEnabled,
        ),
      ),
      okMessage: '已保存模型「$name」',
    );
    if (reply != null && mounted) {
      setState(() => _editingModel = false);
    }
  }

  Future<void> _updateRouting(
    ModelRole role,
    ModelRef? model,
    String? cli,
  ) async {
    final cur = widget.settings.routing;
    final next = RoleRouting(
      planner: role == ModelRole.planner ? model : cur.planner,
      plannerCli: role == ModelRole.planner ? cli : cur.plannerCli,
      executor: role == ModelRole.executor ? model : cur.executor,
      executorCli: role == ModelRole.executor ? cli : cur.executorCli,
      summarizer: role == ModelRole.summarizer ? model : cur.summarizer,
      summarizerCli: role == ModelRole.summarizer ? cli : cur.summarizerCli,
    );
    await _run(DesktopCommandSetRouting(routing: next), okMessage: '已更新角色路由配置');
  }

  KeyEventResult _onKey(FocusNode _, KeyEvent event) {
    if (event is KeyUpEvent) return KeyEventResult.ignored;
    if (editorIsComposing) return KeyEventResult.skipRemainingHandlers;
    if (const SingleActivator(LogicalKeyboardKey.escape)
        .accepts(event, HardwareKeyboard.instance)) {
      widget.onClose();
      return KeyEventResult.handled;
    }
    return KeyEventResult.ignored;
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return FocusScope(
      node: _scope,
      onKeyEvent: _onKey,
      child: Material(
        color: p.bg,
        child: Row(
          children: [
            SizedBox(
              width: 268,
              child: ColoredBox(
                color: p.sidebar,
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    Padding(
                      padding: const EdgeInsets.fromLTRB(12, 14, 12, 12),
                      child: FlintButton(
                        icon: FlintGlyph.arrowLeft,
                        label: '返回应用',
                        expand: true,
                        alignment: Alignment.centerLeft,
                        onPressed: widget.onClose,
                      ),
                    ),
                    Padding(
                      padding: const EdgeInsets.symmetric(horizontal: 12),
                      child: FlintField(
                        controller: _searchCtrl,
                        focusNode: _searchFocus,
                        hint: '搜索设置',
                        prefix: FlintGlyph.search,
                        onRail: true,
                      ),
                    ),
                    const SizedBox(height: 16),
                    Expanded(
                      child: ValueListenableBuilder<TextEditingValue>(
                        valueListenable: _searchCtrl,
                        builder: (context, value, _) {
                          final q = value.text.trim().toLowerCase();
                          final visible = <int>[
                            for (var i = 0; i < _sections.length; i++)
                              if ((i != _updatesSection ||
                                      widget.updates != null && q.isNotEmpty) &&
                                  (q.isEmpty ||
                                      _sections[i].label.toLowerCase().contains(
                                        q,
                                      ) ||
                                      _sections[i].keywords.contains(q)))
                                i,
                          ];
                          final activePos = visible.indexOf(_section);
                          return SingleChildScrollView(
                            padding: const EdgeInsets.symmetric(
                              horizontal: 10,
                              vertical: 4,
                            ),
                            child: FlintPillTabs(
                              vertical: true,
                              labels: [
                                for (final i in visible) _sections[i].label,
                              ],
                              icons: [
                                for (final i in visible) _sections[i].icon,
                              ],
                              index: activePos,
                              itemHeight: FlintButtonSize.compact.height,
                              fontSize: 14,
                              onChanged: (pos) {
                                final next = visible[pos];
                                if (next == _section) return;
                                setState(() {
                                  _sectionDir = next > _section ? 1.0 : -1.0;
                                  _section = next;
                                });
                                if (next == 3 && !_mcpLoaded) {
                                  unawaited(_loadMcpServers());
                                }
                                if (next == _budgetSection) {
                                  unawaited(_loadDaily());
                                }
                              },
                            ),
                          );
                        },
                      ),
                    ),
                    if (widget.updates case final updates?)
                      ListenableBuilder(
                        listenable: _searchCtrl,
                        builder: (context, child) =>
                            _searchCtrl.text.trim().isEmpty
                            ? child!
                            : const SizedBox.shrink(),
                        child: Padding(
                          padding: const EdgeInsets.fromLTRB(12, 8, 12, 14),
                          child: ListenableBuilder(
                            listenable: updates,
                            builder: (context, _) => FlintButton(
                              icon: FlintGlyph.download,
                              label: '应用更新',
                              tooltip: updates.hint ?? '检查更新',
                              selected: _section == _updatesSection,
                              tonal: updates.hint != null,
                              expand: true,
                              alignment: Alignment.centerLeft,
                              onPressed: () => setState(() {
                                _sectionDir = 1;
                                _section = _updatesSection;
                              }),
                            ),
                          ),
                        ),
                      ),
                  ],
                ),
              ),
            ),
            Expanded(
              child: Align(
                alignment: Alignment.topCenter,
                child: ConstrainedBox(
                  constraints: const BoxConstraints(maxWidth: 860),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: [
                      FlintAccordion(
                        expanded: _banner != null,
                        child: Padding(
                          padding: const EdgeInsets.fromLTRB(28, 16, 28, 0),
                          child: DecoratedBox(
                            decoration: BoxDecoration(
                              color: _bannerError ? p.elevated : p.surface,
                              borderRadius: BorderRadius.circular(10),
                            ),
                            child: Padding(
                              padding: const EdgeInsets.symmetric(
                                horizontal: 14,
                                vertical: 10,
                              ),
                              child: Row(
                                children: [
                                  Expanded(
                                    child: Text(
                                      _banner ?? _lastBanner,
                                      style: FlintText.style(
                                        size: 13,
                                        color: p.fg,
                                        weight: _bannerError
                                            ? FontWeight.w600
                                            : FontWeight.w400,
                                      ),
                                    ),
                                  ),
                                  FlintButton(
                                    size: FlintButtonSize.toolbar,
                                    icon: FlintGlyph.close,
                                    tooltip: '关闭提示',
                                    onPressed: () =>
                                        setState(() => _banner = null),
                                  ),
                                ],
                              ),
                            ),
                          ),
                        ),
                      ),
                      Expanded(
                        child: FlintSlideSwitch(
                          direction: _sectionDir,
                          axis: Axis.vertical,
                          distance: 8,
                          child: KeyedSubtree(
                            key: ValueKey(_section),
                            child: switch (_section) {
                              0 => _buildProvidersSection(p),
                              1 => _buildModelsSection(p),
                              2 => _buildRoutingSection(p),
                              3 => _buildMcpSection(p),
                              _workspaceSection => _buildWorkspaceSection(),
                              _updatesSection => _buildUpdatesSection(
                                p,
                                widget.updates!,
                              ),
                              _cliSection => _buildCliSection(p),
                              _budgetSection => _buildBudgetSection(p),
                              _skillsSection => _SkillsSection(
                                key: ValueKey(widget.workspaceId),
                                workspaceId: widget.workspaceId,
                                command: widget.onCommand,
                              ),
                              _stopHookSection => _StopHookSection(
                                workspaces: widget.workspaces,
                                activeWorkspaceId: widget.activeWorkspaceId,
                                onCommand: widget.onCommand,
                              ),
                              _snippetsSection => PromptSnippetSettings(
                                store: widget.snippetStore,
                              ),
                              _connectionsSection => RemoteDaemonPanel(
                                store: _profiles,
                                transport: widget.transport,
                              ),
                              _pluginsSection => _PluginsSection(
                                workspaces: widget.workspaces,
                                activeWorkspaceId: widget.activeWorkspaceId,
                                onCommand: widget.onCommand,
                              ),
                              _ => _buildGeneralSection(p),
                            },
                          ),
                        ),
                      ),
                    ],
                  ),
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }

  Widget _buildUpdatesSection(FlintPalette p, FlintUpdates updates) {
    String size(int bytes) => bytes < 1024
        ? '$bytes B'
        : bytes < 1024 * 1024
        ? '${(bytes / 1024).toStringAsFixed(1)} KiB'
        : '${(bytes / (1024 * 1024)).toStringAsFixed(1)} MiB';
    return ListenableBuilder(
      listenable: updates,
      builder: (context, _) {
        final state = updates.state;
        final version = state?.version;
        final phase = state?.phase;
        final ready = phase == UpdatePhase.ready;
        final downloading = phase == UpdatePhase.downloading;
        final verifying = phase == UpdatePhase.verifying;
        final checking =
            phase == UpdatePhase.checking ||
            (state == null && updates.message == null);
        final checked = updates.lastChecked;
        final title = switch (phase) {
          UpdatePhase.current => '已是最新版本',
          _ when checking => '正在检查更新…',
          _ when version != null => 'Flint $version',
          _ => '暂时无法检查更新',
        };
        final detail =
            updates.message ??
            switch (phase) {
              UpdatePhase.current when checked != null =>
                '上次检查  ${checked.month} 月 ${checked.day} 日  ${TimeOfDay.fromDateTime(checked).format(context)}',
              UpdatePhase.available => '发现新版本  ·  ${size(state!.total)}',
              UpdatePhase.downloading =>
                '正在下载 ${(updates.progress * 100).floor()}%  ·  ${size(state!.downloaded)} / ${size(state.total)}',
              UpdatePhase.verifying => '正在校验并解压…',
              UpdatePhase.ready =>
                updates.applying ? '正在重启…' : '校验通过，重启后将自动打开新版 Flint。',
              UpdatePhase.failed => '请稍后重试。',
              _ => null,
            };
        final action =
            version != null &&
                (ready ||
                    phase == UpdatePhase.available ||
                    phase == UpdatePhase.failed)
            ? FlintButton(
                icon: ready ? FlintGlyph.refresh : FlintGlyph.download,
                label: ready
                    ? '重启并更新'
                    : phase == UpdatePhase.failed
                    ? '重新下载'
                    : '下载更新',
                primary: true,
                onPressed: !updates.canAct
                    ? null
                    : ready
                    ? updates.apply
                    : updates.download,
              )
            : null;
        final summary = Row(
          spacing: 14,
          children: [
            DecoratedBox(
              decoration: BoxDecoration(
                color: p.elevated,
                shape: BoxShape.circle,
              ),
              child: Padding(
                padding: const EdgeInsets.all(11),
                child: AnimatedSwitcher(
                  duration: MediaQuery.disableAnimationsOf(context)
                      ? Duration.zero
                      : const Duration(milliseconds: 220),
                  switchInCurve: const Interval(
                    0.45,
                    1.0,
                    curve: FlintMotion.easeOut,
                  ),
                  switchOutCurve: const Interval(
                    0.0,
                    0.45,
                    curve: FlintMotion.easeExit,
                  ),
                  child: checking || verifying
                      ? FlintSpinner(
                          key: ValueKey(
                            verifying ? 'update-verifying' : 'update-checking',
                          ),
                          size: 20,
                          strokeWidth: 1.8,
                          color: p.fg,
                          dashed: verifying,
                        )
                      : FlintIcon(
                          switch (phase) {
                            UpdatePhase.current ||
                            UpdatePhase.ready => FlintGlyph.check,
                            UpdatePhase.downloading ||
                            UpdatePhase.available => FlintGlyph.download,
                            _ => FlintGlyph.refresh,
                          },
                          key: ValueKey(phase),
                          size: 20,
                          color: p.fg,
                        ),
                ),
              ),
            ),
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 5,
                children: [
                  Text(
                    title,
                    style: FlintText.style(
                      size: 17,
                      weight: FontWeight.w600,
                      color: p.fg,
                    ),
                  ),
                  if (detail != null)
                    Text(
                      detail,
                      style: FlintText.style(
                        size: 14,
                        height: 1.45,
                        color: p.muted,
                      ),
                    ),
                ],
              ),
            ),
          ],
        );
        return ListView(
          padding: const EdgeInsets.fromLTRB(28, 24, 28, 36),
          children: [
            _SectionHeader(
              title: '应用更新',
              subtitle: state == null
                  ? 'Flint 桌面端'
                  : '当前版本  ${state.currentVersion}',
              trailing: FlintButton(
                size: FlintButtonSize.toolbar,
                icon: FlintGlyph.refresh,
                label: '检查更新',
                tonal: true,
                onPressed: updates.canCheck ? updates.check : null,
              ),
            ),
            _SettingsCard(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 16,
                children: [
                  if (action == null)
                    summary
                  else
                    LayoutBuilder(
                      builder: (context, constraints) {
                        if (constraints.maxWidth < 460) {
                          return Column(
                            crossAxisAlignment: CrossAxisAlignment.start,
                            spacing: 14,
                            children: [summary, action],
                          );
                        }
                        return Row(
                          spacing: 16,
                          children: [
                            Expanded(child: summary),
                            action,
                          ],
                        );
                      },
                    ),
                  if (downloading || verifying)
                    Column(
                      crossAxisAlignment: CrossAxisAlignment.stretch,
                      spacing: 6,
                      children: [
                        Row(
                          mainAxisAlignment: MainAxisAlignment.spaceBetween,
                          children: [
                            Text(
                              verifying ? '正在校验完整性' : '下载进度',
                              style: FlintText.style(size: 12, color: p.muted),
                            ),
                            if (downloading)
                              Text(
                                '${(updates.progress * 100).floor()}%',
                                style: FlintText.style(
                                  size: 12,
                                  weight: FontWeight.w500,
                                  color: p.fg,
                                  monospace: true,
                                ),
                              ),
                          ],
                        ),
                        LinearProgressIndicator(
                          value: verifying ? null : updates.progress,
                          backgroundColor: p.divider,
                          color: p.fg,
                          minHeight: 5,
                          borderRadius: BorderRadius.circular(3),
                        ),
                      ],
                    ),
                ],
              ),
            ),
            Text(
              ready ? '重启会关闭当前窗口，工作区、会话记录和设置都会保留。' : '启动时自动检查更新。由你决定何时下载和重启。',
              style: FlintText.style(size: 13, height: 1.6, color: p.muted),
            ),
            if (state?.notes case final notes? when notes.isNotEmpty) ...[
              const SizedBox(height: 24),
              Text(
                '更新说明',
                style: FlintText.style(
                  size: 15,
                  weight: FontWeight.w600,
                  color: p.fg,
                ),
              ),
              const SizedBox(height: 10),
              Container(
                width: double.infinity,
                padding: const EdgeInsets.all(16),
                decoration: BoxDecoration(
                  color: p.surface,
                  borderRadius: BorderRadius.circular(12),
                ),
                child: SelectionArea(child: FlintMarkdown(text: notes)),
              ),
            ],
          ],
        );
      },
    );
  }

  bool _editingInline(ProviderConfig provider) =>
      _editingProvider && !_templateForm && _editingProviderId == provider.id;

  Widget _buildProvidersSection(FlintPalette p) {
    final providers = widget.settings.providers;
    return ListView(
      padding: const EdgeInsets.fromLTRB(28, 24, 28, 36),
      children: [
        _SectionHeader(
          title: '厂商与密钥',
          subtitle: '密钥由本机系统密钥库保管，不会随模板导出。',
          trailing: Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              FlintButton(
                size: FlintButtonSize.toolbar,
                label: '导入 / 导出模板',
                tonal: true,
                onPressed: _busy ? null : _openTemplate,
              ),
              FlintButton(
                size: FlintButtonSize.toolbar,
                icon: FlintGlyph.plus,
                label: '添加厂商',
                primary: true,
                onPressed: _busy ? null : () => _openProviderEditor(),
              ),
            ],
          ),
        ),
        if (_pendingTemplate case final template? when !_templateForm)
          _resumeTemplate(template, p),
        FlintAccordion(
          expanded:
              _editingProvider && (_templateForm || _editingProviderId == null),
          child: _buildProviderForm(p),
        ),
        if (providers.isEmpty)
          _EmptySettingsCard(
            title: '尚未配置任何厂商',
            subtitle: '点击右上角「添加厂商」配置 OpenAI Chat、OpenAI Responses、Anthropic、Google Gemini 或本地回环接口。',
          )
        else
          for (final prov in providers) ...[
            _SettingsCard(
              child: Row(
                spacing: 8,
                children: [
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      spacing: 3,
                      children: [
                        Row(
                          spacing: 8,
                          children: [
                            Flexible(
                              child: Text(
                                prov.name,
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                                style: FlintText.style(
                                  size: 14,
                                  weight: FontWeight.w500,
                                  color: p.fg,
                                ),
                              ),
                            ),
                            Text(
                              _formatMeta(prov.format).badge,
                              style: FlintText.style(size: 11, color: p.muted),
                            ),
                          ],
                        ),
                        Text(
                          prov.baseUrl,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: FlintText.style(
                            size: 12,
                            color: p.muted,
                            monospace: true,
                          ),
                        ),
                      ],
                    ),
                  ),
                  FlintSwitch(
                    value: prov.enabled,
                    onChanged: _busy
                        ? null
                        : () => unawaited(
                            _run(
                              DesktopCommandSaveProvider(
                                provider: ProviderConfig(
                                  id: prov.id,
                                  name: prov.name,
                                  format: prov.format,
                                  baseUrl: prov.baseUrl,
                                  enabled: !prov.enabled,
                                ),
                              ),
                            ),
                          ),
                  ),
                  FlintButton(
                    size: FlintButtonSize.toolbar,
                    label: '测试',
                    tonal: true,
                    onPressed: _busy
                        ? null
                        : () => unawaited(_testProvider(prov)),
                  ),
                  FlintButton(
                    size: FlintButtonSize.toolbar,
                    label: _editingInline(prov) ? '收起' : '编辑',
                    tonal: true,
                    selected: _editingInline(prov),
                    onPressed: () {
                      if (_editingInline(prov)) {
                        setState(() => _editingProvider = false);
                      } else {
                        _openProviderEditor(prov);
                      }
                    },
                  ),
                  FlintButton(
                    size: FlintButtonSize.toolbar,
                    icon: FlintGlyph.trash,
                    tooltip: '删除厂商',
                    onPressed: _busy
                        ? null
                        : () => unawaited(
                            _run(
                              DesktopCommandRemoveProvider(providerId: prov.id),
                              okMessage: '已删除厂商「${prov.name}」',
                            ),
                          ),
                  ),
                ],
              ),
            ),
            FlintAccordion(
              expanded: _editingInline(prov),
              child: _buildProviderForm(p),
            ),
          ],
      ],
    );
  }

  Widget _buildProviderForm(FlintPalette p) => _SettingsCard(
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 12,
      children: [
        Text(
          _editingProviderId == null ? '新增厂商' : '编辑厂商',
          style: FlintText.style(
            size: 14,
            weight: FontWeight.w600,
            color: p.fg,
          ),
        ),
        _FormRow(
          label: '名称',
          child: FlintField(
            controller: _provName,
            focusNode: _provNameFocus,
            hint: '例如 DeepSeek / OpenAI / Anthropic / Gemini',
            onRail: true,
          ),
        ),
        _FormRow(
          label: '协议格式',
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            spacing: 6,
            children: [
              FlintPopoverMenu(
                label: _formatMeta(_provFormat).label,
                options: [for (final item in _formats) item.label],
                index: _formatIndex(_provFormat),
                onSelected: (i) =>
                    setState(() => _provFormat = _formats[i].format),
              ),
              Text(
                _formatMeta(_provFormat).note,
                style: FlintText.style(size: 12, color: p.muted, height: 1.45),
              ),
            ],
          ),
        ),
        _FormRow(
          label: '接口地址',
          child: FlintField(
            controller: _provUrl,
            focusNode: _provUrlFocus,
            hint: _formatMeta(_provFormat).urlHint,
            onRail: true,
          ),
        ),
        _FormRow(
          label: 'API Key',
          child: FlintField(
            controller: _provKey,
            focusNode: _provKeyFocus,
            hint: _editingProviderId == null || _templateForm
                ? '输入厂商 API 密钥'
                : '留空则保持原有密钥不变',
            obscure: true,
            onRail: true,
          ),
        ),
        Row(
          mainAxisAlignment: MainAxisAlignment.end,
          spacing: 8,
          children: [
            FlintButton(
              label: '取消',
              onPressed: _busy
                  ? null
                  : () => setState(() {
                      _provKey.clear();
                      _templateForm = false;
                      _editingProvider = false;
                    }),
            ),
            FlintButton(
              label: '保存厂商',
              primary: true,
              onPressed: _busy ? null : () => unawaited(_saveProvider()),
            ),
          ],
        ),
      ],
    ),
  );

  Widget _buildModelsSection(FlintPalette p) {
    final providers = widget.settings.providers;
    final models = widget.settings.models;
    final providerNames = {for (final pr in providers) pr.id: pr.name};
    final selectedFetchIdx = providers.indexWhere(
      (pr) => pr.id == _fetchProviderId,
    );

    return ListView(
      padding: const EdgeInsets.fromLTRB(28, 24, 28, 36),
      children: [
        _SectionHeader(
          title: '模型与费率',
          subtitle: '默认自动匹配内置价目表与上下文容量。开启自定义定价后可调整单价和倍率。',
          trailing: FlintButton(
            size: FlintButtonSize.toolbar,
            icon: FlintGlyph.plus,
            label: '添加模型',
            primary: true,
            onPressed: providers.isEmpty ? null : () => _openModelEditor(),
          ),
        ),
        if (providers.isNotEmpty)
          _SettingsCard(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 10,
              children: [
                Row(
                  spacing: 10,
                  children: [
                    Expanded(
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        spacing: 2,
                        children: [
                          Text(
                            '一键获取远端模型',
                            style: FlintText.style(
                              size: 13,
                              weight: FontWeight.w500,
                              color: p.fg,
                            ),
                          ),
                          Text(
                            '从所选厂商的 /models 接口拉取目录并快速添加。',
                            style: FlintText.style(size: 12, color: p.muted),
                          ),
                        ],
                      ),
                    ),
                    Flexible(
                      child: FlintPopoverMenu(
                        label: selectedFetchIdx >= 0
                            ? providers[selectedFetchIdx].name
                            : providers.first.name,
                        options: [for (final pr in providers) pr.name],
                        index: selectedFetchIdx >= 0 ? selectedFetchIdx : 0,
                        onSelected: (i) =>
                            setState(() => _fetchProviderId = providers[i].id),
                      ),
                    ),
                    FlintButton(
                      icon: FlintGlyph.download,
                      label: _fetchingModels ? '获取中…' : '获取模型',
                      tonal: true,
                      onPressed: _fetchingModels
                          ? null
                          : () => unawaited(_fetchRemoteModels()),
                    ),
                  ],
                ),
                FlintAccordion(
                  expanded: _remoteModels.isNotEmpty,
                  child: Align(
                    alignment: Alignment.centerLeft,
                    child: FlintButton(
                      size: FlintButtonSize.toolbar,
                      icon: _remoteExpanded
                          ? FlintGlyph.chevronDown
                          : FlintGlyph.chevronRight,
                      label:
                          '${_remoteExpanded ? '收起' : '展开'}远端模型列表（${_remoteModels.length}）',
                      onPressed: () =>
                          setState(() => _remoteExpanded = !_remoteExpanded),
                    ),
                  ),
                ),
                FlintAccordion(
                  expanded: _remoteExpanded && _remoteModels.isNotEmpty,
                  child: ConstrainedBox(
                    constraints: const BoxConstraints(maxHeight: 220),
                    child: ListView.builder(
                      shrinkWrap: true,
                      itemCount: _remoteModels.length,
                      itemBuilder: (context, i) {
                        final rm = _remoteModels[i];
                        final exists = models.any(
                          (m) =>
                              m.providerId == _fetchProviderId &&
                              m.modelId == rm.modelId,
                        );
                        return Padding(
                          padding: const EdgeInsets.symmetric(vertical: 5),
                          child: Row(
                            spacing: 8,
                            children: [
                              Expanded(
                                child: Text(
                                  rm.displayName == rm.modelId
                                      ? rm.modelId
                                      : '${rm.displayName} (${rm.modelId})',
                                  maxLines: 1,
                                  overflow: TextOverflow.ellipsis,
                                  style: FlintText.style(
                                    size: 12,
                                    color: p.fg,
                                    monospace: true,
                                  ),
                                ),
                              ),
                              FlintButton(
                                size: FlintButtonSize.toolbar,
                                label: exists ? '已添加' : '添加',
                                tonal: !exists,
                                onPressed: exists
                                    ? null
                                    : () => _openModelEditor(fromRemote: rm),
                              ),
                            ],
                          ),
                        );
                      },
                    ),
                  ),
                ),
              ],
            ),
          ),
        FlintAccordion(
          expanded: _editingModel && _editingModelKey == null,
          child: _buildModelForm(p, providers),
        ),
        if (models.isEmpty)
          _EmptySettingsCard(
            title: '尚未配置任何模型',
            subtitle: providers.isEmpty
                ? '请先在「厂商与密钥」中添加一个厂商。'
                : '可点击「获取模型」一键拉取，或点击右上角「添加模型」手动录入。',
          )
        else
          for (final m in models) ...[
            _SettingsCard(
              child: Row(
                spacing: 8,
                children: [
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      spacing: 3,
                      children: [
                        Row(
                          spacing: 8,
                          children: [
                            Flexible(
                              flex: 2,
                              child: Text(
                                m.displayName,
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                                style: FlintText.style(
                                  size: 14,
                                  weight: FontWeight.w500,
                                  color: p.fg,
                                ),
                              ),
                            ),
                            Flexible(
                              child: Text(
                                providerNames[m.providerId] ?? m.providerId,
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                                style: FlintText.style(
                                  size: 11,
                                  color: p.muted,
                                ),
                              ),
                            ),
                          ],
                        ),
                        Text(
                          [
                            m.modelId,
                            if (m.contextLimit case final c?)
                              '${(c / 1000).round()}K 上下文',
                            if (_hasCustomPricing(m))
                              '自定义定价 · ${m.multiplier}x'
                            else
                              '自动匹配价格',
                          ].join(' · '),
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: FlintText.style(
                            size: 12,
                            color: p.muted,
                            monospace: true,
                          ),
                        ),
                      ],
                    ),
                  ),
                  FlintSwitch(
                    value: m.enabled,
                    onChanged: _busy
                        ? null
                        : () => unawaited(
                            _run(
                              DesktopCommandSaveModel(
                                model: ModelConfig(
                                  providerId: m.providerId,
                                  modelId: m.modelId,
                                  displayName: m.displayName,
                                  contextLimit: m.contextLimit,
                                  supportsReasoning: m.supportsReasoning,
                                  customPricing: m.customPricing,
                                  inputPrice: m.inputPrice,
                                  outputPrice: m.outputPrice,
                                  cacheReadPrice: m.cacheReadPrice,
                                  cacheWritePrice: m.cacheWritePrice,
                                  inputTier: m.inputTier,
                                  multiplier: m.multiplier,
                                  enabled: !m.enabled,
                                ),
                              ),
                            ),
                          ),
                  ),
                  FlintButton(
                    size: FlintButtonSize.toolbar,
                    label:
                        _editingModel &&
                            _editingModelKey == '${m.providerId}:${m.modelId}'
                        ? '收起'
                        : '编辑',
                    tonal: true,
                    selected:
                        _editingModel &&
                        _editingModelKey == '${m.providerId}:${m.modelId}',
                    onPressed: () {
                      final key = '${m.providerId}:${m.modelId}';
                      if (_editingModel && _editingModelKey == key) {
                        setState(() => _editingModel = false);
                      } else {
                        _openModelEditor(existing: m);
                      }
                    },
                  ),
                  FlintButton(
                    size: FlintButtonSize.toolbar,
                    icon: FlintGlyph.trash,
                    tooltip: '删除模型',
                    onPressed: _busy
                        ? null
                        : () => unawaited(
                            _run(
                              DesktopCommandRemoveModel(model: m.modelRef),
                              okMessage: '已删除模型「${m.displayName}」',
                            ),
                          ),
                  ),
                ],
              ),
            ),
            FlintAccordion(
              expanded:
                  _editingModel &&
                  _editingModelKey == '${m.providerId}:${m.modelId}',
              child: _buildModelForm(p, providers),
            ),
          ],
      ],
    );
  }

  Widget _buildModelForm(FlintPalette p, List<ProviderConfig> providers) {
    final provIdx = providers.indexWhere((pr) => pr.id == _modelProviderId);
    return _SettingsCard(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 12,
        children: [
          Text(
            '模型配置',
            style: FlintText.style(
              size: 14,
              weight: FontWeight.w600,
              color: p.fg,
            ),
          ),
          if (providers.isNotEmpty)
            _FormRow(
              label: '归属厂商',
              child: FlintPopoverMenu(
                label: provIdx >= 0
                    ? providers[provIdx].name
                    : providers.first.name,
                options: [for (final pr in providers) pr.name],
                index: provIdx >= 0 ? provIdx : 0,
                onSelected: (i) => setState(() {
                  _modelProviderId = providers[i].id;
                  _discardStaleQuote();
                }),
              ),
            ),
          _FormRow(
            label: '模型 ID',
            child: FlintField(
              controller: _modelId,
              focusNode: _modelIdFocus,
              hint: '例如 deepseek-chat / gpt-5.4 / claude-sonnet-4-6',
              onRail: true,
            ),
          ),
          _FormRow(
            label: '显示名称',
            child: FlintField(
              controller: _modelName,
              focusNode: _modelNameFocus,
              hint: '留空默认使用模型 ID',
              onRail: true,
            ),
          ),
          _FormRow(
            label: '上下文容量',
            child: FlintField(
              controller: _modelCtx,
              focusNode: _modelCtxFocus,
              hint: '留空自动匹配内置默认容量（如 1000000）',
              onRail: true,
            ),
          ),
          _ToggleRow(
            title: '支持思考强度',
            subtitle: '开启后可在输入框选择 关闭 / 低 / 中 / 高 / 极高。',
            value: _modelReasoning,
            onChanged: () => setState(() => _modelReasoning = !_modelReasoning),
          ),
          _ToggleRow(
            title: '自定义单价与倍率',
            subtitle: '关闭时自动匹配参考价。未收录的模型显示费用未知。',
            value: _customPricing,
            onChanged: () {
              setState(() => _customPricing = !_customPricing);
              if (_customPricing) unawaited(_loadPriceCatalog());
            },
          ),
          FlintAccordion(
            expanded: _customPricing,
            child: Padding(
              padding: const EdgeInsets.only(top: 4),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                spacing: 10,
                children: [
                  if (provIdx >= 0 && _priceCatalog != null)
                    _referencePrice(p, providers[provIdx]),
                  Row(
                    spacing: 10,
                    children: [
                      Expanded(
                        child: FlintField(
                          controller: _inPrice,
                          focusNode: _inPriceFocus,
                          hint: r'输入 $/1M',
                          onRail: true,
                        ),
                      ),
                      Expanded(
                        child: FlintField(
                          controller: _outPrice,
                          focusNode: _outPriceFocus,
                          hint: r'输出 $/1M',
                          onRail: true,
                        ),
                      ),
                    ],
                  ),
                  Row(
                    spacing: 10,
                    children: [
                      Expanded(
                        child: FlintField(
                          controller: _cacheReadPrice,
                          focusNode: _cacheReadPriceFocus,
                          hint: r'缓存读 $/1M',
                          onRail: true,
                        ),
                      ),
                      Expanded(
                        child: FlintField(
                          controller: _cacheWritePrice,
                          focusNode: _cacheWritePriceFocus,
                          hint: r'缓存写 $/1M',
                          onRail: true,
                        ),
                      ),
                      SizedBox(
                        width: 96,
                        child: FlintField(
                          controller: _multiplier,
                          focusNode: _multiplierFocus,
                          hint: '倍率 1',
                          onRail: true,
                        ),
                      ),
                    ],
                  ),
                  _ToggleRow(
                    title: '启用输入阶梯定价',
                    subtitle: '单次输入达到起始数量时，整笔按第二档计费。',
                    value: _useTier,
                    onChanged: () => setState(() => _useTier = !_useTier),
                  ),
                  FlintAccordion(
                    expanded: _useTier,
                    child: Padding(
                      padding: const EdgeInsets.only(top: 4),
                      child: Column(
                        spacing: 10,
                        children: [
                          FlintField(
                            controller: _tierStart,
                            focusNode: _tierStartFocus,
                            hint: '第二档起始 Token（如 200000）',
                            onRail: true,
                          ),
                          Row(
                            spacing: 10,
                            children: [
                              Expanded(
                                child: FlintField(
                                  controller: _tierIn,
                                  focusNode: _tierInFocus,
                                  hint: r'二档输入 $/1M',
                                  onRail: true,
                                ),
                              ),
                              Expanded(
                                child: FlintField(
                                  controller: _tierOut,
                                  focusNode: _tierOutFocus,
                                  hint: r'二档输出 $/1M',
                                  onRail: true,
                                ),
                              ),
                            ],
                          ),
                          Row(
                            spacing: 10,
                            children: [
                              Expanded(
                                child: FlintField(
                                  controller: _tierRead,
                                  focusNode: _tierReadFocus,
                                  hint: r'二档缓存读 $/1M',
                                  onRail: true,
                                ),
                              ),
                              Expanded(
                                child: FlintField(
                                  controller: _tierWrite,
                                  focusNode: _tierWriteFocus,
                                  hint: r'二档缓存写 $/1M',
                                  onRail: true,
                                ),
                              ),
                            ],
                          ),
                        ],
                      ),
                    ),
                  ),
                ],
              ),
            ),
          ),
          Row(
            mainAxisAlignment: MainAxisAlignment.end,
            spacing: 8,
            children: [
              FlintButton(
                label: '取消',
                onPressed: () => setState(() => _editingModel = false),
              ),
              FlintButton(
                label: '保存模型',
                primary: true,
                onPressed: _busy ? null : () => unawaited(_saveModel()),
              ),
            ],
          ),
        ],
      ),
    );
  }

  void _syncBudget(BudgetConfig budget) {
    _warnPercent = budget.contextWarnPercent;
    _confirmBudget = budget.confirmBeforeOverBudget;
    _sessionCap.text = switch (budget.sessionBudgetUsdMicros) {
      final amount? => formatBudgetUsd(amount),
      null => '',
    };
    _dailyCap.text = switch (budget.dailyBudgetUsdMicros) {
      final amount? => formatBudgetUsd(amount),
      null => '',
    };
  }

  Future<void> _loadDaily() async {
    final request = ++_dailyRequest;
    BudgetSummary? summary;
    try {
      summary = await readBudgetSummary(widget.onCommand, null);
    } on Object {
      // An offline ledger must never be presented as a zero balance.
    }
    if (mounted && request == _dailyRequest) setState(() => _today = summary);
  }

  Future<void> _saveBudget() async {
    late final BudgetConfig budget;
    try {
      budget = BudgetConfig(
        contextWarnPercent: _warnPercent,
        sessionBudgetUsdMicros: parseBudgetUsd(_sessionCap.text),
        dailyBudgetUsdMicros: parseBudgetUsd(_dailyCap.text),
        confirmBeforeOverBudget: _confirmBudget,
      );
    } on FormatException {
      _flash('预算请填有效的正数，最多六位小数，留空表示不限制', error: true);
      return;
    }
    final reply = await _run(DesktopCommandSetBudgetConfig(budget: budget));
    if (!mounted || reply == null) return;
    if (reply is! DesktopReplySettings) {
      _flash('未收到保存确认，请重试', error: true);
      return;
    }
    _syncBudget(reply.settings.budget);
    _flash('预算设置已保存');
  }

  Widget _buildBudgetSection(FlintPalette p) {
    final today = _today;
    final dailyCost = switch (today) {
      null => '暂时无法获取',
      BudgetSummary(
        dailyHasUnknownCost: true,
        dailyUsdMicros: WireU64(value: '0'),
      ) =>
        '费用未知',
      _ => '${formatBudgetUsd(today.dailyUsdMicros)} 美元',
    };
    final choices = {70, 80, 90, _warnPercent}.toList()..sort();
    final label = FlintText.style(
      size: 14,
      weight: FontWeight.w500,
      color: p.fg,
    );
    return ListView(
      padding: const EdgeInsets.fromLTRB(28, 24, 28, 36),
      children: [
        const _SectionHeader(
          title: '费用上限与上下文提醒',
          subtitle: '按 UTC 自然日统计所有会话。提醒不会中断正在执行的任务。',
        ),
        _SettingsCard(
          key: const ValueKey('budget-card'),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            spacing: 12,
            children: [
              Row(
                children: [
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      spacing: 4,
                      children: [
                        Text(
                          '今日已用 · UTC',
                          style: FlintText.style(size: 12, color: p.muted),
                        ),
                        Text(
                          dailyCost,
                          style: FlintText.style(
                            size: 21,
                            weight: FontWeight.w600,
                            color: p.fg,
                          ),
                        ),
                        if (today?.dailyHasUnknownCost == true)
                          Text(
                            '含未定价请求，仅统计已知费用',
                            style: FlintText.style(size: 12, color: p.muted),
                          ),
                      ],
                    ),
                  ),
                  FlintButton(
                    size: FlintButtonSize.toolbar,
                    icon: FlintGlyph.refresh,
                    tooltip: '刷新今日费用',
                    onPressed: () => unawaited(_loadDaily()),
                  ),
                ],
              ),
              Text('上下文提醒比例', style: label),
              FlintPillTabs(
                labels: [for (final value in choices) '$value%'],
                index: choices.indexOf(_warnPercent),
                onChanged: (index) {
                  if (!_busy) setState(() => _warnPercent = choices[index]);
                },
              ),
              for (final (name, controller, focus, key) in [
                (
                  '单会话预算上限（美元）',
                  _sessionCap,
                  _sessionCapFocus,
                  'budget-session',
                ),
                ('每日预算上限（美元）', _dailyCap, _dailyCapFocus, 'budget-daily'),
              ])
                Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  spacing: 6,
                  children: [
                    Text(name, style: label),
                    FlintField(
                      key: ValueKey(key),
                      controller: controller,
                      focusNode: focus,
                      hint: '留空不限制',
                      enabled: !_busy,
                      onRail: true,
                    ),
                  ],
                ),
              _ToggleRow(
                title: '发送前确认费用',
                subtitle: '已知费用达到任一上限的 85% 后，发送下一条消息前询问。',
                value: _confirmBudget,
                onChanged: () {
                  if (!_busy) setState(() => _confirmBudget = !_confirmBudget);
                },
              ),
              Align(
                alignment: Alignment.centerRight,
                child: FlintButton(
                  label: '保存预算',
                  primary: true,
                  onPressed: _busy ? null : () => unawaited(_saveBudget()),
                ),
              ),
            ],
          ),
        ),
      ],
    );
  }

  void _syncThreshold(CompressionConfig config) {
    _threshold.text = config.thresholdLabel;
    _customThreshold = !_thresholdChoices.contains(config.thresholdLabel);
    _thresholdError = null;
  }

  Future<void> _saveCompression(CompressionConfig config) async {
    final reply = await _run(DesktopCommandSetCompression(compression: config));
    if (mounted && reply is DesktopReplySettings) {
      setState(() => _syncThreshold(reply.settings.compression));
    }
  }

  void _chooseThreshold(String input) {
    final match = RegExp(r'^(\d+)\s*([kK%]?)$').firstMatch(input.trim());
    final value = int.tryParse(match?.group(1) ?? '') ?? 0;
    final unit = match?.group(2)?.toUpperCase();
    final percent = unit == '%';
    final scale = unit == 'K' ? 1000 : 1;
    if (value < 1 || value > (percent ? 100 : 0xffffffff ~/ scale)) {
      setState(
        () => _thresholdError = '请输入正整数 Token 数或 1% 到 100% 的比例，例如 96K 或 80%',
      );
      return;
    }
    unawaited(
      _saveCompression(
        CompressionConfig(
          autoEnabled: widget.settings.compression.autoEnabled,
          thresholdTokens: percent ? null : value * scale,
          thresholdPercent: percent ? value : null,
        ),
      ),
    );
  }

  Widget _compressionCard(FlintPalette p) {
    final config = widget.settings.compression;
    final current = config.thresholdLabel;
    return _SettingsCard(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        spacing: 12,
        children: [
          Text(
            '上下文压缩',
            style: FlintText.style(
              size: 15,
              weight: FontWeight.w600,
              color: p.fg,
            ),
          ),
          _ToggleRow(
            title: '自动压缩',
            subtitle: config.autoEnabled
                ? '${config.ruleLabel}时自动压缩，保留历史原文'
                : '关闭后不会自动压缩，仍可随时在对话中输入 /compact 手动压缩',
            value: config.autoEnabled,
            onChanged: () => unawaited(
              _saveCompression(
                CompressionConfig(
                  autoEnabled: !config.autoEnabled,
                  thresholdTokens: config.thresholdTokens,
                  thresholdPercent: config.thresholdPercent,
                ),
              ),
            ),
          ),
          FlintAccordion(
            expanded: config.autoEnabled,
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                FlintPillTabs(
                  labels: _thresholdChoices,
                  index: _customThreshold
                      ? _thresholdChoices.length - 1
                      : _thresholdChoices.indexOf(current),
                  onChanged: (index) {
                    if (_busy || !config.autoEnabled) return;
                    if (index < _thresholdChoices.length - 1) {
                      _chooseThreshold(_thresholdChoices[index]);
                    } else if (!_customThreshold) {
                      setState(() {
                        _threshold.text = current;
                        _customThreshold = true;
                      });
                      _thresholdFocus.requestFocus();
                    }
                  },
                ),
                FlintAccordion(
                  expanded: _customThreshold,
                  child: Padding(
                    padding: const EdgeInsets.only(top: 10),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      spacing: 6,
                      children: [
                        Row(
                          spacing: 8,
                          children: [
                            Expanded(
                              child: FlintField(
                                key: const ValueKey('compression-threshold'),
                                controller: _threshold,
                                focusNode: _thresholdFocus,
                                enabled: !_busy && config.autoEnabled,
                                hint: '例如 96000、96K 或 80%',
                                onRail: true,
                              ),
                            ),
                            FlintButton(
                              label: '保存阈值',
                              tonal: true,
                              onPressed: _busy || !config.autoEnabled
                                  ? null
                                  : () => _chooseThreshold(_threshold.text),
                            ),
                          ],
                        ),
                        if (_thresholdError case final error?)
                          Text(
                            error,
                            style: FlintText.style(size: 12, color: p.fg),
                          ),
                      ],
                    ),
                  ),
                ),
              ],
            ),
          ),
        ],
      ),
    );
  }

  Widget _buildRoutingSection(FlintPalette p) {
    final models = widget.settings.availableModels.toList();
    final settings = widget.settings;
    final routing = settings.routing;
    final profiles = settings.cliEngines.where((p) => p.enabled).toList();
    Widget roleRow({
      required String title,
      required String subtitle,
      required ModelRole role,
      required ModelRef? current,
      required String? cli,
    }) {
      final optional = role != ModelRole.executor;
      final choices = <(ModelRef?, String?, String)>[
        if (optional) (null, null, '未启用'),
        for (final m in models) (m.modelRef, null, settings.displayModel(m)),
        for (final profile in profiles) (null, profile.id, profile.name),
      ];
      final currentCfg = settings.resolveModel(current);
      final idx = choices.indexWhere(
        (item) =>
            item.$2 == cli &&
            (item.$1 == null
                ? current == null
                : currentCfg?.matchesRef(item.$1) == true),
      );
      final label = idx < 0 ? '未选择' : choices[idx].$3;
      final offset = optional ? 1 : 0;
      return _SettingsCard(
        child: Row(
          spacing: 12,
          children: [
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 3,
                children: [
                  Text(
                    title,
                    style: FlintText.style(
                      size: 14,
                      weight: FontWeight.w500,
                      color: p.fg,
                    ),
                  ),
                  Text(
                    subtitle,
                    style: FlintText.style(size: 12, color: p.muted),
                  ),
                ],
              ),
            ),
            Flexible(
              child: FlintPopoverMenu(
                key: ValueKey('routing-${role.name}'),
                label: label,
                options: [for (final item in choices) item.$3],
                sectionLabels: {
                  if (models.isNotEmpty) offset: 'API 模型',
                  if (profiles.isNotEmpty) offset + models.length: '本地订阅 CLI',
                },
                index: idx,
                onSelected: _busy
                    ? null
                    : (i) => unawaited(
                        _updateRouting(role, choices[i].$1, choices[i].$2),
                      ),
              ),
            ),
            if (current != null && currentCfg?.supportsReasoning != false)
              EffortPicker(
                model: current,
                onChanged: _busy
                    ? null
                    : (ref) => unawaited(_updateRouting(role, ref, null)),
              ),
          ],
        ),
      );
    }

    return ListView(
      padding: const EdgeInsets.fromLTRB(28, 24, 28, 36),
      children: [
        const _SectionHeader(
          title: '编排与路由',
          subtitle: '在输入框的模型菜单中选择双模型编排或单个引擎。CLI 复用本机官方登录态，每次启动均需审批。',
        ),
        if (models.isEmpty && profiles.isEmpty)
          const _EmptySettingsCard(
            title: '请先添加可用引擎',
            subtitle: '启用 API 模型或本地订阅 CLI 后即可为各角色选择引擎。',
          )
        else ...[
          if (settings.plannerName case final planner?)
            _SettingsCard(
              child: Text(
                '规划：$planner → 执行：${settings.executorName ?? '未选择'}',
                style: FlintText.style(
                  size: 14,
                  weight: FontWeight.w500,
                  color: p.fg,
                ),
              ),
            ),
          roleRow(
            role: ModelRole.planner,
            title: '主力规划（可选）',
            subtitle: '只读勘察、拆解并复核任务。需绑定工作区并退出只读问答才能派发子任务。',
            current: routing.planner,
            cli: routing.plannerCli,
          ),
          roleRow(
            role: ModelRole.executor,
            title: '默认执行模型',
            subtitle: '执行子任务，文件修改遵循工作区审批设置。',
            current: routing.executor,
            cli: routing.executorCli,
          ),
          roleRow(
            role: ModelRole.summarizer,
            title: '后台摘要模型（可选）',
            subtitle: '长对话自动生成增量摘要，未单独指定时使用当前 API 模型。摘要请求计入用量。',
            current: routing.summarizer,
            cli: routing.summarizerCli,
          ),
        ],
        _compressionCard(p),
      ],
    );
  }

  bool get _mcpLocked => _busy || _loadingMcp || _pendingMcpApproval != null;
  bool get _mcpListLocked => _mcpLocked || _mcpInFlight.isNotEmpty;

  Future<DesktopReply> _workbenchCommand(String id, DesktopCommand cmd) async {
    // The section can be rebuilt while a row is awaiting a reply.
    if (_mcpLocked || _mcpInFlight.contains(id)) {
      throw StateError('MCP operation in progress');
    }
    setState(() => _mcpInFlight.add(id));
    try {
      return await widget.onCommand(cmd);
    } finally {
      if (mounted) setState(() => _mcpInFlight.remove(id));
    }
  }

  Future<void> _loadMcpServers() async {
    if (_loadingMcp || _mcpInFlight.isNotEmpty) return;
    setState(() => _loadingMcp = true);
    try {
      final reply = await widget.onCommand(const DesktopCommandMcpServers());
      if (!mounted) return;
      if (reply is DesktopReplyMcpServers) {
        setState(() {
          _mcpServers = reply.servers;
          _mcpLoaded = true;
        });
      }
    } on BackendErrorRejected catch (e) {
      _flash(e.reason, error: true);
    } on Object {
      _flash('加载 MCP 服务列表失败', error: true);
    } finally {
      if (mounted) setState(() => _loadingMcp = false);
    }
  }

  Future<void> _openMcpTemplates() async {
    if (_mcpListLocked) return;
    final draft = await showDialog<FlintMcpTemplate>(
      context: context,
      builder: (context) {
        final p = FlintPalette.of(context);
        return Dialog(
          elevation: 0,
          backgroundColor: p.popover,
          surfaceTintColor: Colors.transparent,
          shape: p.popoverShape(16),
          constraints: const BoxConstraints(maxWidth: 520),
          insetPadding: const EdgeInsets.all(20),
          child: SingleChildScrollView(
            padding: const EdgeInsets.all(20),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 12,
              children: [
                Row(
                  children: [
                    Expanded(
                      child: Text(
                        'MCP 预设模板',
                        style: FlintText.style(
                          size: 16,
                          weight: FontWeight.w600,
                          color: p.fg,
                        ),
                      ),
                    ),
                    FlintButton(
                      size: FlintButtonSize.toolbar,
                      icon: FlintGlyph.close,
                      tooltip: '关闭模板',
                      onPressed: () => Navigator.pop(context),
                    ),
                  ],
                ),
                FlintMcpTemplatePicker(
                  onSelect: (draft) => Navigator.pop(context, draft),
                ),
              ],
            ),
          ),
        );
      },
    );
    if (!mounted || draft == null || _mcpListLocked) return;
    setState(() {
      _banner = null;
      _addingMcp = true;
      _mcpUseSse = draft.useSse;
      _mcpId.text = draft.id;
      _mcpProgram.text = draft.program;
      _mcpProgram.selection = TextSelection(
        baseOffset: 0,
        extentOffset: draft.program.length,
      );
      _mcpEndpoint.text = draft.endpoint;
      _mcpArgs.text = draft.args.join(' ');
      _mcpReadOnly = draft.suggestedReadOnly;
    });
    (draft.useSse ? _mcpEndpointFocus : _mcpProgramFocus).requestFocus();
  }

  Future<void> _proposeRegisterMcp() async {
    // The approval belongs to the open review pipe. A second proposal
    // would close that pipe and invalidate the pending request.
    if (_mcpListLocked) return;
    final rawArgs = _mcpUseSse ? '' : _mcpArgs.text.trim();
    final server = McpServer(
      id: _mcpId.text.trim(),
      workspaceId: _mcpWorkspaceId,
      program: _mcpUseSse ? '' : _mcpProgram.text.trim(),
      arguments: rawArgs.isEmpty ? const [] : rawArgs.split(RegExp(r'\s+')),
      readOnly: _mcpReadOnly,
      endpoint: _mcpUseSse ? _mcpEndpoint.text.trim() : null,
    );
    if (mcpDraftError(server) case final error?) {
      _flash(error, error: true);
      return;
    }
    if (_mcpServers.any((s) => s.id == server.id)) {
      _flash('该服务 ID 已登记，请换一个 ID 或刷新列表核对原登记', error: true);
      return;
    }
    setState(() {
      _busy = true;
      _banner = null;
    });
    await _closeMcpPipe();
    if (!mounted) return;
    try {
      final pipe = await DesktopReviewSession.open(
        command: widget.reviewCommand,
        openPipe: widget.openPipe,
      );
      if (!mounted) {
        await pipe.close();
        return;
      }
      _mcpReviewPipe = pipe;
      final reply = await pipe.send(DesktopCommandRegisterMcp(server: server));
      if (!mounted) {
        await _closeMcpPipe();
        return;
      }
      if (reply is! DesktopReplyMcpApproval ||
          !matchesMcpReview(server, reply)) {
        throw const BackendErrorRejected(reason: '未收到与草稿匹配的 MCP 审批请求，请核对后重新发起');
      }
      setState(() {
        _pendingMcpApproval = reply;
        _busy = false;
      });
    } on BackendErrorRejected catch (e) {
      await _closeMcpPipe();
      if (mounted) {
        setState(() => _busy = false);
        _flash(e.reason, error: true);
      }
    } on Object {
      await _closeMcpPipe();
      if (mounted) {
        setState(() => _busy = false);
        _flash('发起 MCP 登记审批失败', error: true);
      }
    }
  }

  Future<void> _resolveMcpApproval(
    DesktopReplyMcpApproval approval,
    bool approved,
  ) async {
    final pipe = _mcpReviewPipe;
    if (approval != _pendingMcpApproval || pipe == null || _busy) return;
    setState(() => _busy = true);
    try {
      final reply = await pipe.send(
        DesktopCommandResolveMcp(
          requestId: approval.requestId,
          approved: approved,
        ),
      );
      if (reply is! DesktopReplyAccepted) {
        throw const BackendErrorRejected(reason: '未能确认 MCP 审批结果，请刷新列表核对登记状态');
      }
      await _closeMcpPipe();
      if (!mounted) return;
      setState(() {
        _pendingMcpApproval = null;
        _busy = false;
        if (approved) {
          _addingMcp = false;
          _mcpId.clear();
          _mcpProgram.clear();
          _mcpArgs.clear();
          _mcpEndpoint.clear();
          _mcpUseSse = false;
          _mcpReadOnly = false;
        }
      });
      _flash(
        approved
            ? '已登记 MCP 服务「${approval.server.id}」'
            : '已拒绝登记 MCP 服务「${approval.server.id}」',
      );
      if (approved) unawaited(_loadMcpServers());
    } on BackendErrorRejected catch (e) {
      await _closeMcpPipe();
      if (mounted) {
        setState(() {
          _pendingMcpApproval = null;
          _busy = false;
        });
        _flash(e.reason, error: true);
      }
    } on Object {
      await _closeMcpPipe();
      if (mounted) {
        setState(() {
          _pendingMcpApproval = null;
          _busy = false;
        });
        _flash('MCP 审批确认失败（连接断开或已过期），请重新发起', error: true);
      }
    }
  }

  Future<void> _removeMcp(McpServer server) async {
    if (_mcpListLocked) return;
    final reply = await _run(
      DesktopCommandRemoveMcp(id: server.id),
      okMessage: '已解绑 MCP 服务「${server.id}」',
    );
    if (reply != null) unawaited(_loadMcpServers());
  }

  // Preserve bindings added by other desktop clients or newer daemons.
  Iterable<ShortcutBinding> get _otherBindings =>
      (widget.settings.shortcuts ?? const <ShortcutBinding>[]).where(
        (item) => !_shortcutCtrls.containsKey(item.action.toLowerCase()),
      );

  Map<FlintShortcut, String> get _shortcutIssues => shortcutIssues({
    for (final action in _shortcutActions)
      action: _shortcutCtrls[action.action]!.text,
  }, otherBindings: _otherBindings);

  Future<void> _saveShortcuts() async {
    if (_shortcutIssues.isNotEmpty) return;
    final bindings = [
      ..._otherBindings,
      for (final s in _shortcutActions)
        ShortcutBinding(
          action: s.action,
          chord: _shortcutCtrls[s.action]!.text.trim(),
        ),
    ];
    await _run(
      DesktopCommandSetShortcuts(shortcuts: bindings),
      okMessage: '已保存自定义快捷键',
    );
  }

  Future<void> _resetShortcuts() async {
    final reply = await _run(
      const DesktopCommandSetShortcuts(shortcuts: null),
      okMessage: '已恢复默认快捷键',
    );
    if (reply != null && mounted) {
      _syncShortcutControllers(null);
    }
  }

  Future<void> _probeCli() async {
    final reply = await _run(const DesktopCommandProbeCliEngines());
    if (mounted && reply is DesktopReplyDetectedCliEngines) {
      setState(() => _detected = reply.engines);
    }
  }

  Future<void> _saveCli(
    CliEngineProfile profile, {
    bool fromForm = false,
  }) async {
    final reply = await _run(
      DesktopCommandSaveCliEngineProfile(profile: profile),
      okMessage: '已更新本地 CLI 引擎',
    );
    if (mounted && reply is DesktopReplySettings && fromForm) {
      setState(() {
        _addingCli = false;
        _cliName.clear();
        _cliProgram.clear();
        _cliArgs.clear();
      });
    }
  }

  void _addCustomCli() {
    if (_cliName.text.trim().isEmpty || _cliProgram.text.trim().isEmpty) {
      _flash('请填写引擎名称和程序绝对路径', error: true);
      return;
    }
    final args = _cliArgs.text.trim();
    unawaited(
      _saveCli(
        CliEngineProfile(
          id: 'custom-${DateTime.now().microsecondsSinceEpoch}',
          name: _cliName.text.trim(),
          program: _cliProgram.text.trim(),
          kind: CliEngineKind.custom,
          args: args.isEmpty ? const [] : args.split(RegExp(r'\s+')),
          enabled: true,
        ),
        fromForm: true,
      ),
    );
  }

  Widget _buildCliSection(FlintPalette p) {
    final profiles = widget.settings.cliEngines;
    Widget row(String name, String description, List<Widget> actions) =>
        _SettingsCard(
          child: Row(
            spacing: 10,
            children: [
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  spacing: 5,
                  children: [
                    Text(
                      name,
                      style: FlintText.style(
                        size: 14,
                        weight: FontWeight.w600,
                        color: p.fg,
                      ),
                    ),
                    Text(
                      description,
                      style: FlintText.style(
                        size: 12,
                        color: p.muted,
                        height: 1.45,
                      ),
                    ),
                  ],
                ),
              ),
              ...actions,
            ],
          ),
        );
    String status(CliEngineProfile profile) => [
      profile.enabled ? '已启用' : '已停用',
      ?profile.detectedVersion,
      if (profile.verifiedDigestShort case final digest?) '已核验 $digest',
    ].join(' · ');

    Widget detected(DetectedCliEngine item) {
      final path = item.programPath;
      final id = 'local-${item.name.toLowerCase().replaceAll(' ', '-')}';
      final added = profiles.any((e) => e.id == id);
      if (!item.available || path == null) return row(item.name, '未检测到', []);
      return row(item.name, '已发现 · ${item.versionHint ?? '版本未知'}\n$path', [
        FlintButton(
          label: added ? '已添加' : '添加',
          tooltip: '添加 ${item.name}',
          tonal: true,
          onPressed: _busy || added
              ? null
              : () => unawaited(
                  _saveCli(
                    CliEngineProfile(
                      id: id,
                      name: item.name,
                      program: path,
                      kind: item.kind,
                      detectedVersion: item.versionHint,
                      enabled: true,
                    ),
                  ),
                ),
        ),
      ]);
    }

    return ListView(
      padding: const EdgeInsets.fromLTRB(28, 24, 28, 36),
      children: [
        _SectionHeader(
          title: '本地 CLI 引擎',
          subtitle: '直接复用本机 CLI 官方登录态，Flint 不读取或存储账号凭证。',
          trailing: FlintButton(
            label: '探测本机 CLI',
            icon: FlintGlyph.refresh,
            primary: true,
            onPressed: _busy ? null : () => unawaited(_probeCli()),
          ),
        ),
        Text(
          '仅添加可信程序。每次运行前都需确认，程序可使用当前用户的文件和网络权限。',
          style: FlintText.style(size: 13, color: p.muted, height: 1.5),
        ),
        const SizedBox(height: 14),
        if (_detected case final results?)
          for (final item in results) detected(item)
        else
          const _EmptySettingsCard(
            title: 'Codex、Claude Code、Antigravity 与 Gemini CLI',
            subtitle: '探测会运行本机搜索路径中的程序来查询版本。请先确认这些程序可信。',
          ),
        Row(
          children: [
            Expanded(
              child: Text(
                '我的引擎',
                style: FlintText.style(
                  size: 16,
                  weight: FontWeight.w600,
                  color: p.fg,
                ),
              ),
            ),
            FlintButton(
              icon: FlintGlyph.plus,
              label: '添加自定义 CLI',
              onPressed: () => setState(() => _addingCli = !_addingCli),
            ),
          ],
        ),
        const SizedBox(height: 12),
        if (_addingCli)
          _SettingsCard(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 10,
              children: [
                Text(
                  '使用只读或受控程序，从标准输入读取问题，向标准输出逐行写入纯文本。请勿填写登录信息。',
                  style: FlintText.style(size: 13, color: p.muted),
                ),
                _FormRow(
                  label: '引擎名称',
                  child: FlintField(
                    key: const ValueKey('cli-name'),
                    controller: _cliName,
                    focusNode: _cliNameFocus,
                    hint: '名称',
                    onRail: true,
                  ),
                ),
                _FormRow(
                  label: '程序路径',
                  child: FlintField(
                    key: const ValueKey('cli-program'),
                    controller: _cliProgram,
                    focusNode: _cliProgramFocus,
                    hint: '工作区外的本机可执行文件绝对路径',
                    onRail: true,
                  ),
                ),
                _FormRow(
                  label: '固定参数',
                  child: FlintField(
                    key: const ValueKey('cli-args'),
                    controller: _cliArgs,
                    focusNode: _cliArgsFocus,
                    hint: '可选，使用空格分隔非敏感选项',
                    onRail: true,
                  ),
                ),
                Align(
                  alignment: Alignment.centerRight,
                  child: FlintButton(
                    label: '保存引擎',
                    primary: true,
                    onPressed: _busy ? null : _addCustomCli,
                  ),
                ),
              ],
            ),
          ),
        for (final profile in profiles)
          row(profile.name, '${status(profile)}\n${profile.program}', [
            FlintButton(
              label: profile.enabled ? '停用' : '启用',
              tonal: true,
              onPressed: _busy
                  ? null
                  : () => unawaited(
                      _saveCli(
                        CliEngineProfile(
                          id: profile.id,
                          name: profile.name,
                          kind: profile.kind,
                          program: profile.program,
                          args: profile.args,
                          detectedVersion: profile.detectedVersion,
                          verifiedDigestShort: profile.verifiedDigestShort,
                          enabled: !profile.enabled,
                        ),
                      ),
                    ),
            ),
            FlintButton(
              icon: FlintGlyph.trash,
              tooltip: '删除 ${profile.name}',
              onPressed: _busy
                  ? null
                  : () => unawaited(
                      _run(
                        DesktopCommandRemoveCliEngineProfile(id: profile.id),
                        okMessage: '已删除本地 CLI 引擎',
                      ),
                    ),
            ),
          ]),
      ],
    );
  }

  Widget _buildMcpSection(FlintPalette p) {
    final approval = _pendingMcpApproval;
    final listLocked = _mcpListLocked;
    final disabledReason = approval != null
        ? '请先处理待确认的登记'
        : _mcpInFlight.isNotEmpty || _loadingMcp
        ? '正在更新 MCP 服务，请稍候'
        : '正在更新设置，请稍候';
    final wsNames = {
      for (final w in widget.workspaces) w.workspaceId: w.displayName,
    };
    String scope(int? id) =>
        id == null ? '全局（所有项目）' : '${wsNames[id] ?? '工作区'} #$id';
    final scopeLabels = [
      '全局（所有项目）',
      for (final w in widget.workspaces) w.displayName,
    ];
    final scopeIdx = _mcpWorkspaceId == null
        ? 0
        : widget.workspaces.indexWhere(
                (w) => w.workspaceId == _mcpWorkspaceId,
              ) +
              1;
    return ListView(
      padding: const EdgeInsets.fromLTRB(28, 24, 28, 36),
      children: [
        _SectionHeader(
          title: 'MCP 服务',
          subtitle: '可用预设模板填写配置，请核对后再发起审批。测试连接会启动本地程序或连接回环 SSE，只读取工具清单。',
          trailing: Wrap(
            runSpacing: 6,
            spacing: 8,
            children: [
              FlintButton(
                size: FlintButtonSize.toolbar,
                icon: FlintGlyph.refresh,
                tooltip: '刷新 MCP 列表',
                tonal: true,
                disabledTooltip: disabledReason,
                onPressed: listLocked
                    ? null
                    : () => unawaited(_loadMcpServers()),
              ),
              FlintButton(
                size: FlintButtonSize.toolbar,
                label: '预设模板',
                tonal: true,
                disabledTooltip: disabledReason,
                onPressed: listLocked ? null : _openMcpTemplates,
              ),
              FlintButton(
                size: FlintButtonSize.toolbar,
                icon: FlintGlyph.plus,
                label: '添加服务',
                primary: true,
                disabledTooltip: disabledReason,
                onPressed: listLocked
                    ? null
                    : () => setState(() => _addingMcp = !_addingMcp),
              ),
            ],
          ),
        ),
        FlintAccordion(
          expanded: approval != null,
          child: approval == null
              ? const SizedBox.shrink()
              : Container(
                  margin: const EdgeInsets.only(bottom: 14),
                  padding: const EdgeInsets.all(16),
                  decoration: BoxDecoration(
                    color: p.dangerBg,
                    border: p.hairline,
                    borderRadius: BorderRadius.circular(14),
                  ),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    spacing: 10,
                    children: [
                      Text(
                        '待确认登记 · ${approval.server.id}',
                        style: FlintText.style(
                          size: 14,
                          weight: FontWeight.w600,
                          color: p.fg,
                        ),
                      ),
                      Text(
                        '作用域：${scope(approval.server.workspaceId)} · 只读声明：${approval.server.readOnly ? '开启' : '关闭'}',
                        style: FlintText.style(size: 13, color: p.fg),
                      ),
                      Text(
                        approval.server.endpoint != null
                            ? '回环 SSE：${approval.server.endpoint}'
                            : '程序：${approval.server.program}',
                        style: FlintText.style(
                          size: 12,
                          color: p.fg,
                          monospace: true,
                        ),
                      ),
                      if (approval.server.arguments.isNotEmpty)
                        Text(
                          '参数：${approval.server.arguments.join(' ')}',
                          style: FlintText.style(
                            size: 12,
                            color: p.muted,
                            monospace: true,
                          ),
                        ),
                      Text(
                        approval.server.endpoint == null
                            ? '程序 BLAKE3 摘要：${approval.digest}'
                            : '回环地址 BLAKE3 摘要：${approval.digest}',
                        style: FlintText.style(
                          size: 12,
                          color: p.fg,
                          monospace: true,
                        ),
                      ),
                      Text(
                        '风险提示：${approval.risk}',
                        style: FlintText.style(
                          size: 12,
                          color: p.fg,
                          weight: FontWeight.w600,
                        ),
                      ),

                      Row(
                        mainAxisAlignment: MainAxisAlignment.end,
                        spacing: 8,
                        children: [
                          FlintButton(
                            label: '拒绝',
                            tonal: true,
                            onPressed: _busy
                                ? null
                                : () => unawaited(
                                    _resolveMcpApproval(approval, false),
                                  ),
                          ),
                          FlintButton(
                            label: '批准登记',
                            onPressed: _busy
                                ? null
                                : () => unawaited(
                                    _resolveMcpApproval(approval, true),
                                  ),
                          ),
                        ],
                      ),
                    ],
                  ),
                ),
        ),
        FlintAccordion(
          expanded: _addingMcp && approval == null,
          child: _SettingsCard(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 12,
              children: [
                Text(
                  '登记本地 MCP 服务',
                  style: FlintText.style(
                    size: 14,
                    weight: FontWeight.w600,
                    color: p.fg,
                  ),
                ),
                _FormRow(
                  label: '传输模式',
                  child: FlintPopoverMenu(
                    label: _mcpUseSse ? '本机回环 SSE' : '本地 stdio 程序',
                    options: const ['本地 stdio 程序', '本机回环 SSE'],
                    index: _mcpUseSse ? 1 : 0,
                    onSelected: (i) => setState(() => _mcpUseSse = i == 1),
                  ),
                ),
                _FormRow(
                  label: '服务 ID',
                  child: FlintField(
                    controller: _mcpId,
                    focusNode: _mcpIdFocus,
                    hint: '最多 20 个字符，限英文字母、数字和连字符',
                    onRail: true,
                  ),
                ),
                if (_mcpUseSse)
                  _FormRow(
                    label: '回环地址',
                    child: FlintField(
                      controller: _mcpEndpoint,
                      focusNode: _mcpEndpointFocus,
                      hint: 'http://127.0.0.1:8787/sse（仅限回环）',
                      onRail: true,
                    ),
                  )
                else ...[
                  _FormRow(
                    label: '程序路径',
                    child: FlintField(
                      controller: _mcpProgram,
                      focusNode: _mcpProgramFocus,
                      hint: '可信 MCP 可执行程序的本地绝对路径',
                      onRail: true,
                    ),
                  ),
                  _FormRow(
                    label: '固定参数',
                    child: FlintField(
                      controller: _mcpArgs,
                      focusNode: _mcpArgsFocus,
                      hint: '可留空，按空格分隔，不要填写路径或凭据',
                      onRail: true,
                    ),
                  ),
                ],
                _FormRow(
                  label: '作用域',
                  child: FlintPopoverMenu(
                    label: scopeIdx >= 0 && scopeIdx < scopeLabels.length
                        ? scopeLabels[scopeIdx]
                        : scopeLabels.first,
                    options: scopeLabels,
                    index: scopeIdx < 0 ? 0 : scopeIdx,
                    onSelected: (i) => setState(
                      () => _mcpWorkspaceId = i == 0
                          ? null
                          : widget.workspaces[i - 1].workspaceId,
                    ),
                  ),
                ),
                _ToggleRow(
                  title: '声明为只读服务',
                  subtitle: '仅在确认工具无副作用后开启，可减少部分调用的确认提示。此声明无法限制文件或网络访问。',
                  value: _mcpReadOnly,
                  onChanged: () => setState(() => _mcpReadOnly = !_mcpReadOnly),
                ),
                Row(
                  mainAxisAlignment: MainAxisAlignment.end,
                  spacing: 8,
                  children: [
                    FlintButton(
                      label: '取消',
                      onPressed: () => setState(() => _addingMcp = false),
                    ),
                    FlintButton(
                      label: '发起审批登记',
                      primary: true,
                      disabledTooltip: disabledReason,
                      onPressed: listLocked
                          ? null
                          : () => unawaited(_proposeRegisterMcp()),
                    ),
                  ],
                ),
              ],
            ),
          ),
        ),
        if (_loadingMcp && !_mcpLoaded)
          _EmptySettingsCard(title: '正在加载 MCP 服务…', subtitle: '正在读取已登记的本地服务。')
        else if (_mcpServers.isEmpty)
          _EmptySettingsCard(
            title: '尚未登记任何 MCP 服务',
            subtitle: '点击「添加服务」登记本地程序或回环 SSE 服务，最多可登记 16 个。',
          )
        else
          for (final srv in _mcpServers)
            _McpWorkbench(
              key: ObjectKey(srv),
              server: srv,
              scope: srv.workspaceId == null
                  ? '全局'
                  : (wsNames[srv.workspaceId] ?? '工作区 #${srv.workspaceId}'),
              locked: _mcpLocked || _mcpInFlight.contains(srv.id),
              onCommand: (cmd) => _workbenchCommand(srv.id, cmd),
              onRemove: listLocked ? null : () => unawaited(_removeMcp(srv)),
            ),
      ],
    );
  }

  Widget _buildGeneralSection(FlintPalette p) {
    final fixedShortcuts = [...navigationKeys, ...chatKeys, ...editorKeys];
    final divider = Padding(
      padding: const EdgeInsets.symmetric(horizontal: 14),
      child: ColoredBox(color: p.divider, child: const SizedBox(height: 1)),
    );
    Widget shortcutField(FlintShortcut action, String? error) => Wrap(
      crossAxisAlignment: WrapCrossAlignment.center,
      spacing: 12,
      runSpacing: 4,
      children: [
        if (error != null)
          Semantics(
            liveRegion: true,
            child: Text(
              error,
              style: FlintText.style(
                size: 13,
                weight: FontWeight.w600,
                color: p.fg,
              ),
            ),
          ),
        SizedBox(
          width: 180,
          child: Semantics(
            label: action.label,
            child: FlintField(
              key: ValueKey('shortcut-${action.action}'),
              controller: _shortcutCtrls[action.action]!,
              focusNode: _shortcutFoci[action.action]!,
              hint: action.fallback,
              onRail: true,
              fontSize: 13,
            ),
          ),
        ),
      ],
    );
    Widget shortcutRow(String label, Widget control) => SizedBox(
      width: double.infinity,
      child: Wrap(
        alignment: WrapAlignment.spaceBetween,
        crossAxisAlignment: WrapCrossAlignment.center,
        spacing: 12,
        runSpacing: 6,
        children: [
          Text(
            label,
            style: FlintText.style(
              size: 14,
              weight: FontWeight.w500,
              color: p.fg,
            ),
          ),
          control,
        ],
      ),
    );

    return ListView(
      padding: const EdgeInsets.fromLTRB(28, 24, 28, 36),
      children: [
        const _SectionHeader(title: '常规与快捷键', subtitle: '调整外观、窗口行为和快捷键。'),
        _SettingsCard(
          child: Column(
            spacing: 12,
            children: [
              _ToggleRow(
                title: '暗色外观',
                subtitle: '切换主题立即生效并同步 Windows 标题栏。',
                value: widget.dark,
                onChanged: widget.onToggleTheme,
              ),
              if (widget.onToggleHideToTray != null)
                _ToggleRow(
                  title: '关闭窗口时最小化到系统托盘',
                  subtitle: '点击右上角关闭按钮后保持后台运行，可从右下角托盘图标瞬间恢复或右键完全退出。',
                  value: widget.hideToTray,
                  onChanged: widget.onToggleHideToTray!,
                ),
            ],
          ),
        ),
        const SizedBox(height: 12),
        ListenableBuilder(
          listenable: Listenable.merge(_shortcutCtrls.values.toList()),
          builder: (context, _) {
            final errors = _shortcutIssues;
            return Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                shortcutRow(
                  '自定义快捷键',
                  Wrap(
                    spacing: 8,
                    runSpacing: 6,
                    children: [
                      FlintButton(
                        label: '恢复默认',
                        tonal: true,
                        onPressed: _busy
                            ? null
                            : () => unawaited(_resetShortcuts()),
                      ),
                      FlintButton(
                        label: '保存快捷键',
                        primary: true,
                        onPressed: _busy || errors.isNotEmpty
                            ? null
                            : () => unawaited(_saveShortcuts()),
                      ),
                    ],
                  ),
                ),
                const SizedBox(height: 10),
                DecoratedBox(
                  decoration: BoxDecoration(
                    color: p.surface,
                    borderRadius: BorderRadius.circular(
                      FlintButtonSize.radius + 10,
                    ),
                  ),
                  child: Column(
                    children: [
                      for (final action in _shortcutActions) ...[
                        Padding(
                          padding: const EdgeInsets.symmetric(
                            horizontal: 18,
                            vertical: 10,
                          ),
                          child: shortcutRow(
                            action.label,
                            shortcutField(action, errors[action]),
                          ),
                        ),
                        divider,
                      ],
                      for (var i = 0; i < fixedShortcuts.length; i++) ...[
                        Padding(
                          padding: const EdgeInsets.symmetric(
                            horizontal: 18,
                            vertical: 13,
                          ),
                          child: shortcutRow(
                            fixedShortcuts[i].$1,
                            Text(
                              fixedShortcuts[i].$2,
                              style: FlintText.style(
                                size: 13,
                                color: p.muted,
                                monospace: true,
                              ),
                            ),
                          ),
                        ),
                        if (i + 1 < fixedShortcuts.length) divider,
                      ],
                    ],
                  ),
                ),
              ],
            );
          },
        ),
      ],
    );
  }

  Widget _buildWorkspaceSection() {
    final workspace = widget.workspaces
        .where((item) => item.workspaceId == widget.activeWorkspaceId)
        .firstOrNull;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(28, 24, 28, 0),
          child: SizedBox(
            width: 240,
            child: FlintPillTabs(
              labels: const ['运行环境', '项目记忆'],
              index: _showMemories ? 1 : 0,
              onChanged: (i) => setState(() => _showMemories = i == 1),
            ),
          ),
        ),
        Expanded(
          child: switch ((_showMemories, workspace)) {
            (true, null) => const Padding(
              padding: EdgeInsets.all(28),
              child: _EmptySettingsCard(
                title: '尚未选择工作区',
                subtitle: '请先在当前会话中选择工作区，再管理项目记忆。',
              ),
            ),
            (true, final current?) => _WorkspaceMemories(
              key: ValueKey(current.workspaceId),
              workspace: current,
              onCommand: widget.onCommand,
            ),
            (false, _) => ListView(
              padding: const EdgeInsets.fromLTRB(28, 20, 28, 36),
              children: [
                const _SectionHeader(
                  title: '工作区运行环境',
                  subtitle: '此设置只保存当前工作区的配置。工具和验证程序仍在本机运行。',
                ),
                RuntimeEnvPanel(
                  workspace: workspace,
                  onCommand: widget.onCommand,
                ),
              ],
            ),
          },
        ),
      ],
    );
  }
}

class _SkillsSection extends StatefulWidget {
  const _SkillsSection({
    super.key,
    required this.workspaceId,
    required this.command,
  });
  final int? workspaceId;
  final Future<DesktopReply> Function(DesktopCommand) command;

  @override
  State<_SkillsSection> createState() => _SkillsSectionState();
}

class _SkillsSectionState extends State<_SkillsSection> {
  List<SkillMeta> _skills = const [];
  bool _loading = true;
  bool _failed = false;

  @override
  void initState() {
    super.initState();
    unawaited(_load());
  }

  Future<void> _load() async {
    try {
      final result = await widget.command(
        DesktopCommandListSkills(workspaceId: widget.workspaceId),
      );
      if (result is! DesktopReplySkills) throw const FormatException();
      if (mounted) {
        setState(() {
          _skills = result.skills;
          _failed = false;
        });
      }
    } on Object {
      if (mounted) setState(() => _failed = true);
    } finally {
      if (mounted) setState(() => _loading = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return ListView(
      padding: const EdgeInsets.all(28),
      children: [
        _SectionHeader(
          title: '本地技能',
          subtitle:
              '在消息开头输入 /skill:技能名 即可使用。技能正文只作为本轮任务约束发送给模型，不会自动放行命令或扩大文件访问范围。',
          trailing: FlintButton(
            key: const ValueKey('skills-refresh'),
            size: FlintButtonSize.toolbar,
            icon: FlintGlyph.refresh,
            label: _loading ? '读取中…' : '刷新',
            onPressed: _loading
                ? null
                : () {
                    setState(() => _loading = true);
                    unawaited(_load());
                  },
          ),
        ),
        _SettingsCard(
          child: Text(
            '工作区目录  .flint/skills/技能目录/SKILL.md\n用户目录  Flint 用户数据目录下的 skills/技能目录/SKILL.md\n'
            '${widget.workspaceId == null ? '当前未选择工作区，仅显示用户技能。' : '同名技能优先使用当前工作区的版本。'}',
            style: FlintText.style(size: 13, height: 1.7, color: p.muted),
          ),
        ),
        if (_failed)
          const _EmptySettingsCard(title: '未能读取技能', subtitle: '请检查目录权限后刷新。')
        else if (!_loading && _skills.isEmpty)
          const _EmptySettingsCard(
            title: '尚未发现技能',
            subtitle: '添加带有名称和简介的 SKILL.md 后刷新。',
          )
        else
          for (final skill in _skills)
            _SettingsCard(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 8,
                children: [
                  Wrap(
                    spacing: 8,
                    runSpacing: 4,
                    crossAxisAlignment: WrapCrossAlignment.center,
                    children: [
                      Text(
                        skill.name,
                        style: FlintText.style(
                          size: 15,
                          weight: FontWeight.w600,
                          color: p.fg,
                        ),
                      ),
                      Container(
                        padding: const EdgeInsets.symmetric(
                          horizontal: 7,
                          vertical: 3,
                        ),
                        decoration: BoxDecoration(
                          color: p.elevated,
                          borderRadius: BorderRadius.circular(6),
                        ),
                        child: Text(
                          skill.source == SkillSource.workspace ? '工作区' : '用户',
                          style: FlintText.style(size: 12, color: p.muted),
                        ),
                      ),
                      if (!skill.enabled)
                        Text(
                          '已停用',
                          style: FlintText.style(size: 12, color: p.muted),
                        ),
                    ],
                  ),
                  Text(
                    skill.description,
                    style: FlintText.style(size: 14, height: 1.5, color: p.fg),
                  ),
                  Text(
                    skill.relativePath,
                    style: FlintText.style(
                      size: 12,
                      monospace: true,
                      color: p.muted,
                    ),
                  ),
                ],
              ),
            ),
      ],
    );
  }
}

class _SectionHeader extends StatelessWidget {
  const _SectionHeader({
    required this.title,
    required this.subtitle,
    this.trailing,
  });

  final String title;
  final String subtitle;
  final Widget? trailing;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final description = Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 6,
      children: [
        Text(
          title,
          style: FlintText.style(
            size: 22,
            weight: FontWeight.w600,
            color: p.fg,
          ),
        ),
        Text(
          subtitle,
          style: FlintText.style(size: 14, color: p.muted, height: 1.55),
        ),
      ],
    );
    return Padding(
      padding: const EdgeInsets.only(bottom: 12),
      child: LayoutBuilder(
        builder: (context, constraints) {
          if (trailing == null) return description;
          if (constraints.maxWidth < 540) {
            return Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              spacing: 12,
              children: [description, trailing!],
            );
          }
          return Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            spacing: 14,
            children: [
              Expanded(child: description),
              trailing!,
            ],
          );
        },
      ),
    );
  }
}

class _SettingsCard extends StatelessWidget {
  const _SettingsCard({super.key, required this.child});
  final Widget child;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return Padding(
      padding: const EdgeInsets.only(bottom: 12),
      child: Container(
        padding: const EdgeInsets.all(16),
        decoration: BoxDecoration(
          color: p.surface,
          borderRadius: BorderRadius.circular(FlintButtonSize.radius + 16),
        ),
        child: child,
      ),
    );
  }
}

class _EmptySettingsCard extends StatelessWidget {
  const _EmptySettingsCard({required this.title, required this.subtitle});
  final String title;
  final String subtitle;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 22, vertical: 30),
      decoration: BoxDecoration(
        color: p.surface,
        borderRadius: BorderRadius.circular(14),
      ),
      child: Column(
        spacing: 8,
        children: [
          Text(
            title,
            style: FlintText.style(
              size: 15,
              weight: FontWeight.w600,
              color: p.fg,
            ),
          ),
          Text(
            subtitle,
            textAlign: TextAlign.center,
            style: FlintText.style(size: 13, color: p.muted),
          ),
        ],
      ),
    );
  }
}

class _FormRow extends StatelessWidget {
  const _FormRow({required this.label, required this.child});
  final String label;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return Row(
      spacing: 14,
      children: [
        SizedBox(
          width: 96,
          child: Text(
            label,
            style: FlintText.style(
              size: 14,
              weight: FontWeight.w500,
              color: p.muted,
            ),
          ),
        ),
        Flexible(child: child),
      ],
    );
  }
}

class _ToggleRow extends StatelessWidget {
  const _ToggleRow({
    required this.title,
    required this.subtitle,
    required this.value,
    required this.onChanged,
  });

  final String title;
  final String subtitle;
  final bool value;
  final VoidCallback? onChanged;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return Row(
      spacing: 14,
      children: [
        Expanded(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            spacing: 3,
            children: [
              Text(
                title,
                style: FlintText.style(
                  size: 14,
                  weight: FontWeight.w500,
                  color: p.fg,
                ),
              ),
              Text(subtitle, style: FlintText.style(size: 12, color: p.muted)),
            ],
          ),
        ),
        FlintSwitch(value: value, onChanged: onChanged),
      ],
    );
  }
}
