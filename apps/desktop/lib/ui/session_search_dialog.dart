import 'package:material_ui/material_ui.dart';

import '../generated/protocol.dart';
import 'primitives.dart';
import 'tokens.dart';

/// Shared search surface for session results and quick commands.
class FlintSessionSearchDialog extends StatelessWidget {
  const FlintSessionSearchDialog({
    super.key,
    required this.controller,
    required this.focus,
    required this.workspace,
    required this.tags,
    required this.currentWorkspaceOnly,
    required this.tag,
    required this.pinnedOnly,
    required this.onFilter,
    required this.onClose,
    required this.child,
  });

  final TextEditingController controller;
  final FocusNode focus;
  final Workspace? workspace;
  final List<String> tags;
  final bool currentWorkspaceOnly;
  final String? tag;
  final bool pinnedOnly;
  final void Function(bool currentWorkspaceOnly, String? tag, bool pinnedOnly)
  onFilter;
  final VoidCallback onClose;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return Stack(
      children: [
        Positioned.fill(
          child: GestureDetector(
            behavior: HitTestBehavior.opaque,
            onTap: onClose,
            child: ColoredBox(color: p.fg.withValues(alpha: 0.14)),
          ),
        ),
        Align(
          alignment: const Alignment(0, -0.58),
          child: Padding(
            padding: const EdgeInsets.symmetric(horizontal: 24),
            child: ConstrainedBox(
              constraints: const BoxConstraints(maxWidth: 620, maxHeight: 520),
              child: Material(
                color: p.popover,
                borderRadius: BorderRadius.circular(16),
                clipBehavior: Clip.antiAlias,
                child: Column(
                  mainAxisSize: MainAxisSize.min,
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    Padding(
                      padding: const EdgeInsets.fromLTRB(16, 12, 12, 10),
                      child: Row(
                        spacing: 10,
                        children: [
                          FlintIcon(
                            FlintGlyph.search,
                            size: 16,
                            color: p.muted,
                          ),
                          Expanded(
                            child: FlintFocusRing(
                              focusNode: focus,
                              child: TextField(
                                key: const ValueKey('search-palette-input'),
                                controller: controller,
                                focusNode: focus,
                                style: FlintText.style(size: 15, color: p.fg),
                                cursorColor: p.fg,
                                decoration: InputDecoration(
                                  isDense: true,
                                  border: InputBorder.none,
                                  hintText: '搜索标题、正文、摘要或快捷命令…',
                                  hintStyle: FlintText.style(
                                    size: 15,
                                    color: p.muted,
                                  ),
                                  contentPadding: const EdgeInsets.symmetric(
                                    vertical: 4,
                                  ),
                                ),
                              ),
                            ),
                          ),
                          FlintButton(
                            icon: FlintGlyph.close,
                            tooltip: '关闭 (Esc)',
                            height: 32,
                            iconSize: 14,
                            onPressed: onClose,
                          ),
                        ],
                      ),
                    ),
                    SizedBox(
                      height: 28,
                      child: ListView(
                        scrollDirection: Axis.horizontal,
                        padding: const EdgeInsets.symmetric(horizontal: 12),
                        children: [
                          if (workspace case final ws?)
                            Padding(
                              padding: const EdgeInsets.only(right: 6),
                              child: FlintButton(
                                label: currentWorkspaceOnly ? '当前工作区' : '全部工作区',
                                tooltip: currentWorkspaceOnly
                                    ? '切换为全部工作区'
                                    : '仅搜索 ${ws.displayName}',
                                selected: currentWorkspaceOnly,
                                height: 28,
                                fontSize: 12,
                                onPressed: () => onFilter(
                                  !currentWorkspaceOnly,
                                  tag,
                                  pinnedOnly,
                                ),
                              ),
                            ),
                          FlintButton(
                            label: '仅收藏',
                            icon: FlintGlyph.pin,
                            selected: pinnedOnly,
                            height: 28,
                            fontSize: 12,
                            onPressed: () => onFilter(
                              currentWorkspaceOnly,
                              tag,
                              !pinnedOnly,
                            ),
                          ),
                          if (tags.isNotEmpty)
                            for (final item in <String?>[null, ...tags])
                              Padding(
                                padding: const EdgeInsets.only(left: 6),
                                child: FlintButton(
                                  label: item ?? '全部标签',
                                  selected: tag == item,
                                  height: 28,
                                  fontSize: 12,
                                  onPressed: () => onFilter(
                                    currentWorkspaceOnly,
                                    item,
                                    pinnedOnly,
                                  ),
                                ),
                              ),
                        ],
                      ),
                    ),
                    const SizedBox(height: 10),
                    Flexible(child: child),
                  ],
                ),
              ),
            ),
          ),
        ),
      ],
    );
  }
}
