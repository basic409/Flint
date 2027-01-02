import 'dart:async';
import 'dart:convert';
import 'dart:io' show InternetAddress;

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../generated/protocol.dart';
import 'primitives.dart';
import 'tokens.dart';

typedef FlintTemplateProvider = ({
  String name,
  ByokFormat format,
  String baseUrl,
  List<FlintTemplateModel> models,
});

typedef FlintTemplateModel = ({
  String modelId,
  String displayName,
  int? contextLimit,
  String? inputPrice,
  String? outputPrice,
  String? cacheReadPrice,
  String? cacheWritePrice,
  InputPriceTier? inputTier,
  String? multiplier,
});

typedef FlintTemplateRoute = ({String provider, String modelId});
typedef _Json = Map<String, Object?>;

const _roles = {'planner': '规划', 'executor': '执行', 'summarizer': '总结'};
const _prices = {
  'input_price',
  'output_price',
  'cache_read_price',
  'cache_write_price',
};

/// Schema 1 uses provider names as portable references. No desktop IDs,
/// enabled flags, shortcuts or other machine-specific state cross this boundary.
final class FlintConfigTemplate {
  FlintConfigTemplate._(this.providers, this.routing);

  static const maxBytes = 256 * 1024;
  final List<FlintTemplateProvider> providers;
  final Map<String, FlintTemplateRoute> routing;

  static String exportJson(DesktopSettings settings) {
    final names = {for (final p in settings.providers) p.id: p.name};
    final routing = settings.routing;
    final text = jsonEncode({
      'schema_version': 1,
      'providers': [
        for (final p in settings.providers)
          {
            'name': p.name,
            'format': p.format.toJson(),
            'base_url': p.baseUrl,
            'models': [
              for (final model in settings.models)
                if (model.providerId == p.id) _exportModel(model),
            ],
          },
      ],
      'routing': {
        for (final entry in {
          'planner': routing.planner,
          'executor': routing.executor,
          'summarizer': routing.summarizer,
        }.entries)
          if (entry.value case final ref?)
            entry.key: {
              'provider': names[ref.providerId],
              'model_id': ref.modelId,
            },
      },
    });
    // Apply the same value checks to local data before it can be shared.
    FlintConfigTemplate.parse(text);
    return text;
  }

  static _Json _exportModel(ModelConfig m) {
    final tier = m.inputTier;
    final custom =
        m.customPricing ??
        (m.multiplier != '1' ||
            m.inputPrice != null ||
            m.outputPrice != null ||
            m.cacheReadPrice != null ||
            m.cacheWritePrice != null ||
            tier != null);
    return {
      'model_id': m.modelId,
      'display_name': m.displayName,
      'context_limit': ?m.contextLimit,
      if (custom) ...{
        'input_price': ?m.inputPrice,
        'output_price': ?m.outputPrice,
        'cache_read_price': ?m.cacheReadPrice,
        'cache_write_price': ?m.cacheWritePrice,
        'multiplier': m.multiplier,
        if (tier != null)
          'input_tier': {
            'starts_at': tier.startsAt,
            'input_price': ?tier.inputPrice,
            'output_price': ?tier.outputPrice,
            'cache_read_price': ?tier.cacheReadPrice,
            'cache_write_price': ?tier.cacheWritePrice,
          },
      },
    };
  }

