import 'package:material_ui/material_ui.dart';

import 'primitives.dart';
import 'tokens.dart';

/// A draft for the MCP form. Inactive text fields are empty so switching
/// transports also clears the previous draft's program or endpoint.
@immutable
final class FlintMcpTemplate {
  const FlintMcpTemplate._({
    required this.id,
    required this.category,
    required this.title,
    required this.summary,
    this.program = '',
    this.args = const [],
    this.endpoint = '',
    required this.suggestedReadOnly,
    required this.prerequisites,
    required this.safetyNote,
  });

  final String id;
  final String category;
  final String title;
  final String summary;
  final String program;
  final List<String> args;
  final String endpoint;
  final bool suggestedReadOnly;
  final String prerequisites;
  final String safetyNote;

  bool get useSse => endpoint.isNotEmpty;
}

// The angle brackets make this example invalid on Windows. It is not an
// absolute path on Unix either. Replace the whole field before review.
const _programPlaceholder = r'X:\<MCP>\';
const _stdioArgs = ['--transport', 'stdio'];

/// General-purpose drafts. The picker also includes developer workflows.
const kFlintMcpTemplates = <FlintMcpTemplate>[
  FlintMcpTemplate._(
    id: 'office-review',
    category: '办公文档',
    title: 'PDF / DOCX / XLSX 交付核对',
    summary: '提取文档标题、页数和工作表名称，核对交付清单。',
    program: '${_programPlaceholder}office-mcp.exe',
    args: _stdioArgs,
    suggestedReadOnly: true,
    prerequisites: '需安装支持这三种格式的本地 MCP 阅读服务。',
    safetyNote: '仅开放待核对的副本，禁用宏和外部链接。',
  ),
  FlintMcpTemplate._(
    id: 'duckdb-summary',
    category: '数据分析',
    title: 'Python / DuckDB 数据汇总',
    summary: '按预设查询统计 CSV 或 Parquet 的行数、缺失值和分组结果。',
    program: '${_programPlaceholder}analysis-mcp.exe',
    args: _stdioArgs,
    suggestedReadOnly: true,
    prerequisites: '需配置带 DuckDB 的 Python 环境和仅提供预设查询的 MCP 服务。',
    safetyNote: '仅允许读取指定数据，禁用自定义脚本和任意 SQL 查询。',
  ),
  FlintMcpTemplate._(
    id: 'lab-monitor',
    category: '科研仿真',
    title: '实验日志与计算进度',
    summary: '查看仿真迭代次数、收敛指标和最近的日志摘要。',
    endpoint: 'http://127.0.0.1:8787/sse',
    suggestedReadOnly: true,
    prerequisites: '需在本机运行支持 MCP SSE 的实验监控服务。',
    safetyNote: '仅开放本次实验的日志，禁用作业控制。',
  ),
  FlintMcpTemplate._(
    id: 'media-batch',
    category: '多媒体',
    title: '本地批量转码与缩略图',
    summary: '按固定预设批量转码视频或生成缩略图。',
    program: '${_programPlaceholder}media-mcp.exe',
    args: _stdioArgs,
    suggestedReadOnly: false,
    prerequisites: '需安装 FFmpeg 和支持批处理的本地 MCP 服务。',
    safetyNote: '源文件保持只读，仅允许写入独立输出目录，逐次核对目标文件。',
  ),
];

