import 'package:material_ui/material_ui.dart';

import 'primitives.dart';
import 'tokens.dart';

class BranchBadge extends StatelessWidget {
  const BranchBadge(this.name, {super.key});
  final String name;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return Tooltip(
      message: name,
      child: Container(
        constraints: const BoxConstraints(maxWidth: 240),
        padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
        decoration: BoxDecoration(
          color: p.surface,
          borderRadius: BorderRadius.circular(8),
        ),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          spacing: 5,
          children: [
            FlintIcon(FlintGlyph.branch, color: p.muted, size: 13),
            Flexible(
              child: Text(
                name,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: FlintText.style(
                  size: 12,
                  monospace: true,
                  color: p.muted,
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }
}

class WorkspaceLaunchpad extends StatelessWidget {
  const WorkspaceLaunchpad({
    super.key,
    required this.name,
    required this.branch,
    required this.onReview,
    required this.onCreate,
    required this.onSearch,
    required this.onStatus,
    required this.onAdd,
    required this.onOverview,
    this.onConfigure,
  });

  final String? name;
  final String? branch;
  final VoidCallback onReview;
  final VoidCallback? onCreate;
  final VoidCallback onSearch;
  final VoidCallback onStatus;
  final VoidCallback onAdd;
  final VoidCallback onOverview;
  final VoidCallback? onConfigure;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    Widget action(FlintGlyph glyph, String label, VoidCallback? run) {
      return ClipRRect(
        borderRadius: BorderRadius.circular(10),
        child: TextButton(
          onPressed: run,
          style: ButtonStyle(
            minimumSize: const WidgetStatePropertyAll(Size(0, 36)),
            padding: const WidgetStatePropertyAll(
              EdgeInsets.symmetric(horizontal: 13),
            ),
            shape: WidgetStatePropertyAll(
              RoundedRectangleBorder(borderRadius: BorderRadius.circular(10)),
            ),
            backgroundColor: WidgetStateProperty.resolveWith((states) {
              if (states.contains(WidgetState.pressed)) return p.active;
              return states.contains(WidgetState.hovered) ||
                      states.contains(WidgetState.focused)
                  ? p.accentSurface
                  : p.sidebar;
            }),
          ),
          child: Row(
            mainAxisSize: MainAxisSize.min,
            spacing: 7,
            children: [
              FlintIcon(glyph, color: p.muted, size: 15),
              Flexible(
                child: Text(
                  label,
                  overflow: TextOverflow.ellipsis,
                  style: FlintText.style(
                    size: 13,
                    weight: FontWeight.w500,
                    color: run == null ? p.muted : p.fg,
                  ),
                ),
              ),
            ],
          ),
        ),
      );
    }

    return Padding(
      padding: const EdgeInsets.fromLTRB(20, 16, 20, 22),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          FlintIcon(FlintGlyph.logo, size: 38, color: p.accent),
          const SizedBox(height: 18),
          Text(
            name == null ? '准备就绪' : '在 $name 中开始工作',
            textAlign: TextAlign.center,
            maxLines: 2,
            overflow: TextOverflow.ellipsis,
            style: FlintText.style(
              size: 26,
              weight: FontWeight.w600,
              color: p.fg,
            ),
          ),
          if (branch case final value? when value.isNotEmpty) ...[
            const SizedBox(height: 10),
            BranchBadge(value),
          ],
          const SizedBox(height: 26),
          Wrap(
            alignment: WrapAlignment.center,
            spacing: 8,
            runSpacing: 8,
            children: [
              if (name == null) ...[
                action(FlintGlyph.folder, '添加工作区', onAdd),
                if (onConfigure == null)
                  action(FlintGlyph.plan, '梳理项目结构', onOverview),
              ] else ...[
                action(FlintGlyph.diff, '审查未提交改动', onReview),
                action(FlintGlyph.branch, '新建隔离工作树任务', onCreate),
              ],
              action(FlintGlyph.search, '搜索历史会话', onSearch),
              if (name != null)
                action(FlintGlyph.terminal, '查看工作树状态', onStatus),
            ],
          ),
          if (onConfigure != null) ...[
            const SizedBox(height: 12),
            FlintButton(
              icon: FlintGlyph.settings,
              label: '前往设置添加模型',
              primary: true,
              onPressed: onConfigure,
            ),
          ],
        ],
      ),
    );
  }
}
