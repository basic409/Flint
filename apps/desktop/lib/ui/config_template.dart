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
    this.providersToConfigure,
    this.commands,
  );

  final FlintConfigTemplate template;
  final List<String> changes;
  final List<FlintTemplateProvider> providersToConfigure;
  final List<DesktopCommand> commands;

  factory FlintTemplatePreview._build(
    FlintConfigTemplate template,
    DesktopSettings current,
  ) {
    final changes = <String>[];
    final setup = <FlintTemplateProvider>[];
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
        setup.add(p);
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
      List.unmodifiable(setup),
      setup.isEmpty ? List.unmodifiable(commands) : const [],
    );
  }
}

/// Drop into the providers section with settings and its existing command
/// runner. Staged data lives only in this card until rechecked or dismissed.
class FlintConfigTemplateCard extends StatefulWidget {
  const FlintConfigTemplateCard({
    super.key,
    required this.settings,
    required this.onCommand,
  });

  final DesktopSettings settings;
  final Future<DesktopReply?> Function(DesktopCommand) onCommand;

  @override
  State<FlintConfigTemplateCard> createState() =>
      _FlintConfigTemplateCardState();
}

class _FlintConfigTemplateCardState extends State<FlintConfigTemplateCard>
    with AutomaticKeepAliveClientMixin {
  FlintConfigTemplate? _pending;
  String? _notice;

  // Scrolling to a provider form must not discard the staged template.
  @override
  bool get wantKeepAlive => true;

  Future<void> _open() async {
    final current = widget.settings;
    await showDialog<void>(
      context: context,
      barrierDismissible: false,
      builder: (context) => FlintConfigTemplateDialog(
        settings: current,
        initial: _pending,
        onImport: (preview) async {
          if (!mounted || widget.settings != current) throw StateError('设置已更改');
          setState(() {
            _pending = preview.template;
            _notice = null;
          });
          if (preview.providersToConfigure.isNotEmpty) return;
          for (final command in preview.commands) {
            if (!mounted ||
                await widget.onCommand(command) is! DesktopReplySettings) {
              throw StateError('未保存');
            }
          }
          if (mounted) {
            setState(() {
              _pending = null;
              _notice = '已导入配置模板';
            });
          }
        },
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    super.build(context);
    final p = FlintPalette.of(context);
    return Container(
      padding: const EdgeInsets.all(14),
      margin: const EdgeInsets.only(bottom: 16),
      decoration: BoxDecoration(
        color: p.surface,
        borderRadius: BorderRadius.circular(12),
        border: Border.all(color: p.divider),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        spacing: 8,
        children: [
          Text(
            '无密钥配置模板',
            style: FlintText.style(
              size: 14,
              weight: FontWeight.w600,
              color: p.fg,
            ),
          ),
          Text(
            _notice ??
                (_pending == null
                    ? '通过剪贴板共享厂商、模型定价与角色路由。'
                    : '已暂存模板。请在此页配置厂商并单独补填密钥，完成后再次预览。离开此页会清除暂存。'),
            style: FlintText.style(size: 12, color: p.muted),
          ),
          if (_pending != null)
            for (final provider in _pending!.providers)
              if (!widget.settings.providers.any(
                (p) =>
                    p.name == provider.name &&
                    p.format == provider.format &&
                    p.baseUrl == provider.baseUrl,
              ))
                SelectableText(
                  '${provider.name} · ${provider.format.toJson()} · ${provider.baseUrl}',
                  style: FlintText.code.copyWith(fontSize: 12, color: p.fg),
                ),
          Wrap(
            spacing: 8,
            children: [
              FlintButton(
                label: _pending == null ? '导入或导出' : '重新预览',
                tonal: true,
                onPressed: _open,
              ),
              if (_pending != null)
                FlintButton(
                  label: '清除暂存',
                  onPressed: () => setState(() => _pending = null),
                ),
            ],
          ),
        ],
      ),
    );
  }
}

/// Reads only on explicit request. Unvalidated clipboard contents and parser
/// exceptions are never echoed to the user or passed to the import callback.
class FlintConfigTemplateDialog extends StatefulWidget {
  const FlintConfigTemplateDialog({
    super.key,
    required this.settings,
    required this.onImport,
    this.initial,
  });

  final DesktopSettings settings;
  final FutureOr<void> Function(FlintTemplatePreview preview) onImport;
  final FlintConfigTemplate? initial;

  @override
  State<FlintConfigTemplateDialog> createState() =>
      _FlintConfigTemplateDialogState();
}

class _FlintConfigTemplateDialogState extends State<FlintConfigTemplateDialog> {
  FlintTemplatePreview? _preview;
  String? _message;
  bool _busy = false;

  @override
  void initState() {
    super.initState();
    if (widget.initial case final template?) _review(template);
  }

  void _review(FlintConfigTemplate template) {
    try {
      _preview = template.preview(widget.settings);
      _message = _preview!.changes.isEmpty ? '模板与当前配置一致' : null;
    } on FormatException catch (error) {
      _message = error.message;
    }
  }

  Future<void> _clipboard({required bool export}) async {
    setState(() {
      _busy = true;
      _message = null;
      _preview = null;
    });
    try {
      if (export) {
        final text = FlintConfigTemplate.exportJson(widget.settings);
        await Clipboard.setData(ClipboardData(text: text));
        _message = '已复制无密钥 JSON 模板';
      } else {
        final data = await Clipboard.getData(Clipboard.kTextPlain);
        if (!mounted) return;
        _review(FlintConfigTemplate.parse(data?.text ?? ''));
      }
    } on FormatException catch (error) {
      _message = error.message;
    } on Object {
      _message = '无法访问剪贴板，请重试';
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _import() async {
    final preview = _preview;
    if (_busy || preview == null || preview.changes.isEmpty) return;
    setState(() => _busy = true);
    try {
      await widget.onImport(preview);
      if (mounted) Navigator.of(context).pop();
    } on Object {
      if (mounted) {
        setState(() {
          _busy = false;
          _preview = null;
          _message = '导入未完成，请关闭后核对已保存的设置并重新预览';
        });
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final preview = _preview;
    final changes = preview?.changes ?? const <String>[];
    final setup = preview?.providersToConfigure.isNotEmpty ?? false;
    final note = FlintText.style(size: 12.5, height: 1.5, color: p.muted);
    return PopScope(
      canPop: !_busy,
      child: Dialog(
        elevation: 0,
        backgroundColor: p.popover,
        shape: RoundedRectangleBorder(
          borderRadius: BorderRadius.circular(16),
          side: BorderSide(color: p.divider),
        ),
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 520, maxHeight: 540),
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
                Text('模板只包含厂商、模型与角色路由。导入后需在系统密钥库单独补填密钥。', style: note),
                Wrap(
                  spacing: 8,
                  runSpacing: 6,
                  children: [
                    FlintButton(
                      label: '复制模板',
                      icon: FlintGlyph.copy,
                      tonal: true,
                      onPressed: _busy ? null : () => _clipboard(export: true),
                    ),
                    FlintButton(
                      label: '从剪贴板预览',
                      tonal: true,
                      onPressed: _busy ? null : () => _clipboard(export: false),
                    ),
                  ],
                ),
                if (_message != null) Text(_message!, style: note),
                if (changes.isNotEmpty) ...[
                  Text(
                    '导入预览 · ${changes.length} 项变更',
                    style: FlintText.style(
                      size: 13,
                      color: p.fg,
                      weight: FontWeight.w600,
                    ),
                  ),
                  Flexible(
                    child: ListView.builder(
                      shrinkWrap: true,
                      itemCount: changes.length,
                      itemBuilder: (context, index) => Padding(
                        padding: const EdgeInsets.symmetric(vertical: 4),
                        child: Text(
                          changes[index],
                          style: FlintText.code.copyWith(
                            fontSize: 12,
                            color: p.fg,
                          ),
                        ),
                      ),
                    ),
                  ),
                  if (setup)
                    Text('新增厂商或更改接口需先补填密钥。本次只暂存模板，补齐后再导入模型和路由。', style: note),
                ],
                Wrap(
                  alignment: WrapAlignment.end,
                  spacing: 8,
                  children: [
                    FlintButton(
                      label: '关闭',
                      onPressed: _busy
                          ? null
                          : () => Navigator.of(context).pop(),
                    ),
                    FlintButton(
                      label: setup ? '暂存模板' : '确认导入',
                      primary: true,
                      onPressed: _busy || changes.isEmpty ? null : _import,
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