/// All selectable drafts. Server-side access limits are prerequisites,
/// independent of the read-only declaration in the registration form.
const kFlintMcpTemplateCatalog = <FlintMcpTemplate>[
  ...kFlintMcpTemplates,
  FlintMcpTemplate._(
    id: 'git-search',
    category: 'Git 仓库',
    title: '本地 Git 历史与代码检索',
    summary: '按文件或关键词查找提交，查看对应的代码差异。',
    program: '${_programPlaceholder}git-mcp.exe',
    args: _stdioArgs,
    suggestedReadOnly: true,
    prerequisites: '需配置仅检索单个本地仓库副本的 MCP 服务。',
    safetyNote: '只读挂载已脱敏的副本，禁用写入、钩子和远程访问。',
  ),
  FlintMcpTemplate._(
    id: 'sqlite-inspect',
    category: 'SQLite',
    title: 'SQLite 表结构与数据核对',
    summary: '查看表结构和索引，按预设查询核对记录数。',
    program: '${_programPlaceholder}sqlite-mcp.exe',
    args: _stdioArgs,
    suggestedReadOnly: true,
    prerequisites: '需配置以只读模式打开单个数据库快照的 MCP 服务。',
    safetyNote: '仅开放指定表的预设查询，禁用附加数据库和加载扩展。',
  ),
  FlintMcpTemplate._(
    id: 'browser-devtools',
    category: '前端调试',
    title: '浏览器 DevTools 页面诊断',
    summary: '查看本地测试页的控制台错误、请求耗时和布局偏移。',
    endpoint: 'http://127.0.0.1:8790/sse',
    suggestedReadOnly: false,
    prerequisites: '需本机 MCP SSE 桥接服务，请勿填写浏览器调试端口。',
    safetyNote: '使用未登录的独立浏览器配置，仅开放测试页，禁用脚本执行和表单操作。',
  ),
];

/// Only emits a draft on explicit selection. The parent owns editing and review.
class FlintMcpTemplatePicker extends StatefulWidget {
  const FlintMcpTemplatePicker({super.key, required this.onSelect});

  final ValueChanged<FlintMcpTemplate> onSelect;

  @override
  State<FlintMcpTemplatePicker> createState() => _FlintMcpTemplatePickerState();
}

class _FlintMcpTemplatePickerState extends State<FlintMcpTemplatePicker> {
  String _category = kFlintMcpTemplateCatalog.first.category;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final categories = {for (final t in kFlintMcpTemplateCatalog) t.category};

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 12,
      children: [
        Text(
          '模板仅预填草稿，仍需确认程序信息并逐次人工审阅。',
          style: FlintText.style(size: 13, color: p.fg),
        ),
        Wrap(
          spacing: FlintButtonSize.toolbarGap,
          runSpacing: FlintButtonSize.toolbarGap,
          children: [
            for (final category in categories)
              Semantics(
                selected: _category == category,
                child: FlintButton(
                  size: FlintButtonSize.toolbar,
                  label: category,
                  selected: _category == category,
                  onPressed: () => setState(() => _category = category),
                ),
              ),
          ],
        ),
        for (final template in kFlintMcpTemplateCatalog)
          if (template.category == _category)
            _TemplatePreview(template: template, onSelect: widget.onSelect),
      ],
    );
  }
}

class _TemplatePreview extends StatelessWidget {
  const _TemplatePreview({required this.template, required this.onSelect});

  final FlintMcpTemplate template;
  final ValueChanged<FlintMcpTemplate> onSelect;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    final body = FlintText.style(size: 13, color: p.fg, height: 1.45);
    final detail = body.copyWith(color: p.muted);
    final code = FlintText.code.copyWith(color: p.fg);
    final transport = template.useSse ? '本机回环 SSE' : '本地 stdio';
    final access = template.suggestedReadOnly ? '建议只读' : '不声明只读';

    return Container(
      padding: const EdgeInsets.all(16),
      decoration: BoxDecoration(
        color: p.bg,
        borderRadius: BorderRadius.circular(FlintButtonSize.radius + 16),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 10,
        children: [
          Text(
            template.title,
            style: FlintText.style(color: p.fg, weight: FontWeight.w600),
          ),
          Text(template.summary, style: body),
          Text('服务 ID　${template.id} · $transport · $access', style: detail),
          if (template.useSse) ...[
            Text('示例地址　${template.endpoint}', style: code),
            Text('BLAKE3 摘要仅绑定回环地址，请核实端口对应的进程。', style: detail),
          ] else ...[
            Text('程序占位　${template.program}', style: code),
            if (template.args.isNotEmpty)
              Text('示例参数　${template.args.join(' ')}', style: code),
            Text('替换整个路径并检查参数，审批时核对程序的 BLAKE3 摘要。', style: detail),
          ],
          Text(template.prerequisites, style: detail),
          Text(template.safetyNote, style: body),
          Align(
            alignment: Alignment.centerRight,
            child: FlintButton(
              label: '填充到表单',
              tonal: true,
              onPressed: () => onSelect(template),
            ),
          ),
        ],
      ),
    );
  }
}