  factory FlintConfigTemplate.parse(String source) {
    if (source.length > maxBytes || utf8.encode(source).length > maxBytes) {
      throw const FormatException('模板不能超过 256 KiB');
    }
    final Object? decoded;
    try {
      // Count properties before insertion, including any overwritten keys.
      var fields = 0;
      decoded = jsonDecode(
        source,
        reviver: (key, value) {
          if (key is String) fields++;
          if (value is Map) fields -= value.length;
          return value;
        },
      );
      if (fields != 0) throw const FormatException();
    } on FormatException {
      throw const FormatException('JSON 格式错误或字段重复');
    }
    final root = _object(decoded, const {
      'schema_version',
      'providers',
      'routing',
    });
    if (root['schema_version'] is! int || root['schema_version'] != 1) {
      throw const FormatException('仅支持版本 1 的配置模板');
    }
    final items = root['providers'];
    if (items is! List || items.length > 64) {
      throw const FormatException('厂商列表无效或超过 64 个');
    }
    final providers = <FlintTemplateProvider>[];
    final names = <String>{};
    final models = <FlintTemplateRoute>{};
    for (final item in items) {
      final p = _object(item, const {'name', 'format', 'base_url', 'models'});
      final name = _label(p['name']);
      if (!names.add(name)) throw const FormatException('厂商名称重复');
      final format = ByokFormat.values
          .where((f) => f.toJson() == p['format'])
          .firstOrNull;
      if (format == null) throw const FormatException('不支持的厂商协议');
      final entries = p['models'];
      if (entries is! List || entries.length + models.length > 512) {
        throw const FormatException('模型列表无效或超过 512 个');
      }
      final list = entries.map(_parseModel).toList();
      for (final model in list) {
        if (!models.add((provider: name, modelId: model.modelId))) {
          throw const FormatException('同一厂商下的模型 ID 重复');
        }
      }
      providers.add((
        name: name,
        format: format,
        baseUrl: _endpoint(p['base_url']),
        models: List.unmodifiable(list),
      ));
    }
    final routes = _object(root['routing'], _roles.keys.toSet());
    final routing = <String, FlintTemplateRoute>{};
    for (final entry in routes.entries) {
      final ref = _object(entry.value, const {'provider', 'model_id'});
      final route = (
        provider: _label(ref['provider']),
        modelId: _label(ref['model_id']),
      );
      if (!models.contains(route)) throw const FormatException('角色路由指向未知模型');
      routing[entry.key] = route;
    }
    return FlintConfigTemplate._(
      List.unmodifiable(providers),
      Map.unmodifiable(routing),
    );
  }

  FlintTemplatePreview preview(DesktopSettings current) =>
      FlintTemplatePreview._build(this, current);
}

_Json _object(Object? value, Set<String> allowed) {
  if (value is! _Json || value.keys.any((key) => !allowed.contains(key))) {
    throw const FormatException('存在未知字段或结构错误，请移除凭据及其他设置');
  }
  return value;
}

final _namePattern = RegExp(
  r'^[\p{L}\p{N}][\p{L}\p{N}\p{M} ._+():\[\]（）-]*(?:/[\p{L}\p{N}][\p{L}\p{N}._+:-]*)*$',
  unicode: true,
);
final _unsafeValue = RegExp(
  r'(?:^|[^a-z0-9])(?:api[ _-]?key|access[ _-]?key|private[ _-]?key|'
  r'token|credential|password|secret|key/|auth/|bear'
  r'er|author'
  r'ization|s'
  r'k[-_]|gh[pousr]_|AI'
  r'za)'
  r'|[a-z0-9]{36,}|(?:^|/)(?:home|users|appdata|var|tmp|private|root)/',
  caseSensitive: false,
);

String _label(Object? value) {
  if (value is! String ||
      value.trim() != value ||
      utf8.encode(value).length > 256 ||
      !_namePattern.hasMatch(value) ||
      value.contains(':/') ||
      value.contains('..') ||
      _unsafeValue.hasMatch(value)) {
    throw const FormatException('名称或模型 ID 无效，请移除敏感内容和本地路径');
  }
  return value;
}

final _urlPattern = RegExp(
  r'^https?://(?:[a-z0-9.-]+|\[[a-f0-9:]+\])(?::\d{1,5})?(?:/[a-z0-9._~-]+)*/?$',
  caseSensitive: false,
);

String _endpoint(Object? value) {
  const invalid = FormatException('地址仅支持 HTTPS 或本机回环 HTTP，请移除凭据、查询参数和私有路径');
  if (value is! String ||
      value.length > 2048 ||
      !_urlPattern.hasMatch(value) ||
      _unsafeValue.hasMatch(value) ||
      value.contains('/.') ||
      value.contains('..')) {
    throw invalid;
  }
  final uri = Uri.tryParse(value);
  if (uri == null || uri.host.isEmpty || uri.port < 1 || uri.port > 65535) {
    throw invalid;
  }
  final ip = InternetAddress.tryParse(uri.host);
  if (ip == null &&
      (RegExp(r'^[0-9.]+$').hasMatch(uri.host) ||
          uri.host
              .split('.')
              .any(
                (s) =>
                    s.isEmpty ||
                    s.length > 63 ||
                    s.startsWith('-') ||
                    s.endsWith('-'),
              ))) {
    throw invalid;
  }
  if (uri.scheme == 'http' &&
      uri.host != 'localhost' &&
      ip?.isLoopback != true) {
    throw invalid;
  }
  return value;
}

int _positive(Object? value) {
  if (value is! int || value <= 0 || value > 0xffffffff) {
    throw const FormatException('上下文上限和阶梯起点必须是有效正整数');
  }
  return value;
}

