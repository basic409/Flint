import 'dart:io';

import 'package:flint/main.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

String source(String path) {
  final file = File(path);
  expect(file.existsSync(), isTrue, reason: 'Missing $path');
  final text = file.readAsStringSync();
  expect(text.trim(), isNotEmpty, reason: 'Empty $path');
  return text;
}

void main() {
  testWidgets('a history-only window can quit without stopping the daemon', (
    tester,
  ) async {
    const channel = MethodChannel('flint/window');
    final messenger = tester.binding.defaultBinaryMessenger;
    final calls = <MethodCall>[];
    messenger.setMockMethodCallHandler(channel, (call) async {
      calls.add(call);
      return null;
    });
    addTearDown(() => messenger.setMockMethodCallHandler(channel, null));
    await tester.pumpWidget(const Flint());
    final theme = calls.singleWhere((call) => call.method == 'setTheme');
    final args = theme.arguments as Map<Object?, Object?>;
    expect(args['dark'], isFalse);
    for (final key in ['captionColor', 'textColor', 'borderColor']) {
      expect(args[key] as int, inInclusiveRange(0, 0xffffffff), reason: key);
    }
    await messenger.handlePlatformMessage(
      channel.name,
      channel.codec.encodeMethodCall(const MethodCall('requestQuit')),
      (_) {},
    );
    await tester.pumpAndSettle();
    final quit = calls.singleWhere((call) => call.method == 'confirmQuit');
    expect(quit.arguments, {'stopDaemon': false});
  });

  test('Linux installs a relocatable Flutter bundle and the locked daemon', () {
    final cmake = source('linux/CMakeLists.txt');
    final runner = source('linux/runner/CMakeLists.txt');
    expect(cmake, contains('set(BINARY_NAME "flint")'));
    expect(cmake, contains('gtk+-3.0'));
    expect(cmake, contains(r'$ORIGIN/lib'));
    expect(cmake, contains('add_subdirectory("runner")'));
    expect(cmake, contains('include(flutter/generated_plugins.cmake)'));
    expect(
      cmake,
      contains(r'add_dependencies(${BINARY_NAME} flutter_assemble)'),
    );
    expect(
      cmake,
      contains('cargo build --offline --locked --release -p flint-daemon'),
    );
    expect(
      cmake,
      matches(
        RegExp(
          r'install\(PROGRAMS "[^"]*/flint-daemon"\s+DESTINATION "\$\{CMAKE_INSTALL_PREFIX\}"',
        ),
      ),
    );
    expect(cmake, contains('FLUTTER_ICU_DATA_FILE'));
    expect(cmake, contains('flutter_assets'));
    expect(cmake, contains('AOT_LIBRARY'));
    expect(source('linux/flutter/CMakeLists.txt'), contains('tool_backend.sh'));
    expect(runner, contains('main.cc'));
    expect(runner, contains('my_application.cc'));
    expect(runner, contains('clipboard_png.cc'));
    expect(runner, contains('generated_plugin_registrant.cc'));
    expect(runner, contains('PkgConfig::GTK'));
    expect(source('linux/runner/main.cc'), contains('g_application_run'));
    expect(
      source('linux/runner/my_application.h'),
      contains('my_application_new'),
    );
  });

  test('macOS workspace builds the AppKit window and embeds its helper', () {
    expect(
      source('macos/Runner.xcworkspace/contents.xcworkspacedata'),
      contains('Runner.xcodeproj'),
    );
    final project = source('macos/Runner.xcodeproj/project.pbxproj');
    for (final reference in [
      'AppDelegate.swift in Sources',
      'MainFlutterWindow.swift in Sources',
      'MainMenu.xib in Resources',
      'GeneratedPluginRegistrant.swift in Sources',
      'INFOPLIST_FILE = Runner/Info.plist',
      'macos_assemble.sh embed',
      'bundle_daemon.sh',
    ]) {
      expect(project, contains(reference));
    }
    expect(
      source('macos/Runner/Base.lproj/MainMenu.xib'),
      contains('customClass="MainFlutterWindow"'),
    );
    final script = source('macos/bundle_daemon.sh');
    expect(
      script,
      contains('cargo build --offline --locked --release -p flint-daemon'),
    );
    expect(script, contains(r'$EXECUTABLE_FOLDER_PATH/flint-daemon'));
    final info = source('macos/Runner/Info.plist');
    expect(
      info,
      matches(
        RegExp(
          r'<plist version="1.0">\s*<dict>.*</dict>\s*</plist>',
          dotAll: true,
        ),
      ),
    );
    final entries = {
      for (final pair in RegExp(
        r'<key>([^<]+)</key>\s*<string>([^<]*)</string>',
      ).allMatches(info))
        pair[1]: pair[2],
    };
    expect(entries['CFBundleExecutable'], r'$(EXECUTABLE_NAME)');
    expect(entries['CFBundleIdentifier'], r'$(PRODUCT_BUNDLE_IDENTIFIER)');
    expect(entries['CFBundlePackageType'], 'APPL');
    expect(entries['CFBundleVersion'], r'$(FLUTTER_BUILD_NUMBER)');
    expect(entries['NSMainNibFile'], 'MainMenu');
    expect(entries['NSPrincipalClass'], 'NSApplication');
    for (final config in ['DebugProfile', 'Release']) {
      final path = 'Runner/$config.entitlements';
      expect(project, contains('CODE_SIGN_ENTITLEMENTS = $path'));
      final entitlements = source('macos/$path');
      expect(entitlements, contains('</plist>'));
      expect(entitlements, isNot(contains('com.apple.security.app-sandbox')));
      expect(
        entitlements.contains('com.apple.security.cs.allow-jit'),
        config == 'DebugProfile',
      );
    }
  });

  test(
    'both runners implement the Windows window channel and close handshake',
    () {
      const channel = 'flint/window';
      final shell = source('lib/ui/shell.dart');
      final main = source('lib/main.dart');
      for (final dart in [main, shell]) {
        expect(dart, contains("MethodChannel('$channel')"));
      }
      final windows = source('windows/runner/flutter_window.cpp');
      final gtk = source('linux/runner/my_application.cc');
      final cocoa = source('macos/Runner/MainFlutterWindow.swift');
      // Compare the dispatch branches, not arbitrary string literals.
      Set<String> names(String text, String pattern) =>
          RegExp(pattern).allMatches(text).map((m) => m[1]!).toSet();
      const common = {
        'confirmQuit',
        'restoreWindow',
        'pickWorkspace',
        'pickImages',
        'setTheme',
        'setHideToTray',
        'readClipboardImage',
      };
      const unix = {...common, 'startDaemon'};
      expect(names(windows, r'method\s*[!=]=\s*"(\w+)"'), common);
      expect(names(gtk, r'g_str_equal\(method,\s*"(\w+)"\)'), unix);
      final cases = names(cocoa, r'case\s+("[^:\n]+"):');
      expect(names(cases.join('\n'), r'"(\w+)"'), unix);
      expect(
        names(
          '$main\n$shell',
          r"_windowChannel\s*\.invoke(?:List)?Method<[^>]+>\(\s*'(\w+)'",
        ),
        unix,
      );
      for (final host in [windows, gtk, cocoa]) {
        expect(host, contains('"$channel"'));
        expect(host, contains('"requestQuit"'));
        expect(host, contains('"stopDaemon"'));
      }
      for (final host in [gtk, cocoa]) {
        expect(host, contains('"flint-daemon"'));
        expect(host, contains('"desktop-serve"'));
      }
      expect(gtk, contains('fl_method_channel_set_method_call_handler'));
      expect(gtk, contains('"delete-event", G_CALLBACK(request_quit)'));
      expect(
        gtk,
        contains(
          'fl_method_channel_invoke_method(self->channel, "requestQuit"',
        ),
      );
      expect(gtk, contains('fl_value_get_type(stop) != FL_VALUE_TYPE_BOOL'));
      expect(gtk, contains('fl_dart_project_set_dart_entrypoint_arguments'));
      expect(gtk, contains('gtk_file_chooser_native_new'));
      expect(gtk, contains('GTK_FILE_CHOOSER_ACTION_SELECT_FOLDER'));
      expect(gtk, contains('gtk_file_chooser_dialog_new'));
      expect(gtk, contains('gtk_widget_set_size_request'));
      expect(cocoa, contains('setMethodCallHandler'));
      expect(cocoa, contains('project.dartEntrypointArguments'));
      expect(
        cocoa,
        contains('guard let stopDaemon = args?["stopDaemon"] as? Bool'),
      );
      expect(cocoa, contains('invokeMethod("requestQuit", arguments: nil)'));
      expect(cocoa, contains('windowShouldClose'));
      expect(cocoa, contains('NSOpenPanel()'));
      expect(cocoa, contains('canChooseDirectories'));
      expect(cocoa, contains('contentMinSize'));
      final delegate = source('macos/Runner/AppDelegate.swift');
      expect(delegate, contains('applicationShouldTerminate('));
      expect(delegate, contains('window.requestQuit()'));
      expect(delegate, contains('.terminateCancel'));
    },
  );
}
