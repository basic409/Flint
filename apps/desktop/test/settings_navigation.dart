import 'package:flutter_test/flutter_test.dart';

/// Keep the navigation transitions inside the first 500 ms retry interval.
Future<void> openSettingsSection(WidgetTester tester, String section) async {
  await tester.tap(find.text('设置'));
  await tester.pump();
  await tester.pump(const Duration(milliseconds: 200));
  if (section == '远端连接') {
    await tester.tap(find.text('通用'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));
  }
  await tester.tap(find.text(section));
  await tester.pump();
  await tester.pump(const Duration(milliseconds: 130));
}