final _decimal = RegExp(r'^\d{1,6}(?:\.\d{1,8})?$');

String? _rate(_Json data, String key) {
  if (!data.containsKey(key)) return null;
  final value = data[key];
  if (value is! String || !_decimal.hasMatch(value)) {
    throw const FormatException('单价和倍率需为非负数字字符串，最多 6 位整数和 8 位小数');
  }
  return value;
}

FlintTemplateModel _parseModel(Object? value) {
  final m = _object(value, const {
    'model_id',
    'display_name',
    'context_limit',
    'multiplier',
    'input_tier',
    ..._prices,
  });
  InputPriceTier? tier;
  if (m.containsKey('input_tier')) {
    final t = _object(m['input_tier'], const {'starts_at', ..._prices});
    if (!_prices.any(t.containsKey)) {
      throw const FormatException('阶梯定价至少需要一项单价');
    }
    tier = InputPriceTier(
      startsAt: _positive(t['starts_at']),
      inputPrice: _rate(t, 'input_price'),
      outputPrice: _rate(t, 'output_price'),
      cacheReadPrice: _rate(t, 'cache_read_price'),
      cacheWritePrice: _rate(t, 'cache_write_price'),
    );
  }
  return (
    modelId: _label(m['model_id']),
    displayName: _label(m['display_name']),
    contextLimit: m.containsKey('context_limit')
        ? _positive(m['context_limit'])
        : null,
    inputPrice: _rate(m, 'input_price'),
    outputPrice: _rate(m, 'output_price'),
    cacheReadPrice: _rate(m, 'cache_read_price'),
    cacheWritePrice: _rate(m, 'cache_write_price'),
    inputTier: tier,
    multiplier:
        _rate(m, 'multiplier') ??
        (tier != null || _prices.any(m.containsKey) ? '1' : null),
  );
}

/// Only changed models and routes for already configured providers can be
/// written through the desktop protocol. Never retarget an existing key.
final class FlintTemplatePreview {
  FlintTemplatePreview._(
    this.template,
    this.changes,
    this.setupByIndex,
    this.commands,
  );

  final FlintConfigTemplate template;
  final List<String> changes;
  final Map<int, FlintTemplateProvider> setupByIndex;
  Iterable<FlintTemplateProvider> get providersToConfigure =>
      setupByIndex.values;
  final List<DesktopCommand> commands;

  factory FlintTemplatePreview._build(
    FlintConfigTemplate template,
    DesktopSettings current,
  ) {
    final changes = <String>[];
    final setup = <int, FlintTemplateProvider>{};
    final commands = <DesktopCommand>[];
    final local = <String, ProviderConfig>{};
    final models = {
      for (final m in current.models) (m.providerId, m.modelId): m,
    };
    var providerCount = current.providers.length;
    var modelCount = current.models.length;
    for (final p in template.providers) {
      final matches = current.providers.where((item) => item.name == p.name);
      if (matches.length > 1) throw const FormatException('本机有同名厂商，请先区分名称');
      final existing = matches.firstOrNull;
      if (existing != null) {
        local[p.name] = existing;
      } else {
        providerCount++;
      }
      if (existing == null ||
          existing.format != p.format ||
          existing.baseUrl != p.baseUrl) {
        setup[changes.length] = p;
        changes.add(
          '${existing == null ? '新增' : '更新'}厂商 · ${p.name} · ${p.format.toJson()}\n${p.baseUrl}',
        );
      }
      for (final model in p.models) {
        final old = models[(existing?.id, model.modelId)];
        if (old == null) modelCount++;
        if (existing != null) {
          final next = ModelConfig(
            providerId: existing.id,
            modelId: model.modelId,
            displayName: model.displayName,
            contextLimit: model.contextLimit,
            enabled: old?.enabled ?? true,
            supportsReasoning: old?.supportsReasoning,
            customPricing: model.multiplier != null,
            multiplier: model.multiplier ?? '1',
            inputPrice: model.inputPrice,
            outputPrice: model.outputPrice,
            cacheReadPrice: model.cacheReadPrice,
            cacheWritePrice: model.cacheWritePrice,
            inputTier: model.inputTier,
          );
          if (old != null &&
              jsonEncode(FlintConfigTemplate._exportModel(old)) ==
                  jsonEncode(FlintConfigTemplate._exportModel(next))) {
            continue;
          }
          commands.add(DesktopCommandSaveModel(model: next));
        }
        changes.add(
          '${old == null ? '新增' : '更新'}模型 · ${p.name} / ${model.modelId} · ${model.displayName}',
        );
      }
    }
    if (providerCount > 64 || modelCount > 512) {
      throw const FormatException('合并后将超过 64 个厂商或 512 个模型');
    }

    var routingChanged = false;
    ModelRef? resolve(String role, ModelRef? previous) {
      final route = template.routing[role];
      if (route == null) return previous;
      final provider = local[route.provider];
      final model = models[(provider?.id, route.modelId)];
      if (provider?.enabled == false || model?.enabled == false) {
        throw const FormatException('角色路由指向已禁用的厂商或模型，请先在设置中启用');
      }
      if (previous?.providerId == provider?.id &&
          previous?.modelId == route.modelId) {
        return previous;
      }
      routingChanged = true;
      changes.add('更新${_roles[role]}路由 · ${route.provider} / ${route.modelId}');
      return provider == null
          ? null
          : ModelRef(providerId: provider.id, modelId: route.modelId);
    }

    final routing = RoleRouting(
      planner: resolve('planner', current.routing.planner),
      executor: resolve('executor', current.routing.executor),
      summarizer: resolve('summarizer', current.routing.summarizer),
    );
    if (routingChanged) {
      commands.add(DesktopCommandSetRouting(routing: routing));
    }
    return FlintTemplatePreview._(
      template,
      List.unmodifiable(changes),
      Map.unmodifiable(setup),
      setup.isEmpty ? List.unmodifiable(commands) : const [],
    );
  }
}

