import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import 'desktop_shortcuts.dart';
import 'primitives.dart';
import 'session_search_dialog.dart';
import 'tokens.dart';

Future<bool?> showShortcutsOverlay(
  BuildContext context,
  DesktopShortcuts bindings,
) => showGeneralDialog<bool>(
  context: context,
  barrierLabel: '关闭快捷键速查',
  barrierDismissible: true,
  barrierColor: Colors.black.withValues(alpha: 0.32),
  // The surface owns the entrance fade. Dismissal is immediate.
  transitionDuration: Duration.zero,
  pageBuilder: (context, _, _) => Focus(
    autofocus: true,
    onKeyEvent: (_, event) {
      if (event is! KeyDownEvent || event.synthesized) {
        return KeyEventResult.ignored;
      }
      if (editorIsComposing) return KeyEventResult.skipRemainingHandlers;
      final hw = HardwareKeyboard.instance;
      if (const SingleActivator(LogicalKeyboardKey.escape).accepts(event, hw) ||
          shortcutHelpKey.accepts(event, hw)) {
        Navigator.of(context).pop();
        return KeyEventResult.handled;
      }
      return KeyEventResult.ignored;
    },
    child: Center(
      child: Padding(
        padding: const EdgeInsets.all(16),
        child: FlintShortcutsOverlay(bindings: bindings),
      ),
    ),
  ),
);

class FlintShortcutsOverlay extends StatelessWidget {
  const FlintShortcutsOverlay({super.key, required this.bindings});

  final DesktopShortcuts bindings;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    (String, String) action(FlintShortcut item) => (item.label, bindings[item]);

    final readingCount = ReadingShortcut.values.length;
    final sessionKeys = chatKeys.skip(readingCount);
    final left = Column(
      spacing: 20,
      children: [
        _ShortcutGroup('会话与', '导航', [
          action(FlintShortcut.newSession),
          action(FlintShortcut.search),
          ('命令面板首项 / 末项', 'Home / End'),
          ...sessionKeys.take(2),
          ...navigationKeys,
        ]),
        _ShortcutGroup('工作区与', '检查器', [
          action(FlintShortcut.toggleLeft),
          action(FlintShortcut.toggleRight),
          action(FlintShortcut.openSettings),
        ]),
      ],
    );
    final right = Column(
      spacing: 20,
      children: [
        _ShortcutGroup('编辑器', '与输入', [...sessionKeys.skip(2), ...editorKeys]),
        _ShortcutGroup('对话', '阅读', chatKeys.take(readingCount).toList()),
      ],
    );

    return SizedBox(
      width: 820,
      child: FlintPaletteSurface(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Padding(
              padding: const EdgeInsets.fromLTRB(22, 14, 14, 14),
              child: Row(
                spacing: 10,
                children: [
                  FlintIcon(FlintGlyph.keyboard, size: 20, color: p.fg),
                  Expanded(
                    child: Semantics(
                      header: true,
                      child: Text(
                        '快捷键速查',
                        style: FlintText.style(
                          size: 17,
                          weight: FontWeight.w600,
                          color: p.fg,
                        ),
                      ),
                    ),
                  ),
                  FlintButton(
                    icon: FlintGlyph.close,
                    tooltip: '关闭快捷键速查',
                    onPressed: () => Navigator.of(context).pop(),
                  ),
                ],
              ),
            ),
            Divider(height: 1, thickness: 1, color: p.divider),
            Flexible(
              child: SingleChildScrollView(
                padding: const EdgeInsets.symmetric(
                  horizontal: 22,
                  vertical: 18,
                ),
                child: LayoutBuilder(
                  builder: (_, bounds) => bounds.maxWidth < 660
                      ? Column(spacing: 20, children: [left, right])
                      : Row(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          spacing: 40,
                          children: [
                            Expanded(child: left),
                            Expanded(child: right),
                          ],
                        ),
                ),
              ),
            ),
            Divider(height: 1, thickness: 1, color: p.divider),
            Padding(
              padding: const EdgeInsets.fromLTRB(22, 12, 18, 12),
              child: Row(
                spacing: 12,
                children: [
                  Expanded(
                    child: Text(
                      '输入文字时优先使用编辑器快捷键。',
                      style: FlintText.style(size: 12, color: p.muted),
                    ),
                  ),
                  FlintButton(
                    icon: FlintGlyph.settings,
                    label: '自定义快捷键',
                    primary: true,
                    onPressed: () => Navigator.of(context).pop(true),
                  ),
                ],
              ),
            ),
          ],
        ),
      ),
    );
  }
}

class _ShortcutGroup extends StatelessWidget {
  const _ShortcutGroup(this.first, this.second, this.items);

  final String first;
  final String second;
  final List<(String, String)> items;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Semantics(
          header: true,
          child: DefaultTextStyle(
            style: FlintText.style(
              size: 13,
              weight: FontWeight.w600,
              color: p.muted,
            ),
            child: Row(
              children: [
                Text(first),
                Text(second),
                const SizedBox(width: 12),
                Expanded(
                  child: Divider(height: 1, thickness: 1, color: p.divider),
                ),
              ],
            ),
          ),
        ),
        const SizedBox(height: 6),
        for (final (label, chord) in items)
          Padding(
            padding: const EdgeInsets.symmetric(vertical: 5),
            child: Row(
              mainAxisAlignment: MainAxisAlignment.spaceBetween,
              spacing: 10,
              children: [
                Flexible(
                  child: Text(
                    label,
                    style: FlintText.style(
                      size: 13.5,
                      height: 1.4,
                      color: p.fg,
                    ),
                  ),
                ),
                Flexible(child: FlintKeycap(chord)),
              ],
            ),
          ),
      ],
    );
  }
}
