import 'package:flutter/rendering.dart' show RenderParagraph;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/core/choice.dart';
import 'package:incusui/core/dropdown.dart';
import 'package:incusui/core/form_fields.dart';
import 'package:incusui/core/theme.dart';
import 'package:incusui/core/tokens.dart';
import 'package:material_ui/material_ui.dart';

const _desktop = Size(1000, 800);
const _phone = Size(360, 640);

final _field = find.byKey(const ValueKey('field'));
final _menu = find.byKey(const ValueKey('dropdown-menu'));

Finder _row(String text) =>
    find.descendant(of: _menu, matching: find.text(text));

/// A field that keeps what is picked, as a form does.
class _Form extends StatefulWidget {
  const _Form({
    this.count = 5,
    this.value,
    this.label = _short,
    this.error,
    this.enabled = true,
    this.keeps = true,
    this.picks,
  });

  static String _short(int i) => 'Item $i';

  final int count;
  final int? value;
  final String Function(int) label;
  final String? error;
  final bool enabled;
  final bool keeps;
  final List<int?>? picks;

  @override
  State<_Form> createState() => _FormState();
}

class _FormState extends State<_Form> {
  late int? _value = widget.value;

  @override
  Widget build(BuildContext context) => Dropdown<int>(
    key: const ValueKey('field'),
    value: _value,
    decoration: fieldDecoration('Pool', widget.error),
    items: [
      for (var i = 0; i < widget.count; i++)
        DropdownMenuItem(value: i, child: Text(widget.label(i))),
    ],
    onChanged: widget.enabled
        ? (v) {
            widget.picks?.add(v);
            if (widget.keeps) setState(() => _value = v);
          }
        : null,
  );
}

Future<void> _pump(
  WidgetTester tester,
  Widget child, {
  Size size = _desktop,
  Alignment alignment = Alignment.topCenter,
  double textScale = 1,
}) async {
  tester.view.physicalSize = size;
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);
  await tester.pumpWidget(
    MaterialApp(
      theme: buildTheme(Brightness.light, sheets: size.width < Widths.wide),
      builder: (context, child) => MediaQuery.withClampedTextScaling(
        minScaleFactor: textScale,
        maxScaleFactor: textScale,
        child: child!,
      ),
      home: Scaffold(
        body: Align(
          alignment: alignment,
          child: SizedBox(width: 300, child: child),
        ),
      ),
    ),
  );
}

Future<void> _open(WidgetTester tester) async {
  await tester.tap(_field);
  await tester.pumpAndSettle();
}

Future<void> _press(WidgetTester tester, LogicalKeyboardKey key) async {
  await tester.sendKeyEvent(key);
  await tester.pumpAndSettle();
}

