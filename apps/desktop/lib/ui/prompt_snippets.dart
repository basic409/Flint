import 'dart:convert';
import 'dart:io';
import 'dart:typed_data' show BytesBuilder;

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import 'primitives.dart';
import 'tokens.dart';

const _maxBytes = 1024 * 1024;
const _tooLarge = FormatException('模板库不能超过 1 MB');
final _variable = RegExp(
  r'\{\{\s*([\p{L}\p{N}_.-]{1,64})\s*\}\}',
  unicode: true,
);
final _snippetId = RegExp(r'^[\p{L}\p{N}_.-]{1,64}$', unicode: true);

class PromptSnippet {
  const PromptSnippet({
    this.id,
    required this.title,
    required this.category,
    required this.body,
  });

  final String? id;
  final String title;
  final String category;
  final String body;

  Set<String> get variables => {
    for (final match in _variable.allMatches(body)) match[1]!,
  };

  // Expand exactly once. Pasted code may itself contain template delimiters.
  String expand(Map<String, String> values) {
    var byteLength = utf8.encode(body).length;
    return body.replaceAllMapped(_variable, (match) {
      final value = values[match[1]] ?? match[0]!;
      byteLength += utf8.encode(value).length - utf8.encode(match[0]!).length;
      if (byteLength > _maxBytes) {
        throw const FormatException('填充后的内容过长');
      }
      return value;
    });
  }

  Map<String, Object?> toJson() {
    final json = <String, Object?>{
      'title': title,
      'category': category,
      'body': body,
    };
    if (id != null) json['id'] = id;
    return json;
  }
}

class PromptSnippets {
  const PromptSnippets._(this.items);
  final List<PromptSnippet> items;

  static const defaults = PromptSnippets._([
    PromptSnippet(
      id: 'code-review',
      title: '代码审查',
      category: '质量',
      body: '请审查以下代码，按严重程度列出问题、影响和修复建议，并指出缺少的测试。\n{{selection}}',
    ),
    PromptSnippet(
      id: 'root-cause',
      title: '定位根因并补回归测试',
      category: '调试',
      body: '请复现问题，定位根因并做最小修复。补充能在修复前失败的回归测试，说明验证结果。',
    ),
    PromptSnippet(
      id: 'refactor-compatible',
      title: '重构并保持接口兼容',
      category: '重构',
      body: '请重构 {{file}}，保留现有公共接口与行为。简化重复逻辑并用测试确认兼容性。',
    ),
  ]);

  factory PromptSnippets(Iterable<PromptSnippet> items) {
    final list = List<PromptSnippet>.unmodifiable(items);
    if (list.length > 200) throw const FormatException('最多可保存 200 个模板');
    final names = <(String, String)>{};
    final ids = <String>{};
    for (final item in list) {
      if (item.id case final id?) {
        if (!_snippetId.hasMatch(id) || !ids.add(id)) {
          throw const FormatException('模板 ID 无效或重复');
        }
      }
      if ([item.title, item.category].any(
        (s) =>
            s.trim().isEmpty ||
            s.length > 64 ||
            s.contains(RegExp(r'[\x00-\x1f]')),
      )) {
        throw const FormatException('名称和分类需为 1 至 64 个字符的单行文字');
      }
      if (!names.add((item.category.trim(), item.title.trim()))) {
        throw const FormatException('此分类已有同名模板');
      }
      if (item.body.trim().isEmpty ||
          item.body.length > 16384 ||
          item.body.contains('\x00')) {
        throw const FormatException('正文不能为空或超过 16384 个字符');
      }
      if (item.variables.length > 24) {
        throw const FormatException('每个模板最多使用 24 个变量');
      }
    }
    return PromptSnippets._(list);
  }

  PromptSnippets put(PromptSnippet snippet, {int? index}) {
    final result = [...items];
    if (index == null) {
      result.add(snippet);
    } else {
      result[index] = snippet;
    }
    return PromptSnippets(result);
  }

  PromptSnippets remove(int index) =>
      PromptSnippets([...items]..removeAt(index));

  String encode() {
    final json = jsonEncode({'version': 1, 'snippets': items});
    if (utf8.encode(json).length > _maxBytes) throw _tooLarge;
    return json;
  }

