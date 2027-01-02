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
    final content = Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        _searchBar(context, p),
        Padding(
          padding: const EdgeInsets.fromLTRB(16, 0, 16, 12),
          child: Wrap(
            spacing: 8,
            runSpacing: 6,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              if (workspace case final ws?)
                _SearchFilter(
                  label: currentWorkspaceOnly ? '当前工作区' : '全部工作区',
                  icon: FlintGlyph.folder,
                  tooltip: currentWorkspaceOnly
                      ? '切换为全部工作区'
                      : '仅搜索 ${ws.displayName}',
                  selected: currentWorkspaceOnly,
                  onPressed: () =>
                      onFilter(!currentWorkspaceOnly, tag, pinnedOnly),
                ),
              _SearchFilter(
                label: pinnedOnly ? '仅置顶' : '仅收藏',
                icon: FlintGlyph.pin,
                tooltip: pinnedOnly ? '取消置顶筛选' : '仅置顶',
                selected: pinnedOnly,
                onPressed: () =>
                    onFilter(currentWorkspaceOnly, tag, !pinnedOnly),
              ),
              if (tags.isNotEmpty)
                FlintSessionTagFilter(
                  tags: tags,
                  selected: tag,
                  onSelected: (item) =>
                      onFilter(currentWorkspaceOnly, item, pinnedOnly),
                ),
            ],
          ),
        ),
        Divider(height: 1, thickness: 1, color: p.divider),
        Flexible(child: child),
        Divider(height: 1, thickness: 1, color: p.divider),
        Padding(
          padding: const EdgeInsets.symmetric(horizontal: 18, vertical: 10),
          child: Text(
            '↑↓ 选择   ·   Enter 打开   ·   Esc 关闭',
            style: FlintText.style(size: 12, color: p.muted, height: 1.4),
          ),
        ),
      ],
    );
    return Stack(
      children: [
        Positioned.fill(
          child: GestureDetector(
            behavior: HitTestBehavior.opaque,
            onTap: onClose,
            child: ColoredBox(color: Colors.black.withValues(alpha: 0.24)),
          ),
        ),
        LayoutBuilder(
          builder: (context, bounds) {
            // Keep the field still as the number of matches changes.
            const maxHeight = 540.0;
            final top = ((bounds.maxHeight - maxHeight) * 0.45).clamp(
              12.0,
              180.0,
            );
            return Align(
              alignment: Alignment.topCenter,
              child: Padding(
                padding: EdgeInsets.fromLTRB(16, top, 16, 12),
                child: ConstrainedBox(
                  constraints: const BoxConstraints(
                    maxWidth: 660,
                    maxHeight: maxHeight,
                  ),
                  child: FlintPaletteSurface(
                    child: MediaQuery.disableAnimationsOf(context)
                        ? content
                        : AnimatedSize(
                            duration: FlintMotion.hover,
                            curve: FlintMotion.easeOut,
                            alignment: Alignment.topCenter,
                            child: content,
                          ),
                  ),
                ),
              ),
            );
          },
        ),
      ],
    );
  }

  Widget _searchBar(BuildContext context, FlintPalette p) {
    final style = FlintText.style(size: 15, height: 1.25, color: p.fg);
    final lineHeight =
        MediaQuery.textScalerOf(context).scale(style.fontSize!) * style.height!;
    final inset = (FlintButtonSize.toolbar.height - lineHeight) / 2;
    return Padding(
      padding: const EdgeInsets.fromLTRB(14, 14, 14, 10),
      child: Row(
        spacing: 10,
        children: [
          Expanded(
            child: FlintFocusRing(
              focusNode: focus,
              radius: 16,
              child: Material(
                color: p.popover,
                shape: p.popoverShape(16),
                child: Padding(
                  padding: const EdgeInsets.fromLTRB(12, 4, 6, 4),
                  child: Row(
                    spacing: 10,
                    children: [
                      FlintIcon(FlintGlyph.search, size: 17, color: p.muted),
                      Expanded(
                        child: TextField(
                          key: const ValueKey('search-palette-input'),
                          selectionControls: desktopTextSelectionHandleControls,
                          controller: controller,
                          focusNode: focus,
                          onEditingComplete: () {},
                          style: style,
                          cursorColor: p.fg,
                          textAlignVertical: TextAlignVertical.center,
                          decoration: InputDecoration(
                            constraints: BoxConstraints.tightFor(
                              height: FlintButtonSize.toolbar.height,
                            ),
                            isDense: true,
                            border: InputBorder.none,
                            hintText: '搜索标题、正文、摘要或快捷命令…',
                            hintStyle: style.copyWith(color: p.muted),
                            // Leave the bottom flexible so taller CJK hint
                            // glyphs cannot push the editable line upward.
                            contentPadding: EdgeInsets.only(
                              top: inset.clamp(0.0, double.infinity),
                            ),
                          ),
                        ),
                      ),
                      if (controller.text.isNotEmpty)
                        FlintButton(
                          icon: FlintGlyph.close,
                          tooltip: '清空搜索',
                          onPressed: () {
                            controller.clear();
                            focus.requestFocus();
                          },
                        ),
                    ],
                  ),
                ),
              ),
            ),
          ),
          FlintButton(
            size: FlintButtonSize.compact,
            outlined: true,
            label: 'Esc',
            labelStyle: FlintText.style(size: 12, monospace: true, height: 1),
            semanticLabel: '关闭 (Esc)',
            tooltip: '关闭 (Esc)',
            onPressed: onClose,
          ),
        ],
      ),
    );
  }
}