typedef FlintTemplateSetup = ({
  FlintConfigTemplate template,
  FlintTemplateProvider provider,
});

class FlintConfigTemplateDialog extends StatefulWidget {
  const FlintConfigTemplateDialog({
    super.key,
    required this.settings,
    required this.onImport,
  });

  final DesktopSettings settings;
  final FutureOr<void> Function(FlintTemplatePreview preview) onImport;

  @override
  State<FlintConfigTemplateDialog> createState() =>
      _FlintConfigTemplateDialogState();
}

class _FlintConfigTemplateDialogState extends State<FlintConfigTemplateDialog> {
  final _input = TextEditingController();
  final _focus = FocusNode();
  String? _export;
  String? _exportMessage;
  String? _importMessage;
  FlintTemplatePreview? _preview;
  bool _importing = false;
  bool _busy = false;
  String _lastInput = '';

  @override
  void initState() {
    super.initState();
    try {
      _export = FlintConfigTemplate.exportJson(widget.settings);
    } on FormatException catch (error) {
      _exportMessage = error.message;
    }
    _input.addListener(_review);
  }

  @override
  void dispose() {
    _input.dispose();
    _focus.dispose();
    super.dispose();
  }

  void _review() {
    final text = _input.text;
    if (_lastInput == text) return;
    _lastInput = text;
    setState(() {
      _preview = null;
      _importMessage = null;
      if (text.trim().isEmpty) return;
      try {
        _preview = FlintConfigTemplate.parse(text).preview(widget.settings);
        if (_preview!.changes.isEmpty) _importMessage = '模板与当前配置一致';
      } on FormatException catch (error) {
        _importMessage = error.message;
      }
    });
  }