  factory PromptSnippets.decode(String json) {
    if (json.length > _maxBytes || utf8.encode(json).length > _maxBytes) {
      throw _tooLarge;
    }
    if (jsonDecode(json) case {'version': 1, 'snippets': final List entries}) {
      return PromptSnippets(
        entries.map((entry) {
          if (entry case {
            'title': final String title,
            'category': final String category,
            'body': final String body,
          }) {
            final hasId = entry.containsKey('id');
            final id = switch (entry['id']) {
              null when !hasId => null,
              String value => value,
              _ => throw const FormatException('模板 ID 无效'),
            };
            return PromptSnippet(
              id: id,
              title: title.trim(),
              category: category.trim(),
              body: body,
            );
          }
          throw const FormatException('模板缺少名称、分类或正文');
        }),
      );
    }
    throw const FormatException('不支持的模板库格式或版本');
  }
}

/// Separate from project-provided slash commands. Nothing is read until the
/// picker or the settings page opens. A bad file is never rewritten on load.
class PromptSnippetStore {
  const PromptSnippetStore([this._file]);
  final File? _file;

  File get _target {
    if (_file case final file?) return file;
    final home =
        Platform.environment[Platform.isWindows ? 'USERPROFILE' : 'HOME'];
    if (home == null || !Directory(home).isAbsolute) {
      throw const FileSystemException('无法确定用户目录');
    }
    return File('$home/.flint/prompt_snippets.json');
  }

  Future<PromptSnippets> load() async {
    try {
      final file = _target;
      if (await FileSystemEntity.type(file.parent.path, followLinks: false) !=
              FileSystemEntityType.directory ||
          await FileSystemEntity.type(file.path, followLinks: false) !=
              FileSystemEntityType.file) {
        return PromptSnippets.defaults;
      }
      final bytes = await file
          .openRead(0, _maxBytes + 1)
          .fold<BytesBuilder>(
            BytesBuilder(copy: false),
            (buffer, chunk) => buffer..add(chunk),
          );
      if (bytes.length > _maxBytes) return PromptSnippets.defaults;
      return PromptSnippets.decode(utf8.decode(bytes.takeBytes()));
    } on FormatException {
      return PromptSnippets.defaults;
    } on FileSystemException {
      return PromptSnippets.defaults;
    }
  }

  Future<void> save(PromptSnippets snippets) async {
    final data = snippets.encode();
    final file = _target;
    final parent = file.parent;
    if (!await parent.exists()) {
      if (_file == null && !Platform.isWindows) {
        // The Unix daemon requires a private (0700) ~/.flint. createTemp
        // creates it privately before publishing it under the final name.
        final private = await parent.parent.createTemp('.flint-');
        try {
          await private.rename(parent.path);
        } on FileSystemException {
          await private.delete();
          if (!await parent.exists()) rethrow;
        }
      } else {
        await parent.create(recursive: true);
      }
    }
    if (await FileSystemEntity.type(parent.path, followLinks: false) !=
        FileSystemEntityType.directory) {
      throw const FileSystemException('模板库目录不安全');
    }
    final type = await FileSystemEntity.type(file.path, followLinks: false);
    if (type != FileSystemEntityType.file &&
        type != FileSystemEntityType.notFound) {
      throw const FileSystemException('模板库路径不是普通文件');
    }
    // A unique sibling avoids collisions and keeps rename on the same volume.
    final temp = await file.parent.createTemp('.snippets-');
    final draft = File('${temp.path}/draft.json');
    try {
      await draft.writeAsString(data, flush: true);
      await draft.rename(file.path);
    } finally {
      if (await draft.exists()) await draft.delete();
      await temp.delete();
    }
  }
}

class _SnippetForm<T> extends StatefulWidget {
  const _SnippetForm({
    required this.fields,
    required this.submit,
    required this.submitLabel,
    this.multiline,
    this.hint,
  });

  final Map<String, String> fields;
  final T Function(Map<String, String> values) submit;
  final String submitLabel;
  final String? multiline;
  final String? hint;

  @override
  State<_SnippetForm<T>> createState() => _SnippetFormState<T>();
}

