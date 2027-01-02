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
      // Fixed shortcuts run before editable shortcuts.
      if (activator == null) continue;
      if (_sameChord(activator, shortcutHelpKey) ||
          _readingBindings.keys.any((key) => _sameChord(activator, key))) {
        _reservedOverrides[action] = item.chord;
        continue;
      }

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

  final _reservedOverrides = <FlintShortcut, String>{};

  String operator [](FlintShortcut action) => _bindings[action]!.label;

  // Keep an old, now-reserved override visible in the editor so users can
  // resolve the conflict explicitly without losing the original setting.
  String editableChord(FlintShortcut action) =>
      _reservedOverrides[action] ?? this[action];

  FlintShortcut? match(KeyEvent event) {
    if (event is! KeyDownEvent || event.synthesized) return null;
    final hw = HardwareKeyboard.instance;
    for (final entry in _bindings.entries) {
      if (entry.value.activator.accepts(event, hw)) return entry.key;
    }
    return null;
  }
}

const shortcutHelpKey = SingleActivator(
  LogicalKeyboardKey.slash,
  control: true,
  includeRepeats: false,
);

enum ReadingShortcut {
  increase('增大字号', 'Ctrl+=', LogicalKeyboardKey.numpadAdd),
  decrease('减小字号', 'Ctrl+-', LogicalKeyboardKey.numpadSubtract),
  reset('重置字号', 'Ctrl+0', LogicalKeyboardKey.numpad0);

  const ReadingShortcut(this.label, this.chord, this.numpad);
  final String label;
  final String chord;
  final LogicalKeyboardKey numpad;

  static ReadingShortcut? match(KeyEvent event) {
    final hw = HardwareKeyboard.instance;
    for (final binding in _readingBindings.entries) {
      if (binding.key.accepts(event, hw)) return binding.value;
    }
    return null;
  }
}

final _readingBindings = {
  for (final action in ReadingShortcut.values) ...{
    parseDesktopChord(action.chord)!: action,
    SingleActivator(action.numpad, control: true): action,
  },
  // On a US keyboard '+' is Shift+=. Some layouts have a dedicated '+'.
  const SingleActivator(LogicalKeyboardKey.equal, control: true, shift: true):
      ReadingShortcut.increase,
  SingleActivator(LogicalKeyboardKey('+'.codeUnitAt(0)), control: true):
      ReadingShortcut.increase,
};

const _navigationChords = [('快捷键速查', 'Ctrl+/'), ('侧栏操作菜单', 'Shift+F10')];
const navigationKeys = [..._navigationChords, ('关闭弹窗或设置', 'Esc')];
final chatKeys = [
  for (final action in ReadingShortcut.values) (action.label, action.chord),
  ('快速切换会话', 'Ctrl+1 … 9'),
  ('侧栏上一条 / 下一条会话', 'Alt+↑ / ↓'),
  ('发送消息 / 换行', 'Enter / Shift+Enter'),
  ('命令、提示模板和本地技能', '/'),
  ('选择候选项 / 确认', '↑ ↓ / Tab 或 Enter'),
];
const editorKeys = [
  ('粘贴文本或图片', 'Ctrl+V'),
  ('撤销编辑', 'Ctrl+Z'),
  ('全选', 'Ctrl+A'),
  ('复制', 'Ctrl+C'),
  ('剪切', 'Ctrl+X'),
];

final _reservedChords = [
  ..._navigationChords,
  for (var i = 1; i <= 9; i++) ('快速切换会话', 'Ctrl+$i'),
  ('侧栏上一条会话', 'Alt+Up'),
  ('侧栏下一条会话', 'Alt+Down'),
  ...editorKeys,
].map((item) => (item.$1, parseDesktopChord(item.$2)!)).toList(growable: false);

/// Compare activators, not display strings. In particular Alt+ctrl+B and
/// Ctrl+Alt+b address the same key. Fixed actions run before saved chords.
Map<FlintShortcut, String> shortcutIssues(
  Map<FlintShortcut, String> draft, {
  Iterable<ShortcutBinding> otherBindings = const [],
}) {
  final errors = <FlintShortcut, String>{};
  final parsed = <FlintShortcut, SingleActivator>{};
  final occupied = [
    ..._reservedChords,
    for (final binding in _readingBindings.entries)
      (binding.value.label, binding.key),
    for (final item in otherBindings)
      if (parseDesktopChord(item.chord) case final chord?) (item.action, chord),
  ];
  for (final entry in draft.entries) {
    final key = parseDesktopChord(entry.value.trim());
    if (key == null) {
      errors[entry.key] = '无效组合键，请使用 Ctrl+K 或 F8 等格式';
      continue;
    }
    for (final (label, chord) in occupied) {
      if (_sameChord(key, chord)) {
        errors[entry.key] = '与「$label」冲突';
        break;
      }
    }
    for (final other in parsed.entries) {
      if (_sameChord(key, other.value)) {
        errors[entry.key] = '与「${other.key.label}」冲突';
        errors[other.key] = '与「${entry.key.label}」冲突';
      }
    }
    parsed[entry.key] = key;
  }
  return errors;
}