  Future<void> _clipboard() async {
    setState(() => _busy = true);
    try {
      if (_importing) {
        final data = await Clipboard.getData(Clipboard.kTextPlain);
        if (!mounted) return;
        // Never put unvalidated clipboard contents into the editor.
        final text = data?.text ?? '';
        FlintConfigTemplate.parse(text);
        _input.text = text;
      } else {
        await Clipboard.setData(ClipboardData(text: _export!));
        _exportMessage = '已复制无密钥 JSON 模板';
      }
    } on Object catch (error) {
      if (!mounted) return;
      final message = error is FormatException ? error.message : '无法访问剪贴板，请重试';
      if (_importing) {
        _input.clear();
        _importMessage = message;
      } else {
        _exportMessage = message;
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _import() async {
    final preview = _preview;
    if (_busy || preview == null || preview.commands.isEmpty) return;
    setState(() => _busy = true);
    try {
      await widget.onImport(preview);
      if (mounted) Navigator.of(context).pop();
    } on Object {
      if (mounted) {
        setState(() {
          _busy = false;
          _preview = null;
          _importMessage = '导入未完成，请关闭后核对已保存的设置并重新预览';
        });
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final settings = widget.settings;
    final preview = _preview;
    final changes = preview?.changes ?? const <String>[];
    final note = FlintText.style(size: 12.5, height: 1.5, color: p.muted);
    final body = FlintText.style(size: 13, height: 1.5, color: p.fg);
    final routes = {
      '规划': settings.routing.planner,
      '执行': settings.routing.executor,
      '摘要': settings.routing.summarizer,
    };
    return PopScope(
      canPop: !_busy,
      child: Dialog(
        elevation: 0,
        backgroundColor: p.popover,
        shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(16)),
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 540, maxHeight: 560),
          child: Padding(
            padding: const EdgeInsets.all(20),
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 12,
              children: [
                Text(
                  '无密钥配置模板',
                  style: FlintText.style(
                    size: 17,
                    weight: FontWeight.w600,
                    color: p.fg,
                  ),
                ),
                FlintPillTabs(
                  labels: const ['导出模板', '导入模板'],
                  index: _importing ? 1 : 0,
                  onChanged: (i) {
                    if (!_busy) setState(() => _importing = i == 1);
                  },
                ),
                if (!_importing) ...[
                  Text('只导出厂商、模型定价和角色路由，不包含密钥。', style: note),
                  if (_export != null) ...[
                    Text(
                      '${settings.providers.length} 个厂商 · ${settings.models.length} 个模型 · ${routes.values.nonNulls.length} 条路由',
                      style: body,
                    ),
                    Flexible(
                      child: ListView(
                        shrinkWrap: true,
                        children: [
                          for (final provider in settings.providers)
                            Padding(
                              padding: const EdgeInsets.only(bottom: 8),
                              child: Text(
                                '${provider.name} · ${provider.baseUrl}',
                                style: body,
                              ),
                            ),
                          for (final entry in routes.entries)
                            if (entry.value case final model?)
                              Text(
                                '${entry.key}模型 · ${model.modelId}',
                                style: note,
                              ),
                        ],
                      ),
                    ),
                  ],
                  if (_exportMessage case final message?)
                    Text(message, style: note),
                ] else ...[
                  Row(
                    spacing: 8,
                    children: [
                      Expanded(child: Text('粘贴无密钥 JSON，预览后再导入。', style: note)),
                      FlintButton(
                        size: FlintButtonSize.toolbar,
                        label: '从剪贴板读取',
                        tonal: true,
                        onPressed: _busy ? null : _clipboard,
                      ),
                    ],
                  ),
                  FlintField(
                    key: const ValueKey('template-json'),
                    controller: _input,
                    focusNode: _focus,
                    hint: '在这里粘贴 JSON 模板',
                    minLines: 2,
                    maxLines: 3,
                    enabled: !_busy,
                  ),
                  if (_importMessage case final message?)
                    Text(message, style: note),
                  if (changes.isNotEmpty) ...[
                    Text('导入预览 · ${changes.length} 项变更', style: body),
                    Flexible(
                      child: ListView.builder(
                        shrinkWrap: true,
                        itemCount: changes.length,
                        itemBuilder: (context, index) => Padding(
                          padding: const EdgeInsets.symmetric(vertical: 5),
                          child: Row(
                            spacing: 8,
                            children: [
                              Expanded(
                                child: Text(changes[index], style: body),
                              ),
                              if (preview!.setupByIndex[index]
                                  case final provider?)
                                FlintButton(
                                  size: FlintButtonSize.toolbar,
                                  label: '去补填密钥',
                                  tonal: true,
                                  onPressed: _busy
                                      ? null
                                      : () => Navigator.of(context)
                                            .pop<FlintTemplateSetup>((
                                              template: preview.template,
                                              provider: provider,
                                            )),
                                ),
                            ],
                          ),
                        ),
                      ),
                    ),
                    if (preview!.providersToConfigure.isNotEmpty)
                      Text('请确认接口地址，补填密钥后可继续导入模型与路由。', style: note),
                  ],
                ],
                Wrap(
                  alignment: WrapAlignment.end,
                  runSpacing: FlintButtonSize.actionGap,
                  spacing: 8,
                  children: [
                    FlintButton(
                      label: '关闭',
                      onPressed: _busy
                          ? null
                          : () => Navigator.of(context).pop(),
                    ),
                    if (!_importing)
                      FlintButton(
                        label: '复制模板',
                        icon: FlintGlyph.copy,
                        primary: true,
                        onPressed: _busy || _export == null ? null : _clipboard,
                      )
                    else
                      FlintButton(
                        label: '确认导入',
                        primary: true,
                        onPressed:
                            _busy || preview == null || preview.commands.isEmpty
                            ? null
                            : _import,
                      ),
                  ],
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}