class _SnippetFormState<T> extends State<_SnippetForm<T>> {
  late final _controllers = widget.fields.map(
    (key, value) => MapEntry(key, TextEditingController(text: value)),
  );
  late final _nodes = widget.fields.map((key, _) => MapEntry(key, FocusNode()));
  String? _error;

  @override
  void dispose() {
    for (final controller in _controllers.values) {
      controller.dispose();
    }
    for (final node in _nodes.values) {
      node.dispose();
    }
    super.dispose();
  }

  void _submit() {
    if (editorIsComposing) return;
    try {
      final result = widget.submit(
        _controllers.map((key, ctrl) => MapEntry(key, ctrl.text)),
      );
      Navigator.of(context).pop(result);
    } on FormatException catch (error) {
      setState(() => _error = error.message);
    }
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 16,
      children: [
        Flexible(
          child: SingleChildScrollView(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 10,
              children: [
                if (widget.hint case final hint?)
                  Text(hint, style: FlintText.style(size: 13, color: p.muted)),
                for (final key in widget.fields.keys) ...[
                  Text(
                    key,
                    style: FlintText.style(
                      size: 13,
                      color: p.fg,
                      weight: FontWeight.w500,
                    ),
                  ),
                  Semantics(
                    label: key,
                    child: FlintField(
                      key: ValueKey('snippet-field-$key'),
                      controller: _controllers[key]!,
                      focusNode: _nodes[key]!,
                      minLines: key == widget.multiline ? 4 : 1,
                      maxLines: key == widget.multiline ? 8 : 1,
                    ),
                  ),
                ],
              ],
            ),
          ),
        ),
        if (_error case final error?)
          Semantics(
            liveRegion: true,
            child: Text(
              error,
              style: FlintText.style(size: 13, color: p.dangerFg),
            ),
          ),
        Wrap(
          spacing: FlintButtonSize.actionGap,
          alignment: WrapAlignment.end,
          children: [
            FlintButton(
              label: '取消',
              tonal: true,
              onPressed: () => Navigator.of(context).pop(),
            ),
            FlintButton(
              label: widget.submitLabel,
              primary: true,
              onPressed: _submit,
            ),
          ],
        ),
      ],
    );
  }
}

Future<String?> pickPromptSnippet(
  BuildContext context, {
  required PromptSnippetStore store,
  required String selection,
  String? file,
}) async {
  final library = await store.load();
  if (!context.mounted) return null;
  final snippet = await showFlintPanel<PromptSnippet>(
    context,
    title: '插入提示模板',
    body: _SnippetPicker(library: library),
  );
  if (snippet == null || !context.mounted) return null;
  final known = {
    if (selection.isNotEmpty) 'selection': selection,
    if (file != null && file.isNotEmpty) 'file': file,
  };
  final missing = snippet.variables.difference(known.keys.toSet());
  if (missing.isEmpty) {
    try {
      return snippet.expand(known);
    } on FormatException {
      // Let the user shorten a large repeated selection in the form below.
      missing.addAll(snippet.variables);
    }
  }
  return showFlintPanel<String>(
    context,
    title: '填写模板变量',
    body: _SnippetForm<String>(
      fields: {for (final key in missing) key: known[key] ?? ''},
      multiline: missing.contains('selection') ? 'selection' : null,
      hint: snippet.title,
      submitLabel: '插入模板',
      submit: (values) => snippet.expand({...known, ...values}),
    ),
  );
}

class _SnippetPicker extends StatefulWidget {
  const _SnippetPicker({required this.library});
  final PromptSnippets library;

  @override
  State<_SnippetPicker> createState() => _SnippetPickerState();
}

class _SnippetPickerState extends State<_SnippetPicker> {
  String? _category;
  final _search = TextEditingController();
  final _focus = FocusNode();

