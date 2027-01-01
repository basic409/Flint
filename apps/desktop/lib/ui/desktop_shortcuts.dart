import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../generated/protocol.dart';

enum FlintShortcut {
  newSession('new_session', '新建会话', 'Ctrl+N'),
  search('search', '全局搜索与命令', 'Ctrl+K'),
  toggleLeft('toggle_left', '折叠 / 展开左侧栏', 'Ctrl+B'),
  toggleRight('toggle_right', '折叠 / 展开右侧检查器', 'Ctrl+Alt+B'),
  openSettings('open_settings', '打开设置', 'Ctrl+,');

  const FlintShortcut(this.action, this.label, this.fallback);

  final String action;
  final String label;
  final String fallback;
}

/// Same chord vocabulary as desktop/preferences.rs. Never depend on debugName:
/// it is unavailable in a Windows release build.
SingleActivator? parseDesktopChord(String chord) {
  final parts = chord.toLowerCase().split('+');
  final key = parts.removeLast();
  final mods = parts.toSet();
  if (mods.length != parts.length ||
      !const {'ctrl', 'alt', 'meta', 'shift'}.containsAll(mods)) {
    return null;
  }
  const named = {
    'enter': LogicalKeyboardKey.enter,
    'tab': LogicalKeyboardKey.tab,
    'space': LogicalKeyboardKey.space,
    'backspace': LogicalKeyboardKey.backspace,
    'delete': LogicalKeyboardKey.delete,
    'up': LogicalKeyboardKey.arrowUp,
    'down': LogicalKeyboardKey.arrowDown,
    'left': LogicalKeyboardKey.arrowLeft,
    'right': LogicalKeyboardKey.arrowRight,
    'home': LogicalKeyboardKey.home,
    'end': LogicalKeyboardKey.end,
    'escape': LogicalKeyboardKey.escape,
  };
  final function = key.startsWith('f') ? int.tryParse(key.substring(1)) : null;
  final LogicalKeyboardKey? trigger;
  if (function != null &&
      function >= 1 &&
      function <= 24 &&
      key == 'f$function') {
    trigger = LogicalKeyboardKey(LogicalKeyboardKey.f1.keyId + function - 1);
  } else {
    if (!mods.any((m) => m != 'shift')) return null;
    trigger =
        key.length == 1 && key.codeUnitAt(0) >= 33 && key.codeUnitAt(0) <= 126
        ? LogicalKeyboardKey(key.codeUnitAt(0))
        : named[key];
  }
  if (trigger == null) return null;
  return SingleActivator(
    trigger,
    control: mods.contains('ctrl'),
    alt: mods.contains('alt'),
    shift: mods.contains('shift'),
    meta: mods.contains('meta'),
    includeRepeats: false,
  );
}

bool _sameChord(SingleActivator a, SingleActivator b) =>
    a.trigger == b.trigger &&
    a.control == b.control &&
    a.alt == b.alt &&
    a.shift == b.shift &&
    a.meta == b.meta;

class DesktopShortcuts {
  DesktopShortcuts(List<ShortcutBinding>? saved) {
    for (final item in saved ?? const <ShortcutBinding>[]) {
      final name = item.action.toLowerCase();
      final action = FlintShortcut.values
          .where((s) => s.action == name)
          .firstOrNull;
      if (action == null) continue;
      final activator = parseDesktopChord(item.chord);
      if (activator == null) continue;

      // The daemon rejects duplicate saved chords, but a partial CLI override
      // can claim a default. Give its owner the binding this action vacates.
      for (final entry in _bindings.entries) {
        if (_sameChord(entry.value.activator, activator)) {
          _bindings[entry.key] = _bindings[action]!;
          break;
        }
      }
      _bindings[action] = (label: item.chord, activator: activator);
    }
  }

  final _bindings = {
    for (final action in FlintShortcut.values)
      action: (
        label: action.fallback,
        activator: parseDesktopChord(action.fallback)!,
      ),
  };

  String operator [](FlintShortcut action) => _bindings[action]!.label;

  FlintShortcut? match(KeyEvent event) {
    if (event is! KeyDownEvent || event.synthesized) return null;
    final hw = HardwareKeyboard.instance;
    for (final entry in _bindings.entries) {
      if (entry.value.activator.accepts(event, hw)) return entry.key;
    }
    return null;
  }
}
