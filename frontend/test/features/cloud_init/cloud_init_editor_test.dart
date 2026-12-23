import 'package:flutter/gestures.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/core/theme.dart';
import 'package:incusui/features/cloud_init/data/cloud_target.dart';
import 'package:incusui/features/cloud_init/widgets/cloud_init_editor.dart';
import 'package:material_ui/material_ui.dart';

const wide = 1080.0;
const phone = 375.0;

const otherForm = 'Set in another way in the YAML.';

Finder field(String key) => find.byKey(ValueKey(key));

/// The editor in a page that keeps the text, as the create form does.
class EditorPage extends StatefulWidget {
  const EditorPage(this.text, {super.key, this.error, this.target});

  final String text;
  final String? error;
  final CloudTarget? target;

  @override
  State<EditorPage> createState() => EditorPageState();
}

class EditorPageState extends State<EditorPage> {
  late String text = widget.text;

  void load(String other) => setState(() => text = other);

  @override
  Widget build(BuildContext context) => ProviderScope(
    child: MaterialApp(
      theme: buildTheme(Brightness.light),
      home: Scaffold(
        body: SingleChildScrollView(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              CloudInitEditor(
                text: text,
                error: widget.error,
                target: widget.target,
                onChanged: (changed) => setState(() => text = changed),
              ),
              FilledButton(
                key: const ValueKey('after-editor'),
                onPressed: () {},
                child: const Text('After'),
              ),
            ],
          ),
        ),
      ),
    ),
  );
}

void resize(WidgetTester tester, double width) =>
    tester.view.physicalSize = Size(width, 900);

Future<EditorPageState> open(
  WidgetTester tester,
  String text, {
  double width = wide,
  String? error,
  CloudTarget? target,
}) async {
  resize(tester, width);
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);
  await tester.pumpWidget(EditorPage(text, error: error, target: target));
  return tester.state(find.byType(EditorPage));
}

/// Also behind the other tab.
EditableText input(WidgetTester tester, String key) =>
    tester.widget<EditableText>(
      find.descendant(
        of: find.byKey(ValueKey(key), skipOffstage: false),
        matching: find.byType(EditableText, skipOffstage: false),
        skipOffstage: false,
      ),
    );

TextEditingController typing(WidgetTester tester, String key) =>
    input(tester, key).controller;

String shown(WidgetTester tester, String key) => typing(tester, key).text;

String yaml(WidgetTester tester) => shown(tester, 'ci-yaml');

/// Whether the field takes typing.
bool isOpen(WidgetTester tester, String key) =>
    tester
        .widget<TextField>(
          find.descendant(
            of: field(key),
            matching: find.byType(TextField),
            matchRoot: true,
          ),
        )
        .enabled ??
    true;

bool hasFocus(WidgetTester tester, String key) =>
    input(tester, key).focusNode.hasFocus;

Future<void> type(WidgetTester tester, String key, String text) async {
  await tester.enterText(field(key), text);
  await tester.pump();
}

Future<void> tap(WidgetTester tester, String key) async {
  await tester.tap(field(key));
  await tester.pumpAndSettle();
}

/// Longer than the time in which changes count as one for undo.
const pause = Duration(seconds: 1);

/// Ctrl + Z where the focus is.
Future<void> undo(WidgetTester tester) async {
  await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
  await tester.sendKeyEvent(LogicalKeyboardKey.keyZ);
  await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
  await tester.pump(pause);
}

/// Put the cursor of [key] at [offset].
Future<void> cursorAt(WidgetTester tester, String key, int offset) async {
  await tester.showKeyboard(field(key));
  typing(tester, key).selection = TextSelection.collapsed(offset: offset);
  await tester.pump();
}

/// One key press, as the keyboard sends it: at the cursor, or in place of what
/// is being composed.
Future<void> press(
  WidgetTester tester,
  String key,
  String letters, {
  bool composing = false,
}) async {
  final before = typing(tester, key).value;
  final range = before.composing.isValid ? before.composing : before.selection;
  final end = range.start + letters.length;
  final after = TextEditingValue(
    text:
        '${range.textBefore(before.text)}$letters'
        '${range.textAfter(before.text)}',
    selection: TextSelection.collapsed(offset: end),
    composing: composing
        ? TextRange(start: range.start, end: end)
        : TextRange.empty,
  );
  tester.testTextInput.log.clear();
  tester.testTextInput.updateEditingValue(after);
  await tester.pump();
  expect(typing(tester, key).value, after);
  // Nor is the keyboard told of another text or cursor.
  expect(
    tester.testTextInput.log.where((c) => c.method.contains('EditingState')),
    isEmpty,
  );
}

