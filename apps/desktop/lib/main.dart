import 'dart:async';
import 'dart:io';
import 'dart:ui' show FramePhase;

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import 'ipc/remote_profiles.dart';
import 'session_controller.dart';
import 'ui/display_prefs.dart';
import 'ui/primitives.dart';
import 'ui/shell.dart';
import 'ui/tokens.dart';
import 'ui/transcript.dart';

void main(List<String> arguments) {
  WidgetsFlutterBinding.ensureInitialized();
  // Keep Flutter's raster image cache compact for this pure-vector desktop UI.
  PaintingBinding.instance.imageCache.maximumSizeBytes = 16 << 20;
  PaintingBinding.instance.imageCache.maximumSize = 64;
  final trace = arguments.firstOrNull == '--trace-history';
  final List<SessionController> sessions;
  try {
    sessions = launchSessions(
      trace ? arguments.sublist(1) : arguments,
      rowLog: trace && const bool.fromEnvironment('FLINT_TRACE_ROWS')
          ? stdout.writeln
          : null,
    );
  } on FormatException {
    runApp(const Flint(invalidLaunch: true));
    return;
  }
  if (trace) {
    WidgetsFlutterBinding.ensureInitialized().addTimingsCallback((frames) {
      for (final frame in frames) {
        final times = FramePhase.values.map(frame.timestampInMicroseconds);
        stdout.writeln(
          'flint-trace frame ${frame.frameNumber} ${times.join(' ')}',
        );
      }
    });
  }
  runApp(
    Flint(
      sessions: sessions,
      desktop: arguments.isEmpty,
      createProfiles: arguments.isEmpty ? DaemonProfileStore.new : null,
    ),
  );
  for (final (index, session) in sessions.indexed) {
    unawaited(
      session.follow(
        onSnapshot: trace
            ? (page, elapsed) {
                stdout.writeln(
                  'flint-trace snapshot $index ${page.turns.length} '
                  '${page.turns.firstOrNull?.number ?? 0} ${page.nextBefore ?? 0} '
                  '${session.feed.cursor.after?.value ?? 0} ${elapsed.inMicroseconds}',
                );
              }
            : null,
      ),
    );
  }
}

class Flint extends StatefulWidget {
  const Flint({
    super.key,
    this.sessions = const [],
    this.invalidLaunch = false,
    this.desktop = false,
    this.createProfiles,
  });

  final List<SessionController> sessions;
  final bool invalidLaunch;
  final bool desktop;
  final DaemonProfileStore Function()? createProfiles;

  @override
  State<Flint> createState() => _FlintState();
}

class _FlintState extends State<Flint> {
  static const _windowChannel = MethodChannel('flint/window');
  ThemeMode _mode = ThemeMode.light;
  late final DaemonProfileStore? _profiles;

  @override
  void initState() {
    super.initState();
    _profiles = widget.createProfiles?.call();
    // A history-only window owns no daemon or tasks. AppKit still routes
    // application-wide Quit through the same channel as a desktop window.
    if (!widget.desktop) {
      _windowChannel.setMethodCallHandler((call) async {
        if (call.method == 'requestQuit') {
          await _windowChannel.invokeMethod<void>('confirmQuit', {
            'stopDaemon': false,
          });
        }
      });
    }
    _syncWindowChrome(_mode);
  }

  @override
  void dispose() {
    _profiles?.dispose();
    if (!widget.desktop) _windowChannel.setMethodCallHandler(null);
    super.dispose();
  }

  void _syncWindowChrome(ThemeMode next) {
    final dark = next == ThemeMode.dark;
    final palette = dark ? FlintPalette.dark : FlintPalette.light;
    unawaited(
      _windowChannel
          .invokeMethod<void>('setTheme', <String, Object>{
            'dark': dark,
            'captionColor': palette.bg.toARGB32(),
            'textColor': palette.fg.toARGB32(),
            // DWM consumes opaque RGB and ignores the alpha channel.
            'borderColor': Color.alphaBlend(
              palette.divider,
              palette.bg,
            ).toARGB32(),
          })
          .catchError((Object _) {}),
    );
  }

  void _toggleTheme() {
    final next = _mode == ThemeMode.light ? ThemeMode.dark : ThemeMode.light;
    _syncWindowChrome(next);
    setState(() => _mode = next);
  }

  @override
  Widget build(BuildContext context) {
    final dark = _mode == ThemeMode.dark;
    return MaterialApp(
      title: 'Flint',
      debugShowCheckedModeBanner: false,
      theme: buildFlintTheme(Brightness.light),
      darkTheme: buildFlintTheme(Brightness.dark),
      themeMode: _mode,
      themeAnimationDuration: FlintMotion.instant,
      home: widget.desktop
          ? FlintShell(
              dark: dark,
              onToggleTheme: _toggleTheme,
              profiles: _profiles,
              displayFile: DisplayPrefs.localFile,
            )
          : _HistoryTraceShell(
              sessions: widget.sessions,
              invalidLaunch: widget.invalidLaunch,
              dark: dark,
              onToggleTheme: _toggleTheme,
            ),
    );
  }
}

