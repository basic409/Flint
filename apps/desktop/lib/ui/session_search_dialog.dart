import 'package:material_ui/material_ui.dart';

import '../generated/protocol.dart';
import 'primitives.dart';
import 'session_tags.dart';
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
                shape: p.popoverShape(16),
                clipBehavior: Clip.antiAlias,
                child: Column(
                  mainAxisSize: MainAxisSize.min,
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    Padding(
                      padding: const EdgeInsets.fromLTRB(16, 12, 12, 10),
                      child: Row(
                        spacing: 8,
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
                                selectionControls:
                                    desktopTextSelectionHandleControls,
                                key: const ValueKey('search-palette-input'),
                                controller: controller,
                                focusNode: focus,
                                onEditingComplete: () {},
                                style: FlintText.style(size: 15, color: p.fg),
                                cursorColor: p.fg,
                                textAlignVertical: TextAlignVertical.center,
                                decoration: InputDecoration(
                                  constraints: BoxConstraints.tightFor(
                                    height: FlintButtonSize.toolbar.height,
                                  ),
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
                            onPressed: onClose,
                          ),
                        ],
                      ),
                    ),
                    Padding(
                      padding: const EdgeInsets.symmetric(horizontal: 12),
                      child: Wrap(
                        spacing: FlintButtonSize.toolbarGap,
                        runSpacing: FlintButtonSize.toolbarGap,
                        children: [
                          if (workspace case final ws?)
                            FlintButton(
                              size: FlintButtonSize.toolbar,
                              label: currentWorkspaceOnly ? '当前工作区' : '全部工作区',
                              tooltip: currentWorkspaceOnly
                                  ? '切换为全部工作区'
                                  : '仅搜索 ${ws.displayName}',
                              selected: currentWorkspaceOnly,
                              onPressed: () => onFilter(
                                !currentWorkspaceOnly,
                                tag,
                                pinnedOnly,
                              ),
                            ),
                          FlintButton(
                            size: FlintButtonSize.toolbar,
                            label: '仅收藏',
                            icon: FlintGlyph.pin,
                            selected: pinnedOnly,
                            onPressed: () => onFilter(
                              currentWorkspaceOnly,
                              tag,
                              !pinnedOnly,
                            ),
                          ),
                          if (tags.isNotEmpty)
                            FlintSessionTagFilter(
                              tags: tags,
                              selected: tag,
                              onSelected: (item) => onFilter(
                                currentWorkspaceOnly,
                                item,
                                pinnedOnly,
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
