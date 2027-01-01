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

class DesktopShortcuts {
  DesktopShortcuts(List<ShortcutBinding>? saved) {
    final overrides = {
      for (final item in saved ?? const <ShortcutBinding>[])
        item.action.toLowerCase(): item.chord,
    };
    final owners =
        <(LogicalKeyboardKey, bool, bool, bool, bool), FlintShortcut>{};
    void bind(FlintShortcut action, String chord, SingleActivator key) {
      final signature = (
        key.trigger,
        key.control,
        key.alt,
        key.meta,
        key.shift,
      );
      final owner = owners[signature];
      if (owner != null) {
        _conflicts[action] = owner;
        return;
      }
      owners[signature] = action;
      _labels[action] = chord;
      _bindings[action] = key;
    }

    // Reserve explicit chords before assigning any unclaimed defaults.
    for (final action in FlintShortcut.values) {
      final chord = overrides[action.action];
      if (chord == null) continue;
      final activator = parseDesktopChord(chord);
      if (activator != null) bind(action, chord, activator);
    }
    for (final action in FlintShortcut.values) {
      if (_bindings.containsKey(action) || _conflicts.containsKey(action)) {
        continue;
      }
      bind(action, action.fallback, parseDesktopChord(action.fallback)!);
    }
  }

  final _conflicts = <FlintShortcut, FlintShortcut>{};
  FlintShortcut? conflictFor(FlintShortcut action) => _conflicts[action];

  final _labels = <FlintShortcut, String>{};
  final _bindings = <FlintShortcut, SingleActivator>{};

  String operator [](FlintShortcut action) => _labels[action] ?? '';
  String hintFor(FlintShortcut action) => _labels[action] ?? '未绑定';

  FlintShortcut? match(KeyEvent event) {
    if (event is! KeyDownEvent || event.synthesized) return null;
    final hw = HardwareKeyboard.instance;
    for (final entry in _bindings.entries) {
      if (entry.value.accepts(event, hw)) return entry.key;
    }
    return null;
  }
}
