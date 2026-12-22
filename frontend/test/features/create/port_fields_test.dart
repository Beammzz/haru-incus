import 'dart:io';

import 'package:flutter/rendering.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/core/theme.dart';
import 'package:incusui/features/create/data/create_form.dart';
import 'package:incusui/features/create/widgets/port_fields.dart';
import 'package:material_ui/material_ui.dart';

/// The test font is about twice as wide as this one, which the app uses.
Future<void> loadRoboto() async {
  final root = Platform.environment['FLUTTER_ROOT']!;
  final font = File(
    '$root/bin/cache/artifacts/material_fonts/Roboto-Regular.ttf',
  );
  final bytes = ByteData.sublistView(font.readAsBytesSync());
  await (FontLoader('Roboto')..addFont(Future.value(bytes))).load();
}

/// The fields as the page shows them, on a screen this wide.
Future<void> pump(WidgetTester tester, double width) async {
  tester.view.physicalSize = Size(width, 800);
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);
  await tester.pumpWidget(
    MaterialApp(
      theme: buildTheme(Brightness.light),
      home: Scaffold(
        body: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 16),
          child: PortFields(
            rows: [PortRow()],
            errors: const {},
            onChanged: () {},
          ),
        ),
      ),
    ),
  );
}

Rect place(WidgetTester tester, String key) =>
    tester.getRect(find.byKey(ValueKey(key)));

void main() {
  setUpAll(loadRoboto);

  // 512 leaves the least for one line.
  for (final width in [320.0, 360.0, 511.0, 512.0]) {
    testWidgets('port labels are readable at $width px', (tester) async {
      await pump(tester, width);
      for (final label in ['Host port', 'Container port']) {
        final text = tester.renderObject<RenderParagraph>(
          find.descendant(
            of: find.text(label),
            matching: find.byType(RichText),
          ),
        );
        // Not the test font, or this would prove nothing.
        final needed = text.getMaxIntrinsicWidth(double.infinity);
        expect(needed, inInclusiveRange(40, 120), reason: label);
        expect(text.size.width, greaterThanOrEqualTo(needed), reason: label);
        expect(text.didExceedMaxLines, isFalse, reason: label);
      }
      expect(tester.takeException(), isNull);
    });
  }

  testWidgets('the ports go under the protocol on a phone', (tester) async {
    await pump(tester, 360);
    final protocol = place(tester, 'ports.0.protocol');
    final remove = place(tester, 'ports.0.remove');
    final host = place(tester, 'ports.0.host');
    final container = place(tester, 'ports.0.container');
    expect(remove.top, lessThan(protocol.bottom));
    expect(host.top, greaterThanOrEqualTo(protocol.bottom));
    expect(container.top, host.top);

    await pump(tester, 720);
    expect(
      place(tester, 'ports.0.host').top,
      place(tester, 'ports.0.protocol').top,
    );
  });
}