  @override
  void dispose() {
    _search.dispose();
    _focus.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final categories = widget.library.items
        .map((item) => item.category)
        .toSet()
        .toList();
    return Column(
      mainAxisSize: MainAxisSize.min,
      spacing: 12,
      children: [
        Row(
          spacing: FlintButtonSize.toolbarGap,
          children: [
            Expanded(
              child: FlintField(
                controller: _search,
                focusNode: _focus,
                toolbar: true,
                clearable: true,
                prefix: FlintGlyph.search,
                hint: '搜索名称、分类或正文',
              ),
            ),
            if (categories.length > 1)
              ConstrainedBox(
                constraints: const BoxConstraints(maxWidth: 160),
                child: FlintPopoverMenu(
                  key: const ValueKey('snippet-category'),
                  label: _category ?? '全部分类',
                  options: ['全部分类', ...categories],
                  index: _category == null
                      ? 0
                      : categories.indexOf(_category!) + 1,
                  compact: true,
                  onSelected: (index) => setState(
                    () => _category = index == 0 ? null : categories[index - 1],
                  ),
                ),
              ),
          ],
        ),
        Flexible(
          child: ValueListenableBuilder(
            valueListenable: _search,
            builder: (context, value, _) {
              final query = value.text.trim().toLowerCase();
              final items = widget.library.items
                  .where(
                    (item) =>
                        (_category == null || item.category == _category) &&
                        [
                          item.title,
                          item.category,
                          item.body,
                        ].any((s) => s.toLowerCase().contains(query)),
                  )
                  .toList();
              if (items.isEmpty) {
                return Text(
                  query.isEmpty ? '请在设置的「常用提示模板」中添加模板。' : '没有匹配的模板',
                  style: FlintText.style(color: p.muted),
                );
              }
              return ListView.separated(
                shrinkWrap: true,
                itemCount: items.length,
                separatorBuilder: (_, _) => const SizedBox(height: 8),
                itemBuilder: (context, i) {
                  final item = items[i];
                  return Row(
                    spacing: 12,
                    children: [
                      Expanded(
                        child: FlintButton(
                          label: item.title,
                          tooltip: item.body.length > 200
                              ? '${item.body.substring(0, 200)}…'
                              : item.body,
                          expand: true,
                          alignment: Alignment.centerLeft,
                          tonal: true,
                          onPressed: () => Navigator.of(context).pop(item),
                        ),
                      ),
                      SizedBox(
                        width: 112,
                        child: Text(
                          item.category,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: FlintText.style(size: 13, color: p.muted),
                        ),
                      ),
                    ],
                  );
                },
              );
            },
          ),
        ),
      ],
    );
  }
}

class PromptSnippetSettings extends StatefulWidget {
  const PromptSnippetSettings({super.key, required this.store});
  final PromptSnippetStore store;

  @override
  State<PromptSnippetSettings> createState() => _PromptSnippetSettingsState();
}

class _PromptSnippetSettingsState extends State<PromptSnippetSettings> {
  PromptSnippets? _library;
  String? _feedback;
  bool _busy = false;

  @override
  void initState() {
    super.initState();
    widget.store.load().then((library) {
      if (mounted) setState(() => _library = library);
    });
  }

