import 'package:material_ui/material_ui.dart';

import 'desktop_shortcuts.dart';
import 'primitives.dart';
import 'tokens.dart';

Future<bool?> showShortcutsOverlay(
  BuildContext context,
  DesktopShortcuts bindings,
) => showFlintPanel<bool>(
  context,
  title: '快捷键速查',
  toggle: shortcutHelpKey,
  body: FlintShortcutsOverlay(bindings: bindings),
);

class FlintShortcutsOverlay extends StatelessWidget {
  const FlintShortcutsOverlay({super.key, required this.bindings});

  final DesktopShortcuts bindings;

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    (String, String) action(FlintShortcut item) => (item.label, bindings[item]);

    Widget group(String title, List<(String, String)> keys) => Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Semantics(
          header: true,
          child: Text(
            title,
            style: FlintText.style(
              size: 13,
              weight: FontWeight.w600,
              color: p.muted,
            ),
          ),
        ),
        const SizedBox(height: 6),
        for (final (label, chord) in keys)
          Padding(
            padding: const EdgeInsets.symmetric(vertical: 3),
            child: Row(
              spacing: 12,
              children: [
                Expanded(
                  child: Text(
                    label,
                    style: FlintText.style(size: 14, color: p.fg),
                  ),
                ),
                Flexible(
                  child: Align(
                    alignment: Alignment.centerRight,
                    child: Container(
                      decoration: BoxDecoration(
                        color: p.elevated,
                        borderRadius: BorderRadius.circular(6),
                      ),
                      padding: const EdgeInsets.symmetric(
                        horizontal: 9,
                        vertical: 3,
                      ),
                      child: Text(
                        chord,
                        style: FlintText.style(
                          size: 13,
                          monospace: true,
                          color: p.fg,
                        ),
                      ),
                    ),
                  ),
                ),
              ],
            ),
          ),
      ],
    );
    return Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 16,
      children: [
        Flexible(
          child: SingleChildScrollView(
            child: Column(
              spacing: 16,
              children: [
                group('导航', [
                  action(FlintShortcut.search),
                  action(FlintShortcut.toggleLeft),
                  action(FlintShortcut.openSettings),
                  ...navigationKeys,
                ]),
                group('对话', [action(FlintShortcut.newSession), ...chatKeys]),
                group('编辑器', editorKeys),
                group('检查器', [action(FlintShortcut.toggleRight)]),
              ],
            ),
          ),
        ),
        Row(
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
      ],
    );
  }
}