class _SearchFilter extends StatelessWidget {
  const _SearchFilter({
    required this.label,
    required this.icon,
    required this.tooltip,
    required this.selected,
    required this.onPressed,
  });

  final String label;
  final FlintGlyph icon;
  final String tooltip;
  final bool selected;
  final VoidCallback onPressed;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return Tooltip(
      message: tooltip,
      child: Semantics(
        selected: selected,
        child: FlintFocusRing(
          radius: 16,
          child: TextButton(
            onPressed: onPressed,
            style: TextButton.styleFrom(
              foregroundColor: selected ? p.bg : p.fg,
              backgroundColor: selected ? p.fg : p.popover,
              side: BorderSide(color: selected ? p.fg : p.divider),
              padding: const EdgeInsets.symmetric(horizontal: 12),
              minimumSize: const Size(0, 32),
              tapTargetSize: MaterialTapTargetSize.shrinkWrap,
              shape: const StadiumBorder(),
              elevation: 0,
              splashFactory: NoSplash.splashFactory,
              disabledMouseCursor: SystemMouseCursors.basic,
              animationDuration: FlintMotion.resolve(
                context,
                FlintMotion.hover,
              ),
            ),
            child: Row(
              mainAxisSize: MainAxisSize.min,
              spacing: 6,
              children: [
                FlintIcon(icon, size: 14, color: selected ? p.bg : p.muted),
                Text(label, style: FlintText.style(size: 12.5, height: 1.2)),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

/// Common frame for the command palette and shortcut reference.
class FlintPaletteSurface extends StatelessWidget {
  const FlintPaletteSurface({super.key, required this.child});

  final Widget child;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return FlintFadeIn(
      offsetY: 0,
      child: Material(
        color: p.popover,
        shape: p.popoverShape(12),
        clipBehavior: Clip.antiAlias,
        child: child,
      ),
    );
  }
}

class FlintKeycap extends StatelessWidget {
  const FlintKeycap(this.chord, {super.key});

  final String chord;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return Container(
      height: 24,
      padding: const EdgeInsets.symmetric(horizontal: 7),
      decoration: BoxDecoration(
        color: p.surface,
        border: p.hairline,
        borderRadius: BorderRadius.circular(5),
      ),
      child: Center(
        widthFactor: 1,
        child: FittedBox(
          fit: BoxFit.scaleDown,
          child: Text(
            chord,
            maxLines: 1,
            softWrap: false,
            style: FlintText.style(
              size: 12,
              height: 1.25,
              color: p.fg,
              monospace: true,
            ),
          ),
        ),
      ),
    );
  }
}