class _HistoryTraceShell extends StatefulWidget {
  const _HistoryTraceShell({
    required this.sessions,
    required this.invalidLaunch,
    required this.dark,
    required this.onToggleTheme,
  });

  final List<SessionController> sessions;
  final bool invalidLaunch;
  final bool dark;
  final VoidCallback onToggleTheme;

  @override
  State<_HistoryTraceShell> createState() => _HistoryTraceShellState();
}

class _HistoryTraceShellState extends State<_HistoryTraceShell> {
  final _search = TextEditingController();
  final _focus = FocusNode();
  late SessionController? _selected = widget.sessions.firstOrNull;

  void _select(SessionController session) {
    if (_selected == session) return;
    _selected?.cancelParsing();
    setState(() => _selected = session);
  }

  @override
  void dispose() {
    for (final s in widget.sessions) {
      s.dispose();
    }
    _focus.dispose();
    _search.dispose();
    super.dispose();
  }

  KeyEventResult _handleShortcut(FocusNode _, KeyEvent event) {
    if (isComposingText(_search.value)) {
      return KeyEventResult.skipRemainingHandlers;
    }
    final hw = HardwareKeyboard.instance;
    for (var i = 0; i < widget.sessions.length; i++) {
      final key = LogicalKeyboardKey(LogicalKeyboardKey.digit1.keyId + i);
      if (SingleActivator(key, control: true).accepts(event, hw)) {
        _select(widget.sessions[i]);
        return KeyEventResult.handled;
      }
    }
    if (const SingleActivator(
      LogicalKeyboardKey.keyK,
      control: true,
    ).accepts(event, hw)) {
      _focus.requestFocus();
      _search.selection = TextSelection(
        baseOffset: 0,
        extentOffset: _search.text.length,
      );
      return KeyEventResult.handled;
    }
    return KeyEventResult.ignored;
  }

  @override
  Widget build(BuildContext context) {
    final p = FlintPalette.of(context);
    return Focus(
      canRequestFocus: false,
      onKeyEvent: _handleShortcut,
      child: Scaffold(
        backgroundColor: p.bg,
        body: DefaultTextStyle(
          style: FlintText.body.copyWith(color: p.fg),
          child: Row(
            children: [
              SizedBox(
                width: 248,
                child: ColoredBox(
                  color: p.sidebar,
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: [
                      Padding(
                        padding: const EdgeInsets.fromLTRB(14, 14, 10, 10),
                        child: Row(
                          children: [
                            Expanded(
                              child: Text(
                                'Flint',
                                style: FlintText.style(
                                  size: 16,
                                  weight: FontWeight.w600,
                                  color: p.fg,
                                ),
                              ),
                            ),
                            FlintButton(
                              icon: widget.dark
                                  ? FlintGlyph.sun
                                  : FlintGlyph.moon,
                              tooltip: widget.dark ? '切换到亮色主题' : '切换到暗色主题',
                              height: 28,
                              onPressed: widget.onToggleTheme,
                            ),
                          ],
                        ),
                      ),
                      Padding(
                        padding: const EdgeInsets.symmetric(horizontal: 12),
                        child: FlintField(
                          controller: _search,
                          focusNode: _focus,
                          hint: '搜索会话',
                          prefix: FlintGlyph.search,
                          onRail: true,
                        ),
                      ),
                      const SizedBox(height: 10),
                      Expanded(
                        child: ValueListenableBuilder<TextEditingValue>(
                          valueListenable: _search,
                          builder: (context, val, _) {
                            final q = val.text.trim().toLowerCase();
                            final matched = [
                              for (final s in widget.sessions)
                                if (s.label.toLowerCase().contains(q)) s,
                            ];
                            if (matched.isEmpty) {
                              return Center(
                                child: Text(
                                  widget.invalidLaunch
                                      ? '会话启动参数无效'
                                      : q.isEmpty
                                      ? '暂无会话'
                                      : '没有匹配的会话',
                                  style: FlintText.style(
                                    size: 12,
                                    color: p.muted,
                                  ),
                                ),
                              );
                            }
                            return ListView(
                              padding: const EdgeInsets.symmetric(
                                horizontal: 8,
                              ),
                              children: [
                                for (final s in matched)
                                  FlintButton(
                                    key: ObjectKey(s),
                                    label: s.label,
                                    selected: s == _selected,
                                    expand: true,
                                    alignment: Alignment.centerLeft,
                                    height: 32,
                                    onPressed: () => _select(s),
                                  ),
                              ],
                            );
                          },
                        ),
                      ),
                    ],
                  ),
                ),
              ),
              Expanded(
                child: _selected == null
                    ? Center(
                        child: Text(
                          '尚未连接会话',
                          style: FlintText.style(size: 13, color: p.muted),
                        ),
                      )
                    : FlintTranscript(
                        key: ObjectKey(_selected),
                        session: _selected!,
                        bottomPadding: 28,
                      ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}