  Future<void> _save(PromptSnippets library) async {
    setState(() => _busy = true);
    try {
      await widget.store.save(library);
      if (mounted) {
        setState(() {
          _library = library;
          _feedback = '已保存到本机';
        });
      }
    } on FileSystemException {
      if (mounted) setState(() => _feedback = '无法保存，请检查本地目录权限或磁盘空间。');
    } on FormatException catch (error) {
      if (mounted) setState(() => _feedback = error.message);
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _edit([int? index]) async {
    final existing = index == null ? null : _library!.items[index];
    final updated = await showFlintPanel<PromptSnippets>(
      context,
      title: existing == null ? '新增模板' : '编辑模板',
      body: _SnippetForm<PromptSnippets>(
        fields: {
          '名称': existing?.title ?? '',
          '分类': existing?.category ?? '常用',
          '正文': existing?.body ?? '',
        },
        multiline: '正文',
        hint:
            '{{selection}} 使用输入框选区，{{file}} 使用检查器中的文件路径。其他变量如 {{语言}} 会在插入前询问。',
        submitLabel: '保存模板',
        submit: (values) {
          final result = _library!.put(
            PromptSnippet(
              id:
                  existing?.id ??
                  'snippet-${DateTime.now().microsecondsSinceEpoch}',
              title: values['名称']!.trim(),
              category: values['分类']!.trim(),
              body: values['正文']!,
            ),
            index: index,
          );
          result.encode();
          return result;
        },
      ),
    );
    if (mounted && updated != null) await _save(updated);
  }

  Future<void> _remove(int index) async {
    final confirmed = await showFlintConfirmDialog(
      context: context,
      title: '删除模板',
      message: '确定删除「${_library!.items[index].title}」？',
      confirmLabel: '删除',
    );
    if (mounted && confirmed) await _save(_library!.remove(index));
  }

  Future<void> _transfer({required bool importing}) async {
    setState(() => _busy = true);
    try {
      if (!importing) {
        await Clipboard.setData(ClipboardData(text: _library!.encode()));
        if (mounted) setState(() => _feedback = '模板库 JSON 已复制到剪贴板');
        return;
      }
      final data = await Clipboard.getData(Clipboard.kTextPlain);
      if (!mounted) return;
      final library = PromptSnippets.decode(data?.text ?? '');
      final confirmed = await showFlintConfirmDialog(
        context: context,
        title: '导入模板库',
        message: '剪贴板中有 ${library.items.length} 个模板。导入会替换当前模板库，是否继续？',
        confirmLabel: '替换模板库',
      );
      if (mounted && confirmed) await _save(library);
    } on FormatException {
      if (mounted) setState(() => _feedback = '剪贴板中的模板库 JSON 无效或过大，原模板已保留。');
    } on PlatformException {
      if (mounted) setState(() => _feedback = '无法访问剪贴板，请重试。');
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final items = _library?.items;
    final disabled = _busy || items == null;
    return ListView(
      padding: const EdgeInsets.fromLTRB(28, 24, 28, 36),
      children: [
        Text(
          '常用提示模板',
          style: FlintText.style(
            size: 22,
            color: p.fg,
            weight: FontWeight.w600,
          ),
        ),
        const SizedBox(height: 6),
        Text(
          '模板仅保存在本机。可从对话输入框插入，也可通过剪贴板导入或导出 JSON。',
          style: FlintText.style(size: 14, color: p.muted, height: 1.55),
        ),
        const SizedBox(height: 18),
        Wrap(
          spacing: FlintButtonSize.actionGap,
          runSpacing: FlintButtonSize.actionGap,
          children: [
            FlintButton(
              label: '新增模板',
              icon: FlintGlyph.plus,
              primary: true,
              onPressed: disabled ? null : _edit,
            ),
            FlintButton(
              label: '导入 JSON',
              tonal: true,
              onPressed: disabled ? null : () => _transfer(importing: true),
            ),
            FlintButton(
              label: '导出 JSON',
              tonal: true,
              onPressed: disabled ? null : () => _transfer(importing: false),
            ),
          ],
        ),
        const SizedBox(height: 16),
        if (_feedback case final message?)
          Padding(
            padding: const EdgeInsets.only(bottom: 12),
            child: Semantics(
              liveRegion: true,
              child: Text(
                message,
                style: FlintText.style(size: 13, color: p.fg),
              ),
            ),
          ),
        if (items == null || items.isEmpty)
          Text(
            items == null ? '正在读取模板…' : '还没有模板，请新增或导入 JSON。',
            style: FlintText.style(color: p.muted),
          )
        else
          for (final (index, item) in items.indexed)
            Container(
              margin: const EdgeInsets.only(bottom: 10),
              decoration: BoxDecoration(
                color: p.surface,
                borderRadius: BorderRadius.circular(12),
              ),
              padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 14),
              child: Row(
                spacing: FlintButtonSize.actionGap,
                children: [
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      spacing: 5,
                      children: [
                        Text(
                          '${item.category}  ·  ${item.title}',
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: FlintText.style(
                            size: 14,
                            color: p.fg,
                            weight: FontWeight.w600,
                          ),
                        ),
                        Text(
                          item.body,
                          maxLines: 2,
                          overflow: TextOverflow.ellipsis,
                          style: FlintText.style(
                            size: 13,
                            color: p.muted,
                            height: 1.4,
                          ),
                        ),
                      ],
                    ),
                  ),
                  FlintButton(
                    label: '编辑',
                    tooltip: '编辑${item.title}',
                    onPressed: disabled ? null : () => _edit(index),
                  ),
                  FlintButton(
                    label: '删除',
                    tooltip: '删除${item.title}',
                    onPressed: disabled ? null : () => _remove(index),
                  ),
                ],
              ),
            ),
      ],
    );
  }
}