void main() {
  for (final size in [_desktop, _phone]) {
    for (final value in [0, 2, 4, null]) {
      testWidgets('the field stays and the list opens below it '
          '(${size.width.round()} wide, item $value is picked)', (
        tester,
      ) async {
        await _pump(tester, _Form(value: value), size: size);
        final field = tester.getRect(_field);
        await _open(tester);
        expect(tester.getRect(_field), field);
        final menu = tester.getRect(_menu);
        expect(menu.top, field.bottom + Space.xs);
        expect(menu.left, field.left);
        expect(menu.width, field.width);
        for (var i = 0; i < 5; i++) {
          expect(_row('Item $i').hitTestable(), findsOne);
        }
      });
    }
  }

  testWidgets('the rows are in line with the text of the field', (
    tester,
  ) async {
    await _pump(tester, const _Form(value: 2));
    final text = tester.getTopLeft(find.text('Item 2')).dx;
    await _open(tester);
    expect(tester.getTopLeft(_row('Item 2')).dx, text);
    expect(tester.getTopLeft(_row('Item 4')).dx, text);
  });

  testWidgets('the picked row stands out', (tester) async {
    await _pump(tester, const _Form(value: 2));
    await _open(tester);
    final scheme = Theme.of(tester.element(_menu)).colorScheme;
    Color? back(String text) => tester
        .widgetList<Ink>(
          find.ancestor(of: _row(text), matching: find.byType(Ink)),
        )
        .map((ink) => (ink.decoration as BoxDecoration?)?.color)
        .firstOrNull;
    expect(back('Item 2'), scheme.surfaceContainerHighest);
    expect(back('Item 1'), isNull);
    Color? colour(String text) => tester
        .renderObject<RenderParagraph>(
          find.descendant(of: _row(text), matching: find.byType(RichText)),
        )
        .text
        .style
        ?.color;
    expect(colour('Item 2'), scheme.primary);
    expect(colour('Item 1'), isNot(scheme.primary));
  });

  testWidgets('with no room below, the list opens above the field', (
    tester,
  ) async {
    await _pump(
      tester,
      const _Form(value: 0),
      alignment: Alignment.bottomCenter,
    );
    final field = tester.getRect(_field);
    await _open(tester);
    expect(tester.getRect(_field), field);
    final menu = tester.getRect(_menu);
    expect(menu.bottom, field.top - Space.xs);
    expect(menu.top, greaterThan(0));
  });

  testWidgets('a long list scrolls below the field, to the picked row', (
    tester,
  ) async {
    await _pump(
      tester,
      const _Form(count: 60, value: 40),
      alignment: Alignment.center,
    );
    final field = tester.getRect(_field);
    await _open(tester);
    final menu = tester.getRect(_menu);
    expect(menu.top, field.bottom + Space.xs);
    expect(menu.bottom, lessThanOrEqualTo(_desktop.height));
    expect(_row('Item 40').hitTestable(), findsOne);
    await tester.scrollUntilVisible(
      _row('Item 59'),
      200,
      scrollable: find.descendant(of: _menu, matching: find.byType(Scrollable)),
    );
    expect(_row('Item 59').hitTestable(), findsOne);
  });

  testWidgets('the list touches the box, not the text of an error', (
    tester,
  ) async {
    await _pump(tester, const _Form());
    final box = tester.getRect(_field);
    await _pump(tester, const _Form(error: 'Pick a pool.'));
    expect(tester.getRect(_field).bottom, greaterThan(box.bottom));
    await _open(tester);
    expect(tester.getRect(_menu).top, box.bottom + Space.xs);
  });

  testWidgets('the list follows the field', (tester) async {
    await _pump(tester, const _Form(), alignment: Alignment.center);
    await _open(tester);
    final before = tester.getRect(_menu);
    tester.view.physicalSize = const Size(900, 700);
    await tester.pumpAndSettle();
    await tester.pumpAndSettle();
    final menu = tester.getRect(_menu);
    expect(menu, isNot(before));
    expect(menu.topLeft, tester.getRect(_field).bottomLeft + _gap);
  });

  testWidgets('a pick closes the list and is told once', (tester) async {
    final picks = <int?>[];
    await _pump(tester, _Form(value: 0, picks: picks));
    await _open(tester);
    await tester.tap(_row('Item 3'));
    await tester.pumpAndSettle();
    expect(_menu, findsNothing);
    expect(picks, [3]);
    expect(
      find.descendant(of: _field, matching: find.text('Item 3')),
      findsOne,
    );
  });

  testWidgets('a pick that is refused is not shown', (tester) async {
    await _pump(tester, const _Form(value: 0, keeps: false));
    await _open(tester);
    await tester.tap(_row('Item 3'));
    await tester.pumpAndSettle();
    expect(find.text('Item 0'), findsOne);
    expect(find.text('Item 3'), findsNothing);
  });

  testWidgets('no choice is a choice too', (tester) async {
    final picks = <String?>[];
    await _pump(
      tester,
      Choice<String?>(
        key: const ValueKey('field'),
        value: 'a',
        items: const {null: 'All hosts', 'a': 'Host a'},
        onChanged: picks.add,
      ),
    );
    final field = tester.getRect(_field);
    await _open(tester);
    expect(tester.getRect(_menu).topLeft, field.bottomLeft + _gap);
    await tester.tap(_row('All hosts'));
    await tester.pumpAndSettle();
    expect(picks, [null]);
  });

  testWidgets('a tap beside the list only closes it', (tester) async {
    final picks = <int?>[];
    await _pump(tester, _Form(value: 0, picks: picks));
    await _open(tester);
    await tester.tapAt(const Offset(5, 700));
    await tester.pumpAndSettle();
    expect(_menu, findsNothing);
    expect(picks, isEmpty);
  });

  testWidgets('it is off without items or while the form is busy', (
    tester,
  ) async {
    for (final form in const [_Form(count: 0), _Form(enabled: false)]) {
      await _pump(tester, KeyedSubtree(key: UniqueKey(), child: form));
      await _open(tester);
      expect(_menu, findsNothing);
      final handle = tester.ensureSemantics();
      expect(
        tester.getSemantics(_field),
        isSemantics(label: 'Pool', isButton: true, isEnabled: false),
      );
      handle.dispose();
    }
  });

  testWidgets('the keyboard opens, moves, picks and closes', (tester) async {
    final picks = <int?>[];
    await _pump(tester, _Form(value: 1, picks: picks));
    await _press(tester, LogicalKeyboardKey.tab);
    await _press(tester, LogicalKeyboardKey.enter);
    expect(_menu, findsOne);
    await _press(tester, LogicalKeyboardKey.arrowDown);
    await _press(tester, LogicalKeyboardKey.enter);
    expect(picks, [2]);
    // The focus is back on the field.
    await _press(tester, LogicalKeyboardKey.space);
    expect(_menu, findsOne);
    await _press(tester, LogicalKeyboardKey.escape);
    expect(_menu, findsNothing);
    expect(picks, [2]);
  });

  testWidgets('a screen reader hears the field, its value and each choice', (
    tester,
  ) async {
    final handle = tester.ensureSemantics();
    await _pump(tester, const _Form(value: 1));
    expect(
      tester.getSemantics(_field),
      isSemantics(
        label: 'Pool\nItem 1',
        isButton: true,
        isEnabled: true,
        hasTapAction: true,
        hasExpandedState: true,
        isExpanded: false,
      ),
    );
    await _open(tester);
    for (final i in [0, 1]) {
      expect(
        tester.getSemantics(_row('Item $i')),
        isSemantics(
          label: 'Item $i',
          hasTapAction: true,
          hasCheckedState: true,
          isChecked: i == 1,
          isInMutuallyExclusiveGroup: true,
        ),
      );
    }
    handle.dispose();
  });

  testWidgets('a long label is cut in the field and whole in the list', (
    tester,
  ) async {
    await _pump(
      tester,
      _Form(value: 0, label: (i) => '$i: ${'a long name ' * 8}'),
    );
    final short = tester.getSize(_field).height;
    await _open(tester);
    expect(
      tester.getSize(_row('0: ${'a long name ' * 8}')).height, // whole
      greaterThan(2 * FontSizes.body),
    );
    await _pump(tester, const _Form(value: 0));
    expect(tester.getSize(_field).height, short);
  });

  testWidgets('in a dialog on a small phone with large text', (tester) async {
    await _pump(
      tester,
      Builder(
        builder: (context) => TextButton(
          onPressed: () => showDialog<void>(
            context: context,
            builder: (_) => const AlertDialog(
              title: Text('New volume'),
              content: _Form(count: 12, value: 11),
            ),
          ),
          child: const Text('New'),
        ),
      ),
      size: _phone,
      textScale: 2,
    );
    await tester.tap(find.text('New'));
    await tester.pumpAndSettle();
    final field = tester.getRect(_field);
    await _open(tester);
    final menu = tester.getRect(_menu);
    expect(menu.overlaps(field), isFalse);
    expect((Offset.zero & _phone).expandToInclude(menu), Offset.zero & _phone);
    expect(_row('Item 11').hitTestable(), findsOne);
    // Back closes the list, not the dialog.
    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    expect(_menu, findsNothing);
    expect(find.text('New volume'), findsOne);
  });

  testWidgets('the list goes when its field does', (tester) async {
    await _pump(tester, const _Form());
    await _open(tester);
    await _pump(tester, const SizedBox());
    await tester.pumpAndSettle();
    expect(_menu, findsNothing);
  });
}

const _gap = Offset(0, Space.xs);