void main() {
  testWidgets('a_field_shows_in_the_yaml_at_once', (tester) async {
    final page = await open(tester, '#cloud-config\n# mine\ntimezone: UTC\n');
    await type(tester, 'ci-user', 'harumi');
    const user =
        '#cloud-config\n# mine\ntimezone: UTC\nuser:\n  name: harumi\n';
    expect(yaml(tester), user);
    expect(page.text, user);

    await tap(tester, 'ci-packages-add');
    expect(yaml(tester), user);
    await type(tester, 'ci-packages.0', 'git');
    await tap(tester, 'ci-packages-add');
    await type(tester, 'ci-packages.1', 'htop');
    await tap(tester, 'ci-keys-add');
    await type(tester, 'ci-keys.0', 'ssh-ed25519 AAAA me');
    const all =
        '${user}packages:\n  - git\n  - htop\n'
        'ssh_authorized_keys:\n  - ssh-ed25519 AAAA me\n';
    expect(yaml(tester), all);
    expect(page.text, all);

    await tap(tester, 'ci-packages.0.remove');
    expect(page.text, all.replaceFirst('  - git\n', ''));
    expect(shown(tester, 'ci-packages.0'), 'htop');
    expect(field('ci-packages.1'), findsNothing);
  });

  testWidgets('yaml_shows_in_the_fields_at_once', (tester) async {
    final page = await open(tester, '#cloud-config\n');
    expect(shown(tester, 'ci-user'), '');
    const text = '''
#cloud-config
user: {name: harumi}
packages: [git, htop]
ssh_authorized_keys:
  - ssh-ed25519 AAAA me
''';
    // Pasted over everything.
    await type(tester, 'ci-yaml', text);
    expect(page.text, text);
    expect(yaml(tester), text);
    expect(shown(tester, 'ci-user'), 'harumi');
    expect(shown(tester, 'ci-packages.0'), 'git');
    expect(shown(tester, 'ci-packages.1'), 'htop');
    expect(shown(tester, 'ci-keys.0'), 'ssh-ed25519 AAAA me');

    await type(tester, 'ci-yaml', '#cloud-config\npackages: [htop]\n');
    expect(shown(tester, 'ci-user'), '');
    expect(shown(tester, 'ci-packages.0'), 'htop');
    expect(field('ci-packages.1'), findsNothing);
    expect(field('ci-keys.0'), findsNothing);
  });

  testWidgets('half_typed_yaml_locks_the_fields_and_keeps_them', (
    tester,
  ) async {
    const text = '#cloud-config\nuser:\n  name: harumi\npackages: [git]\n';
    final page = await open(tester, text);
    const half = '${text}timezone';
    await type(tester, 'ci-yaml', half);
    expect(page.text, half);
    expect(find.text('Line 5: this is not valid YAML.'), findsOneWidget);
    for (final (key, value) in [
      ('ci-user', 'harumi'),
      ('ci-packages.0', 'git'),
    ]) {
      expect(shown(tester, key), value);
      expect(isOpen(tester, key), isFalse);
    }
    final remove = tester.widget<IconButton>(field('ci-packages.0.remove'));
    expect(remove.onPressed, isNull);
    await tap(tester, 'ci-packages-add');
    await tap(tester, 'ci-packages.0.remove');
    expect(shown(tester, 'ci-packages.0'), 'git');
    expect(field('ci-packages.1'), findsNothing);
    expect(yaml(tester), half);

    await type(tester, 'ci-yaml', '$half: UTC');
    expect(find.textContaining('Line 5'), findsNothing);
    expect(isOpen(tester, 'ci-user'), isTrue);
    expect(shown(tester, 'ci-user'), 'harumi');
    expect(shown(tester, 'ci-packages.0'), 'git');
  });

  testWidgets('a_text_that_was_never_readable_shows_no_fields', (tester) async {
    await open(tester, '#!/bin/sh\necho hi\n');
    expect(find.text('This is a script. Edit it as YAML.'), findsOneWidget);
    expect(field('ci-user'), findsNothing);
    await type(tester, 'ci-yaml', '#cloud-config\nuser: {name: harumi}\n');
    expect(shown(tester, 'ci-user'), 'harumi');
  });

  testWidgets('the_cursor_stays_while_typing_yaml', (tester) async {
    final page = await open(tester, '#cloud-config\n');
    await cursorAt(tester, 'ci-yaml', '#cloud-config\n'.length);
    for (final letter in 'packages: [git, htop]\nuser: {}'.split('')) {
      await press(tester, 'ci-yaml', letter);
    }
    expect(page.text, '#cloud-config\npackages: [git, htop]\nuser: {}');

    // In the middle, too, with the fields following.
    await cursorAt(tester, 'ci-yaml', yaml(tester).indexOf(']'));
    for (final letter in ', curl, vim, a, b, c, d, e, f, g'.split('')) {
      await press(tester, 'ci-yaml', letter);
    }
    expect(
      page.text,
      '#cloud-config\npackages: [git, htop, curl, vim, a, b, c, d, e, f, g]\n'
      'user: {}',
    );
    expect(shown(tester, 'ci-packages.10'), 'g');
  });

  testWidgets('composed_text_is_left_alone_on_both_sides', (tester) async {
    final page = await open(tester, '#cloud-config\n# \nuser: {name: a}\n');
    await cursorAt(tester, 'ci-yaml', '#cloud-config\n# '.length);
    for (final letters in ['n', 'に', 'にh', 'にほ', 'にほn', 'にほん']) {
      await press(tester, 'ci-yaml', letters, composing: true);
    }
    await press(tester, 'ci-yaml', '日本');
    expect(page.text, '#cloud-config\n# 日本\nuser: {name: a}\n');

    await cursorAt(tester, 'ci-user', 1);
    for (final letters in ['ก', 'กำ', 'กำล', 'กำลั', 'กำลัง']) {
      await press(tester, 'ci-user', letters, composing: true);
    }
    await press(tester, 'ci-user', 'กำลัง');
    expect(page.text, '#cloud-config\n# 日本\nuser: {name: aกำลัง}\n');
  });

  testWidgets('the_cursor_stays_while_typing_in_a_field', (tester) async {
    final page = await open(tester, '#cloud-config\npackages: [gt, htop]\n');
    await cursorAt(tester, 'ci-packages.0', 1);
    await press(tester, 'ci-packages.0', 'i');
    // A space at the end isn't part of the name, but isn't taken away either.
    await cursorAt(tester, 'ci-packages.0', 3);
    await press(tester, 'ci-packages.0', ' ');
    expect(page.text, '#cloud-config\npackages: [git, htop]\n');
    await press(tester, 'ci-packages.0', 'x');
    expect(page.text, '#cloud-config\npackages: [git x, htop]\n');
  });

  testWidgets('a_field_moves_the_cursor_in_the_yaml_along', (tester) async {
    await open(tester, '#cloud-config\nuser:\n  name: a\ntimezone: UTC\n');
    for (final place in ['user:', 'UTC']) {
      await cursorAt(tester, 'ci-yaml', yaml(tester).indexOf(place));
      await type(tester, 'ci-user', '${shown(tester, 'ci-user')}bc');
      final at = typing(tester, 'ci-yaml').selection.extentOffset;
      expect(yaml(tester).substring(at), startsWith(place));
    }
    // A selection keeps both of its ends.
    final text = yaml(tester);
    typing(tester, 'ci-yaml').selection = TextSelection(
      baseOffset: text.indexOf('user:'),
      extentOffset: text.indexOf(': UTC'),
    );
    await type(tester, 'ci-user', 'a');
    expect(
      typing(tester, 'ci-yaml').selection.textInside(yaml(tester)),
      'user:\n  name: a\ntimezone',
    );
  });

  testWidgets('clearing_a_field_removes_its_key', (tester) async {
    final page = await open(tester, '''
#cloud-config
user:
  name: harumi
timezone: UTC
packages:
  - git
''');
    await type(tester, 'ci-user', '');
    expect(page.text, '#cloud-config\ntimezone: UTC\npackages:\n  - git\n');
    await type(tester, 'ci-packages.0', ' ');
    expect(page.text, '#cloud-config\ntimezone: UTC\n');
    // The row stays, to type something else.
    await type(tester, 'ci-packages.0', 'vim');
    expect(page.text, '#cloud-config\ntimezone: UTC\npackages:\n  - vim\n');
  });

  group('typed again after it was emptied', () {
    const text = '''
#cloud-config
# who logs in
user:
  # not root
  name: ab # me
# tools
packages:
  - git # dotfiles
  - htop # look
  - vim # edit
timezone: UTC
''';

    /// Empties [key] with backspace and types [letters].
    Future<void> retype(WidgetTester tester, String key, String letters) async {
      await cursorAt(tester, key, shown(tester, key).length);
      for (final end in [
        for (var i = shown(tester, key).length; i > 0; i--) i,
      ]) {
        await type(tester, key, shown(tester, key).substring(0, end - 1));
      }
      for (final letter in letters.split('')) {
        await press(tester, key, letter);
      }
    }

    testWidgets('a_text_keeps_its_place_and_comments', (tester) async {
      final page = await open(tester, text);
      await retype(tester, 'ci-user', 'xy');
      expect(page.text, text.replaceFirst('ab', 'xy'));
      // And once more.
      await retype(tester, 'ci-user', 'z');
      expect(page.text, text.replaceFirst('ab', 'z'));
    });

    testWidgets('a_row_keeps_its_place_and_comments', (tester) async {
      final page = await open(tester, text);
      for (final (i, name) in ['git', 'htop', 'vim'].indexed) {
        await retype(tester, 'ci-packages.$i', 'xy');
        expect(page.text, text.replaceFirst(' $name ', ' xy '));
        await retype(tester, 'ci-packages.$i', name);
        expect(page.text, text);
      }
    });

    testWidgets('the_only_row_keeps_its_key', (tester) async {
      const only = '#cloud-config\npackages:\n  - git # dotfiles\nruncmd: []\n';
      final page = await open(tester, only);
      await retype(tester, 'ci-packages.0', 'xy');
      expect(page.text, only.replaceFirst('git', 'xy'));
    });

    testWidgets('not_when_something_else_was_edited_since', (tester) async {
      final page = await open(tester, text);
      await type(tester, 'ci-user', '');
      final without = page.text;
      await type(tester, 'ci-yaml', without.replaceFirst('UTC', 'Asia/Tokyo'));
      await type(tester, 'ci-user', 'xy');
      expect(
        page.text,
        '${without.replaceFirst('UTC', 'Asia/Tokyo')}user:\n  name: xy\n',
      );

      // Nor for another field, which would bring the first one back.
      await type(tester, 'ci-yaml', text);
      await type(tester, 'ci-packages.0', '');
      await type(tester, 'ci-packages.1', '');
      await type(tester, 'ci-packages.0', 'xy');
      expect(shown(tester, 'ci-packages.1'), '');
      expect(page.text, isNot(contains('htop')));
      expect(page.text, isNot(contains('git')));
      expect(page.text, contains('- xy\n  - vim # edit\n'));
    });

    const three = '#cloud-config\npackages:\n  - git\n  - htop\n  - vim\n';
    const two = '#cloud-config\npackages:\n  - git\n  - vim\n';
    const first = '#cloud-config\npackages:\n  - x\n  - git\n  - vim\n';

    testWidgets('not_when_the_yaml_was_changed_and_changed_back', (
      tester,
    ) async {
      final page = await open(tester, three);
      await type(tester, 'ci-packages.1', '');
      await cursorAt(tester, 'ci-yaml', 0);
      await tester.pump(pause);
      await type(tester, 'ci-yaml', '#cloud-config\n');
      await tester.pump(pause);
      await undo(tester);
      expect(page.text, two);
      // The blank row is the first one now.
      expect(shown(tester, 'ci-packages.0'), '');
      await type(tester, 'ci-packages.0', 'x');
      expect(page.text, first);
    });

    testWidgets('not_when_another_text_was_loaded_in_between', (tester) async {
      final page = await open(tester, three);
      await type(tester, 'ci-packages.1', '');
      for (final text in ['#cloud-config\n', two]) {
        page.load(text);
        await tester.pump();
      }
      await type(tester, 'ci-packages.0', 'x');
      expect(page.text, first);
    });
  });

  testWidgets('blank_rows_stay_and_are_not_written', (tester) async {
    final page = await open(tester, '#cloud-config\npackages: [git, htop]\n');
    await tap(tester, 'ci-packages-add');
    await type(tester, 'ci-packages.0', '');
    expect(page.text, '#cloud-config\npackages: [htop]\n');
    expect(shown(tester, 'ci-packages.1'), 'htop');
    await type(tester, 'ci-packages.2', 'vim');
    expect(page.text, '#cloud-config\npackages: [htop, vim]\n');
    await type(tester, 'ci-packages.0', 'curl');
    expect(page.text, '#cloud-config\npackages: [curl, htop, vim]\n');

    // In place of all of its text, a letter at a time.
    await type(tester, 'ci-packages.0', '');
    await type(tester, 'ci-packages.0', 'v');
    expect(page.text, '#cloud-config\npackages: [v, htop, vim]\n');
    expect(input(tester, 'ci-packages.0').focusNode.hasFocus, isTrue);

    // A row that is only a dash in the YAML can be filled from its field.
    await type(tester, 'ci-yaml', '#cloud-config\npackages:\n  - git\n  -\n');
    expect(shown(tester, 'ci-packages.1'), '');
    await type(tester, 'ci-packages.0', 'vim');
    expect(page.text, '#cloud-config\npackages:\n  - vim\n  -\n');
    await type(tester, 'ci-packages.1', 'htop');
    expect(page.text, '#cloud-config\npackages:\n  - vim\n  - htop\n');
  });

  testWidgets('of_two_equal_rows_the_right_one_changes', (tester) async {
    const text = '''
#cloud-config
packages:
  # for work
  - git # one
  # for home
  - git # two
  # to watch
  - htop
''';
    final page = await open(tester, text);
    await type(tester, 'ci-packages.1', 'gitk');
    expect(page.text, text.replaceFirst('git # two', 'gitk # two'));
    await type(tester, 'ci-packages.1', 'git');
    expect(page.text, text);
    await type(tester, 'ci-packages.0', 'gitk');
    expect(page.text, text.replaceFirst('git # one', 'gitk # one'));

    for (final (row, gone) in [
      ('ci-packages.0', '  - git # one\n'),
      ('ci-packages.1', '  - git # two\n'),
    ]) {
      await type(tester, 'ci-yaml', text);
      await tap(tester, '$row.remove');
      expect(page.text, text.replaceFirst(gone, ''));
      expect(shown(tester, 'ci-packages.0'), 'git');
      expect(shown(tester, 'ci-packages.1'), 'htop');
    }

    // Emptied, and typed in again.
    await type(tester, 'ci-yaml', text);
    await type(tester, 'ci-packages.1', '');
    expect(page.text, text.replaceFirst('  - git # two\n', ''));
    await type(tester, 'ci-packages.1', 'vim');
    expect(page.text, text.replaceFirst('git # two', 'vim # two'));
  });

  testWidgets('add_puts_the_cursor_in_the_new_row', (tester) async {
    await open(tester, '#cloud-config\npackages: [git]\n');
    await tap(tester, 'ci-packages-add');
    expect(hasFocus(tester, 'ci-packages.1'), isTrue);
    await tap(tester, 'ci-packages-add');
    expect(hasFocus(tester, 'ci-packages.2'), isTrue);
    // Not again when the rows come back.
    await tester.showKeyboard(field('ci-yaml'));
    await type(tester, 'ci-yaml', '#cloud-config\npackages: [7]\n');
    await type(tester, 'ci-yaml', '#cloud-config\npackages: [7zip]\n');
    expect(hasFocus(tester, 'ci-yaml'), isTrue);
  });

  testWidgets('removing_a_row_above_keeps_the_cursor', (tester) async {
    final page = await open(tester, '#cloud-config\npackages: [git, htop]\n');
    await cursorAt(tester, 'ci-packages.1', 2);
    await tap(tester, 'ci-packages.0.remove');
    expect(shown(tester, 'ci-packages.0'), 'htop');
    expect(hasFocus(tester, 'ci-packages.0'), isTrue);
    expect(typing(tester, 'ci-packages.0').selection.extentOffset, 2);
    // The keyboard still types there.
    await press(tester, 'ci-packages.0', 'x');
    expect(page.text, '#cloud-config\npackages: [htxop]\n');
  });

  testWidgets('a_mouse_click_on_a_button_of_the_rows_keeps_the_focus', (
    tester,
  ) async {
    Future<void> click(String key) async {
      await tester.tap(field(key), kind: PointerDeviceKind.mouse);
      await tester.pumpAndSettle();
    }

    await open(tester, '#cloud-config\npackages: [git, htop, vim]\n');
    await cursorAt(tester, 'ci-packages.1', 2);
    await click('ci-packages.0.remove');
    expect(shown(tester, 'ci-packages.0'), 'htop');
    expect(hasFocus(tester, 'ci-packages.0'), isTrue);
    expect(typing(tester, 'ci-packages.0').selection.extentOffset, 2);
    await click('ci-packages-add');
    expect(hasFocus(tester, 'ci-packages.2'), isTrue);

    // With its row the focus goes, not back to a field from before.
    await click('ci-packages.2.remove');
    for (final key in ['ci-user', 'ci-packages.0', 'ci-packages.1']) {
      expect(hasFocus(tester, key), isFalse);
    }
  }, variant: TargetPlatformVariant.only(TargetPlatform.linux));

  testWidgets('a_name_that_starts_as_a_number_keeps_the_rows', (tester) async {
    await open(tester, '#cloud-config\npackages:\n  - git\n  -');
    await tap(tester, 'ci-packages-add');
    await type(tester, 'ci-yaml', '#cloud-config\npackages:\n  - git\n  - 7');
    expect(find.text(otherForm), findsOneWidget);
    expect(field('ci-packages.0'), findsNothing);
    await type(tester, 'ci-yaml', '#cloud-config\npackages:\n  - git\n  - 7z');
    expect(find.text(otherForm), findsNothing);
    expect(shown(tester, 'ci-packages.0'), 'git');
    expect(shown(tester, 'ci-packages.1'), '7z');
    expect(shown(tester, 'ci-packages.2'), '');
  });

  testWidgets('pasted_lines_become_rows', (tester) async {
    final page = await open(tester, '#cloud-config\n');
    await tap(tester, 'ci-keys-add');
    await type(tester, 'ci-keys.0', 'ssh-rsa AAAA a\n\nssh-rsa BBBB b\r\n');
    expect(
      page.text,
      '#cloud-config\nssh_authorized_keys:\n'
      '  - ssh-rsa AAAA a\n  - ssh-rsa BBBB b\n',
    );
    expect(shown(tester, 'ci-keys.0'), 'ssh-rsa AAAA a');
    expect(shown(tester, 'ci-keys.1'), 'ssh-rsa BBBB b');
    expect(field('ci-keys.2'), findsNothing);
  });

  testWidgets('an_unusual_form_locks_one_field', (tester) async {
    final page = await open(tester, '''
#cloud-config
user: harumi
packages:
  - git
''');
    expect(find.text(otherForm), findsOneWidget);
    expect(isOpen(tester, 'ci-user'), isFalse);
    expect(shown(tester, 'ci-user'), '');
    await type(tester, 'ci-packages.0', 'vim');
    expect(page.text, '#cloud-config\nuser: harumi\npackages:\n  - vim\n');

    await type(tester, 'ci-yaml', '''
#cloud-config
user: {name: harumi}
packages: [git, [htop, 3.4]]
''');
    expect(find.text(otherForm), findsOneWidget);
    expect(isOpen(tester, 'ci-user'), isTrue);
    expect(shown(tester, 'ci-user'), 'harumi');
    expect(field('ci-packages.0'), findsNothing);
    expect(field('ci-packages-add'), findsNothing);
  });

  testWidgets('an_alias_is_shown_and_not_changed', (tester) async {
    const text = '''
#cloud-config
packages: &all [git, htop]
more: *all
''';
    final page = await open(tester, text);
    Future<void> refused(Future<void> Function() change) async {
      await change();
      expect(find.textContaining('alias'), findsAtLeastNWidgets(1));
      expect(page.text, text);
      expect(yaml(tester), text);
      expect(shown(tester, 'ci-user'), '');
      expect(shown(tester, 'ci-packages.0'), 'git');
      expect(shown(tester, 'ci-packages.1'), 'htop');
      expect(field('ci-packages.2'), findsNothing);
    }

    expect(find.textContaining('alias'), findsNothing);
    await refused(() => type(tester, 'ci-user', 'harumi'));
    await refused(() => type(tester, 'ci-packages.0', ''));
    await refused(() => type(tester, 'ci-packages.1', 'vim'));
    // The cursor is where it was, to go on.
    expect(input(tester, 'ci-packages.1').focusNode.hasFocus, isTrue);
    expect(typing(tester, 'ci-packages.1').selection.isValid, isTrue);
    await refused(() => tap(tester, 'ci-packages.0.remove'));
    await type(tester, 'ci-yaml', '#cloud-config\npackages: [git]\n');
    expect(find.textContaining('alias'), findsNothing);
  });

  testWidgets('other_settings_are_named', (tester) async {
    await open(tester, '''
#cloud-config
apt: {}
user: {name: harumi}
packages: [git]
mounts: []
''');
    const two = '2 more settings are in the YAML: apt, mounts';
    expect(find.text(two), findsOneWidget);
    await type(tester, 'ci-yaml', '#cloud-config\napt: {}\n');
    expect(find.text('1 more setting is in the YAML: apt'), findsOneWidget);
    await type(tester, 'ci-yaml', '#cloud-config\npackages: [git]\n');
    expect(find.textContaining('in the YAML'), findsNothing);
  });

  testWidgets('tabs_on_a_phone_share_the_text', (tester) async {
    final page = await open(tester, '#cloud-config\n', width: phone);
    expect(field('ci-yaml'), findsNothing);
    await type(tester, 'ci-user', 'harumi');
    await tap(tester, 'ci-tab-yaml');
    expect(field('ci-user'), findsNothing);
    expect(yaml(tester), '#cloud-config\nuser:\n  name: harumi\n');

    // Half-typed, and a look at the other tab.
    const half = '#cloud-config\nuser:\n  name: harumi\npackages: [git';
    await type(tester, 'ci-yaml', half);
    await tap(tester, 'ci-tab-fields');
    expect(find.textContaining('this is not valid YAML.'), findsOneWidget);
    expect(shown(tester, 'ci-user'), 'harumi');
    await tap(tester, 'ci-tab-yaml');
    expect(yaml(tester), half);
    await type(tester, 'ci-yaml', '$half]');
    await tap(tester, 'ci-tab-fields');
    expect(shown(tester, 'ci-packages.0'), 'git');
    expect(page.text, '$half]');
  });

  testWidgets('turning_the_phone_keeps_the_cursor', (tester) async {
    await open(tester, '#cloud-config\n', width: 800);
    expect(field('ci-tab-yaml'), findsNothing);
    await cursorAt(tester, 'ci-yaml', 5);
    resize(tester, phone);
    await tester.pumpAndSettle();
    expect(field('ci-yaml'), findsOneWidget);
    expect(input(tester, 'ci-yaml').focusNode.hasFocus, isTrue);
    expect(typing(tester, 'ci-yaml').selection.extentOffset, 5);
    resize(tester, 800);
    await tester.pumpAndSettle();
    expect(input(tester, 'ci-yaml').focusNode.hasFocus, isTrue);
  });

  testWidgets('undo_in_the_yaml_reaches_the_fields', (tester) async {
    final page = await open(tester, '#cloud-config\npackages: [git]\n');
    await cursorAt(tester, 'ci-yaml', 3);
    await tester.pump(pause);
    await type(tester, 'ci-yaml', '#cloud-config\npackages: [vim]\n');
    await tester.pump(pause);
    await type(tester, 'ci-user', 'harumi');
    await tester.pump(pause);
    await tester.showKeyboard(field('ci-yaml'));
    await tester.pump(pause);

    await undo(tester);
    expect(page.text, '#cloud-config\npackages: [vim]\n');
    expect(shown(tester, 'ci-user'), '');
    await undo(tester);
    expect(page.text, '#cloud-config\npackages: [git]\n');
    expect(shown(tester, 'ci-packages.0'), 'git');
  });

  testWidgets('tab_puts_in_two_spaces', (tester) async {
    final page = await open(tester, '#cloud-config\nuser:\nname: a\n');
    await cursorAt(tester, 'ci-yaml', '#cloud-config\nuser:\n'.length);
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.pump();
    expect(page.text, '#cloud-config\nuser:\n  name: a\n');
    expect(shown(tester, 'ci-user'), 'a');
    final box = input(tester, 'ci-yaml');
    expect(box.focusNode.hasFocus, isTrue);
    expect(box.controller.selection.extentOffset, page.text.indexOf('name'));
    expect(box.autocorrect, isFalse);
    expect(box.style.fontFamily, 'JetBrainsMono');

    // The way out for the keyboard.
    await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
    await tester.pump();
    expect(input(tester, 'ci-yaml').focusNode.hasFocus, isFalse);
    expect(page.text, '#cloud-config\nuser:\n  name: a\n');
  });

  testWidgets('tab_indents_the_selected_lines', (tester) async {
    final page = await open(tester, '#cloud-config\nuser:\nname: a\n\nb: c\n');
    final text = page.text;
    Future<void> select(int base, int extent) async {
      await tester.showKeyboard(field('ci-yaml'));
      typing(tester, 'ci-yaml').selection = TextSelection(
        baseOffset: base,
        extentOffset: extent,
      );
      await tester.pump();
      await tester.sendKeyEvent(LogicalKeyboardKey.tab);
      await tester.pump();
    }

    String selected() =>
        typing(tester, 'ci-yaml').selection.textInside(yaml(tester));

    // From inside one line to inside another; a blank line stays blank.
    await select(text.indexOf('me: a'), text.indexOf(': c'));
    const both = '#cloud-config\nuser:\n  name: a\n\n  b: c\n';
    expect(page.text, both);
    expect(selected(), 'me: a\n\n  b');
    expect(hasFocus(tester, 'ci-yaml'), isTrue);

    // Whole lines, selected upwards: not the one that it only starts.
    await select(both.indexOf('\n  b') + 1, both.indexOf('  name'));
    expect(page.text, both.replaceFirst('  name', '    name'));
    expect(selected(), '    name: a\n\n');
    final selection = typing(tester, 'ci-yaml').selection;
    expect(selection.baseOffset, greaterThan(selection.extentOffset));
  });

  testWidgets('tab_leaves_blank_lines_with_crlf_blank', (tester) async {
    const text = '#cloud-config\r\na: 1\r\n\r\nb: 2\r\n';
    final page = await open(tester, text);
    await tester.showKeyboard(field('ci-yaml'));
    typing(tester, 'ci-yaml').selection = TextSelection(
      baseOffset: text.indexOf('a'),
      extentOffset: text.length,
    );
    await tester.pump();
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.pump();
    expect(page.text, '#cloud-config\r\n  a: 1\r\n\r\n  b: 2\r\n');
  });

  testWidgets('a_text_from_outside_replaces_both_sides', (tester) async {
    final page = await open(tester, '#cloud-config\nuser: {name: harumi}\n');
    page.load('#cloud-config\npackages: [git]\n');
    await tester.pump();
    expect(yaml(tester), '#cloud-config\npackages: [git]\n');
    expect(shown(tester, 'ci-user'), '');
    expect(shown(tester, 'ci-packages.0'), 'git');
    // Nothing of the text before it stays.
    page.load('#!/bin/sh\n');
    await tester.pump();
    expect(field('ci-packages.0'), findsNothing);
  });

  testWidgets('an_error_shows_on_both_tabs', (tester) async {
    await open(tester, '#cloud-config\n', width: phone, error: 'Too long.');
    expect(find.text('Too long.'), findsOneWidget);
    await tap(tester, 'ci-tab-yaml');
    expect(find.text('Too long.'), findsOneWidget);
    // It is the only one, also when the text can't be read.
    await type(tester, 'ci-yaml', 'half');
    for (final tab in ['ci-tab-yaml', 'ci-tab-fields']) {
      await tap(tester, tab);
      expect(find.text('Too long.'), findsOneWidget);
      expect(find.textContaining('Line 1'), findsNothing);
    }
  });

  testWidgets('tab_through_form_leaves_yaml_unchanged', (tester) async {
    final page = await open(tester, '#cloud-config\n');
    await type(tester, 'ci-user', 'harumi');
    const expected = '#cloud-config\nuser:\n  name: harumi\n';
    expect(page.text, expected);

    // Tabbing through the form must reach the button after the editor without
    // modifying the YAML text.
    var reached = false;
    for (var i = 0; i < 15; i++) {
      await tester.sendKeyEvent(LogicalKeyboardKey.tab);
      await tester.pump();
      expect(page.text, expected, reason: 'after tab ${i + 1}');
      final afterFocus = Focus.of(tester.element(find.text('After')))
          .hasPrimaryFocus;
      if (afterFocus) {
        reached = true;
        break;
      }
    }
    expect(reached, isTrue);

    // Clicking into YAML enables Tab indentation; Escape lets Tab leave again.
    await cursorAt(tester, 'ci-yaml', '#cloud-config\nuser:\n'.length);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pump();
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.pump();
    expect(hasFocus(tester, 'ci-yaml'), isFalse);
    expect(page.text, expected);
  });

  testWidgets('refused_edit_shows_a_snack_bar', (tester) async {
    await open(tester, '#cloud-config\na: &x [1]\nb: *x\n');
    await type(tester, 'ci-user', 'harumi');
    await tester.pump();
    expect(find.byType(SnackBar), findsOneWidget);
    expect(
      find.descendant(
        of: find.byType(SnackBar),
        matching: find.textContaining('alias'),
      ),
      findsOneWidget,
    );
  });

  testWidgets('fixing_unknown_key_with_yaml_packages_keeps_focus', (
    tester,
  ) async {
    final page = await open(
      tester,
      '#cloud-config\npakages: [[git, "1"], htpo]\n',
      target: (os: 'Debian', release: 'trixie', version: '13', arch: 'x86_64'),
    );
    await tester.showKeyboard(field('ci-yaml'));
    await tester.pump();
    await type(
      tester,
      'ci-yaml',
      '#cloud-config\npackages: [[git, "1"], htpo]\n',
    );
    expect(hasFocus(tester, 'ci-yaml'), isTrue);
    expect(page.text, '#cloud-config\npackages: [[git, "1"], htpo]\n');
  });

  testWidgets('redo_and_undo_handle_tab_and_field_edits', (tester) async {
    Future<void> redo(WidgetTester tester) async {
      await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
      await tester.sendKeyEvent(LogicalKeyboardKey.keyY);
      await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
      await tester.pump(pause);
    }

    final page = await open(tester, '#cloud-config\nuser:\nname: a\n');
    await cursorAt(tester, 'ci-yaml', '#cloud-config\nuser:\n'.length);
    await type(tester, 'ci-yaml', '#cloud-config\nuser:\nname: b\n');
    await tester.pump(pause);
    await cursorAt(tester, 'ci-yaml', '#cloud-config\nuser:\n'.length);
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.pump(pause);
    expect(page.text, '#cloud-config\nuser:\n  name: b\n');

    await type(tester, 'ci-user', 'harumi');
    await tester.pump(pause);
    expect(page.text, '#cloud-config\nuser:\n  name: harumi\n');

    await tester.showKeyboard(field('ci-yaml'));
    await tester.pump();
    await undo(tester);
    expect(page.text, '#cloud-config\nuser:\n  name: b\n');
    await undo(tester);
    expect(page.text, '#cloud-config\nuser:\nname: b\n');
    await undo(tester);
    expect(page.text, '#cloud-config\nuser:\nname: a\n');
    await redo(tester);
    expect(page.text, '#cloud-config\nuser:\nname: b\n');
    await redo(tester);
    expect(page.text, '#cloud-config\nuser:\n  name: b\n');
    await redo(tester);
    expect(page.text, '#cloud-config\nuser:\n  name: harumi\n');
  });

  testWidgets('external_load_after_refused_edit_does_not_throw', (
    tester,
  ) async {
    final page = await open(tester, '#cloud-config\na: &x [1]\nb: *x\n');
    await type(tester, 'ci-user', 'harumi');
    await tester.pump();
    expect(find.byType(SnackBar), findsOneWidget);
    page.load('#cloud-config\npackages: [git]\n');
    await tester.pumpAndSettle();
    expect(tester.takeException(), isNull);
    expect(find.textContaining('alias'), findsNothing);
  });
}
