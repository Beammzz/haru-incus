import 'package:flutter/rendering.dart' show RenderParagraph;
import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/core/confirm.dart';
import 'package:incusui/core/section.dart';
import 'package:incusui/core/status_label.dart';
import 'package:incusui/core/tag.dart';
import 'package:incusui/core/theme.dart';
import 'package:incusui/core/tokens.dart';
import 'package:incusui/core/usage_bar.dart';
import 'package:material_ui/material_ui.dart';

Future<void> _pump(
  WidgetTester tester,
  Widget child, {
  Size size = const Size(1000, 800),
  Brightness brightness = Brightness.light,
}) async {
  tester.view.physicalSize = size;
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);
  await tester.pumpWidget(
    MaterialApp(
      theme: buildTheme(brightness),
      builder: (context, child) => Theme(
        data: buildTheme(brightness, sheets: size.width < Widths.wide),
        child: child!,
      ),
      home: Scaffold(body: Center(child: child)),
    ),
  );
}

void main() {
  testWidgets('each state has a shape and a colour of its own', (tester) async {
    PaintPattern shape(StatusTone tone) => switch (tone) {
      StatusTone.running => paints..circle(style: PaintingStyle.fill),
      StatusTone.stopped => paints..rrect(),
      StatusTone.frozen =>
        paints
          ..rect()
          ..rect(),
      StatusTone.offline =>
        paints
          ..arc()
          ..arc()
          ..arc()
          ..arc(),
      StatusTone.error => paints..path(),
    };
    for (final tone in StatusTone.values) {
      await _pump(tester, StatusMark(tone));
      final mark = find.descendant(
        of: find.byType(StatusMark),
        matching: find.byType(CustomPaint),
      );
      for (final other in StatusTone.values) {
        expect(
          mark,
          other == tone ? shape(other) : isNot(shape(other)),
          reason: '$tone drawn as $other',
        );
      }
    }
  });

  testWidgets('a mark alone says its state', (tester) async {
    await _pump(tester, const StatusMark(StatusTone.offline, label: 'Offline'));
    expect(find.bySemanticsLabel('Offline'), findsOneWidget);
  });

  test('use is high from 85%', () {
    expect(isHigh(.849), isFalse);
    expect(isHigh(.85), isTrue);
  });

  testWidgets('a high bar has the offline colour', (tester) async {
    Color? colour() => tester
        .widget<LinearProgressIndicator>(find.byType(LinearProgressIndicator))
        .color;
    await _pump(tester, const UsageBar(.5, label: 'Memory'));
    expect(colour(), accent.light);
    await _pump(tester, const UsageBar(.85, label: 'Memory'));
    expect(colour(), Palette.light.offline);
  });

  testWidgets('a usage without a limit has no bar', (tester) async {
    await _pump(tester, const UsageRow(label: 'Memory', value: '12 MiB'));
    expect(find.text('12 MiB'), findsOneWidget);
    expect(find.byType(UsageBar), findsNothing);
  });

  testWidgets('a red tag is red text on the card', (tester) async {
    await _pump(tester, const Tag('Expired', tone: TagTone.error));
    final text = tester.renderObject<RenderParagraph>(find.text('Expired'));
    expect(text.text.style!.color, Palette.light.error);
  });

  testWidgets('a section has its title, action and rows', (tester) async {
    await _pump(
      tester,
      Section(
        title: 'Network',
        action: TextButton(onPressed: () {}, child: const Text('Add')),
        children: const [Fact('Address', '192.0.2.10')],
      ),
    );
    for (final text in ['Network', 'Add', 'Address', '192.0.2.10']) {
      expect(find.text(text), findsOneWidget);
    }
  });

  for (final (size, sheet) in [
    (const Size(400, 800), true),
    (const Size(839, 800), true),
    (const Size(840, 800), false),
  ]) {
    testWidgets('a dialog at ${size.width} px', (tester) async {
      await _pump(
        tester,
        Builder(
          builder: (context) => TextButton(
            onPressed: () =>
                confirm(context, title: 'T', text: 'Text', action: 'Do'),
            child: const Text('open'),
          ),
        ),
        size: size,
      );
      await tester.tap(find.text('open'));
      await tester.pumpAndSettle();
      final box = tester.getRect(
        find
            .descendant(
              of: find.byType(AlertDialog),
              matching: find.byType(Material),
            )
            .first,
      );
      if (sheet) {
        expect(box.bottom, size.height);
        expect(box.width, size.width < 560 ? size.width : 560);
      } else {
        expect(box.center.dy, closeTo(size.height / 2, 1));
      }
      // It closes only by its buttons or a tap beside it, never by a swipe.
      await tester.drag(find.text('T'), const Offset(0, 300));
      await tester.pumpAndSettle();
      expect(find.text('T'), findsOneWidget);
    });
  }
}
