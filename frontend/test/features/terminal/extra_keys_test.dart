import 'dart:ui' show Tristate;

import 'package:incusui/features/shell_layout/widgets/sidebar.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:incusui/features/terminal/providers/open_shells.dart';
import 'package:incusui/router.dart';
import 'package:material_ui/material_ui.dart';
import 'package:xterm_plus/xterm_plus.dart';

import '../../support/fake_events.dart';
import '../../support/fake_hub.dart';
import '../../support/fake_shells.dart';
import '../../support/harness.dart';

const _web = '/hosts/h-a/instances/web1';
const _question = 'Close the shell?';

/// A phone on its side: one below 840 px, and one that isn't.
const _landscape = Size(800, 360);
const _wideLandscape = Size(915, 412);

const _labels = [
  'Esc', 'Tab', 'Ctrl', 'Alt', '←', '↑', '↓', '→', '|', '~', '/', '-', //
];

FakeHub _hub() => signedInHub()
  ..reply('POST', '/api/v1/auth/reauth', const FakeReply(204))
  ..reply(
    'GET',
    '/api/v1$_web',
    FakeReply(200, instanceDetail(instance('h-a', 'alpha', 'web1'))),
  )
  ..reply(
    'GET',
    '/api/v1/hosts/h-a/instances/db1',
    FakeReply(
      200,
      instanceDetail(instance('h-a', 'alpha', 'db1', status: 'Stopped')),
    ),
  )
  ..reply('GET', '/api/v1$_web/snapshots', const FakeReply(200, <Object>[]));

Finder _key(String value) => find.byKey(ValueKey(value));

ProviderContainer _container(WidgetTester tester) =>
    ProviderScope.containerOf(tester.element(find.byType(MaterialApp)));

GoRouter _router(WidgetTester tester) =>
    _container(tester).read(routerProvider);

String _at(WidgetTester tester) =>
    _router(tester).routerDelegate.currentConfiguration.uri.toString();

/// The page at [path], as a link or a reload opens it.
Future<void> _openPage(
  WidgetTester tester, {
  required FakeShells shells,
  FakeEvents? events,
  List<bool>? screen,
  Size size = narrow,
  String path = '$_web?tab=terminal',
}) async {
  await pumpApp(
    tester,
    hub: _hub(),
    shells: shells,
    events: events,
    screen: screen,
    size: size,
  );
  _router(tester).go(path);
  await tester.pumpAndSettle();
}

Finder get _view => find.byType(TerminalView, skipOffstage: false);

Terminal _terminal(WidgetTester tester) =>
    tester.widget<TerminalView>(_view).terminal;

double _fontSize(WidgetTester tester) =>
    tester.state<TerminalViewState>(_view).textSizeNoti.value;

/// Whether what is typed goes to the terminal.
bool _focused() => FocusManager.instance.primaryFocus?.debugLabel == 'terminal';

Future<void> _tap(WidgetTester tester, Finder what) async {
  await tester.tap(what);
  await tester.pumpAndSettle();
}

/// Taps an extra key, with nothing else close in time.
Future<void> _press(WidgetTester tester, String label) async {
  await tester.ensureVisible(_key('key:$label'));
  await tester.tap(_key('key:$label'));
  await tester.pump(const Duration(seconds: 1));
}

Future<void> _doubleTap(WidgetTester tester, String label) async {
  await tester.tap(_key('key:$label'));
  await tester.pump(const Duration(milliseconds: 100));
  await tester.tap(_key('key:$label'));
  await tester.pump(const Duration(seconds: 1));
}

/// As the phone's keyboard does: the two spaces are xterm's own.
Future<void> _type(WidgetTester tester, String text) async {
  tester.testTextInput.updateEditingValue(
    TextEditingValue(
      text: '  $text',
      selection: TextSelection.collapsed(offset: text.length + 2),
    ),
  );
  await tester.pump();
}

/// Ends the shell, so that no question is left for the next test.
Future<void> _end(WidgetTester tester, FakeShells shells) async {
  await shells.last.exit(0);
  await tester.pumpAndSettle();
}

/// Two fingers on the terminal, from [from] to [to] pixels apart.
Future<void> _pinch(WidgetTester tester, double from, double to) async {
  final center = tester.getCenter(_view);
  Offset at(double apart) => Offset(0, apart / 2);
  final one = await tester.startGesture(center - at(from), pointer: 7);
  final two = await tester.startGesture(center + at(from), pointer: 8);
  for (var i = 1; i <= 20; i++) {
    final apart = from + (to - from) * i / 20;
    await one.moveTo(center - at(apart));
    await two.moveTo(center + at(apart));
    await tester.pump();
  }
  await one.up();
  await two.up();
  await tester.pumpAndSettle();
}

void main() {
  testWidgets('has_every_key', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    for (final label in _labels) {
      final key = _key('key:$label');
      expect(find.descendant(of: key, matching: find.text(label)), findsOne);
      expect(tester.getSize(key).height, greaterThanOrEqualTo(44));
      expect(tester.getSize(key).width, greaterThanOrEqualTo(44));
    }
    // One is cut in half at the edge, so that it is seen to scroll.
    expect(
      _labels.where((label) {
        final key = tester.getRect(_key('key:$label'));
        return key.left < narrow.width - 10 && key.right > narrow.width + 10;
      }),
      hasLength(1),
    );
    for (final label in ['Esc', 'Tab', '|', '~', '/', '-']) {
      await _press(tester, label);
    }
    expect(shells.last.typed, '\x1b\t|~/-');
    await _end(tester, shells);
  });

  testWidgets('ctrl_then_c_sends_etx', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    await _press(tester, 'Ctrl');
    // A real keyboard.
    await tester.sendKeyEvent(LogicalKeyboardKey.keyC);
    expect(shells.last.typed, '\x03');
    await _type(tester, 'c');
    expect(shells.last.typed, '\x03c');
    await _end(tester, shells);
  });

  testWidgets('ctrl_works_for_text_input', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    await _press(tester, 'Ctrl');
    await _type(tester, 'c');
    expect(shells.last.typed, '\x03');
    await _type(tester, 'c');
    expect(shells.last.typed, '\x03c');
    // One that is no key to xterm, only text.
    await _press(tester, 'Ctrl');
    await _type(tester, 'c[');
    expect(shells.last.typed, '\x03c\x1b');
    await _type(tester, '[');
    expect(shells.last.typed, '\x03c\x1b[');
    await _end(tester, shells);
  });

  testWidgets('double_tap_locks', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    Tristate toggled() =>
        tester.getSemantics(_key('key:Ctrl')).flagsCollection.isToggled;
    expect(toggled(), Tristate.isFalse);
    await _doubleTap(tester, 'Ctrl');
    expect(toggled(), Tristate.isTrue);
    await _type(tester, 'a');
    await _type(tester, 'b');
    expect(shells.last.typed, '\x01\x02');
    expect(toggled(), Tristate.isTrue);
    // One more tap frees it.
    await _press(tester, 'Ctrl');
    expect(toggled(), Tristate.isFalse);
    await _type(tester, 'c');
    expect(shells.last.typed, '\x01\x02c');

    // Two slow taps: on, and off again.
    await _press(tester, 'Ctrl');
    expect(toggled(), Tristate.isTrue);
    await _press(tester, 'Ctrl');
    expect(toggled(), Tristate.isFalse);
    await _end(tester, shells);
  });

  testWidgets('alt_then_b', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    await _press(tester, 'Alt');
    await _type(tester, 'b');
    expect(shells.last.typed, '\x1bb');
    await _type(tester, 'b');
    expect(shells.last.typed, '\x1bbb');
    // The case of the letter is kept.
    await _press(tester, 'Alt');
    await _type(tester, 'bB');
    expect(shells.last.typed, '\x1bbb\x1bB');
    await _end(tester, shells);
  });

  testWidgets('a_paste_is_not_a_key', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    await _press(tester, 'Ctrl');
    _terminal(tester).paste('c');
    expect(shells.last.typed, 'c');
    await _end(tester, shells);
  });

  testWidgets('a_new_shell_starts_without_ctrl', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    await _doubleTap(tester, 'Ctrl');
    await _end(tester, shells);
    await _tap(tester, find.text('Reconnect'));
    await _type(tester, 'c');
    expect(shells.last.typed, 'c');
    await _end(tester, shells);
  });

  testWidgets('arrows_follow_the_application_mode', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    await _press(tester, '↑');
    expect(shells.last.typed, '\x1b[A');
    shells.last.print('\x1b[?1h');
    await tester.pumpAndSettle();
    for (final arrow in ['↑', '↓', '→', '←']) {
      await _press(tester, arrow);
    }
    expect(shells.last.typed, '\x1b[A\x1bOA\x1bOB\x1bOC\x1bOD');
    // And take Ctrl like any key.
    shells.last.frames.clear();
    await _press(tester, 'Ctrl');
    await _press(tester, '→');
    expect(shells.last.typed, '\x1b[1;5C');
    await _end(tester, shells);
  });

  testWidgets('row_scrolls_to_the_bottom_like_typing', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    shells.last.print([for (var i = 0; i < 200; i++) '$i\r\n'].join());
    await tester.pumpAndSettle();
    final position = tester
        .state<ScrollableState>(
          find.descendant(of: _view, matching: find.byType(Scrollable)),
        )
        .position;
    for (final label in ['↑', 'Esc', '/']) {
      await tester.drag(_view, const Offset(0, 200));
      await tester.pumpAndSettle();
      final read = position.pixels;
      expect(read, lessThan(position.maxScrollExtent));
      // Not a key by itself.
      await _press(tester, 'Ctrl');
      await _press(tester, 'Ctrl');
      expect(position.pixels, read);
      await _press(tester, label);
      expect(position.pixels, position.maxScrollExtent, reason: label);
    }
    await _end(tester, shells);
  });

  testWidgets('row_keeps_the_focus', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    expect(_focused(), isTrue);
    expect(tester.testTextInput.isVisible, isTrue);
    for (final label in _labels) {
      await _press(tester, label);
      expect(_focused(), isTrue, reason: label);
      expect(tester.testTextInput.isVisible, isTrue, reason: label);
    }
    await _end(tester, shells);
  });

  testWidgets('held_arrow_repeats', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    final finger = await tester.startGesture(tester.getCenter(_key('key:↑')));
    await tester.pump(const Duration(milliseconds: 600));
    for (var i = 0; i < 10; i++) {
      await tester.pump(const Duration(milliseconds: 50));
    }
    int ups() => '\x1b[A'.allMatches(shells.last.typed).length;
    expect(ups(), greaterThan(8));
    await finger.up();
    final sent = ups();
    await tester.pump(const Duration(seconds: 1));
    expect(ups(), sent);

    // The system takes the finger away, as for its Home gesture.
    final other = await tester.startGesture(tester.getCenter(_key('key:↑')));
    await tester.pump(const Duration(seconds: 1));
    await other.cancel();
    final before = ups();
    expect(before, greaterThan(sent));
    await tester.pump(const Duration(seconds: 1));
    expect(ups(), before);
    await _end(tester, shells);
  });

  testWidgets('a_long_press_without_a_finger_sends_one', (tester) async {
    final semantics = tester.ensureSemantics();
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    // As a screen reader does it.
    tester.semantics.longPress(find.semantics.byLabel('Up'));
    await tester.pump(const Duration(seconds: 10));
    expect(shells.last.typed, '\x1b[A');
    await _end(tester, shells);
    semantics.dispose();
  });

  testWidgets('row_is_hidden_on_wide_until_asked', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells, size: wide);
    expect(_key('key:Esc'), findsNothing);
    await _tap(tester, find.byTooltip('Show extra keys'));
    expect(_focused(), isTrue);
    await _press(tester, 'Esc');
    expect(shells.last.typed, '\x1b');
    await _tap(tester, find.byTooltip('Hide extra keys'));
    expect(_key('key:Esc'), findsNothing);
    await _end(tester, shells);
  }, variant: TargetPlatformVariant.only(TargetPlatform.linux));

  testWidgets('row_is_there_on_a_wide_android_device', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells, size: wide);
    expect(_key('key:Esc'), findsOneWidget);
    expect(find.byTooltip('Hide extra keys'), findsNothing);
    await _end(tester, shells);
  });

  for (final (name, path, sub) in [
    ('web1', '$_web?tab=terminal', 'Shell'),
    ('alpha', '/hosts/h-a?tab=shell', 'Shell on the host itself'),
  ]) {
    testWidgets('phone_terminal_is_full_screen ($name)', (tester) async {
      final shells = FakeShells();
      await _openPage(tester, shells: shells, path: path);
      if (name == 'alpha') await _tap(tester, find.text('Open shell'));
      expect(shells.all, hasLength(1));
      expect(find.byType(NavigationBar), findsNothing);
      expect(find.byType(TabBar), findsNothing);
      expect(_key('back'), findsNothing);
      expect(find.text(name), findsOneWidget);
      expect(find.text(sub), findsOneWidget);
      // All the height, but for the slim bar and the keys.
      expect(
        tester.getSize(_view).height,
        greaterThan(narrow.height - 40 - 46 - 1),
      );
      expect(tester.getSize(_view).width, narrow.width);
      // The other tabs are as before.
      await _tap(tester, _key('terminal-back'));
      expect(find.byType(NavigationBar), findsOneWidget);
      expect(find.byType(TabBar), findsOneWidget);
      await _end(tester, shells);
    });

    testWidgets('back_arrow_keeps_the_shell ($name)', (tester) async {
      final shells = FakeShells();
      await _openPage(tester, shells: shells, path: path);
      if (name == 'alpha') await _tap(tester, find.text('Open shell'));
      final first = '${path.split('?').first}?tab=overview';
      for (final back in <Future<void> Function()>[
        () => _tap(tester, _key('terminal-back')),
        () async {
          await tester.binding.handlePopRoute(); // Android's Back
          await tester.pumpAndSettle();
        },
      ]) {
        await back();
        expect(_at(tester), first);
        expect(find.text(_question), findsNothing);
        expect(shells.last.closed, isFalse);
        _router(tester).go(path);
        await tester.pumpAndSettle();
        expect(shells.all, hasLength(1));
      }
      // From the first tab it leaves the page, so it asks.
      await _tap(tester, _key('terminal-back'));
      await tester.binding.handlePopRoute();
      await tester.pumpAndSettle();
      expect(find.text(_question), findsOneWidget);
      await _tap(tester, find.text('Cancel'));
      expect(shells.last.closed, isFalse);
      expect(_container(tester).read(openShellsProvider), 1);
      await _end(tester, shells);
    });
  }

  testWidgets('the_slim_bars_menu_switches_to_the_console', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    await _tap(tester, _key('shell-kind'));
    await _tap(tester, find.text('Console'));
    expect(find.text(_question), findsOneWidget);
    await _tap(tester, _key('confirm'));
    expect(shells.last.uri.queryParameters['kind'], 'console');
    expect(
      find.text('Console. In an OCI container, Ctrl-C stops the app.'),
      findsOneWidget,
    );
    await _tap(tester, _key('shell-kind'));
    await _tap(tester, find.text('Shell'));
    expect(find.text('Close the console?'), findsOneWidget);
    expect(find.text('What runs in the instance goes on.'), findsOneWidget);
    await _tap(tester, find.text('Cancel'));
    await _end(tester, shells);
  });

  testWidgets('the_page_can_be_left_without_a_terminal', (tester) async {
    final shells = FakeShells();
    // Stopped, offline, and unknown.
    for (final (path, text) in [
      ('/hosts/h-a/instances/db1?tab=terminal', 'Start the instance to'),
      ('/hosts/h-b?tab=shell', 'The host is offline.'),
      ('/hosts/h-zz?tab=shell', 'This host no longer exists.'),
    ]) {
      await _openPage(tester, shells: shells, path: path);
      expect(find.textContaining(text), findsOneWidget);
      expect(
        find.byWidgetPredicate(
          (w) =>
              w.key == const ValueKey('terminal-back') ||
              w is Text && w.data == 'Back to hosts',
        ),
        findsOneWidget,
      );
    }
    expect(shells.all, isEmpty);
  });

  testWidgets('the_status_covers_no_output', (tester) async {
    final shells = FakeShells()..autoOpen = false;
    await _openPage(tester, shells: shells);
    final full = tester.getSize(_view);
    expect(find.text('Connecting…'), findsOneWidget);
    shells.last.opened();
    await tester.pumpAndSettle();
    // Opening it doesn't change the size.
    expect(tester.getSize(_view), full);
    expect(shells.last.resizes, isEmpty);
    await _end(tester, shells);
    // What it said last stays in sight above the bar.
    expect(
      tester.getRect(_view).bottom,
      lessThanOrEqualTo(tester.getRect(find.text('Reconnect')).top),
    );
    // The next one has the whole height again, and is told so.
    shells.autoOpen = true;
    await _tap(tester, find.text('Reconnect'));
    expect(tester.getSize(_view), full);
    expect(shells.last.resizes.last.last, _terminal(tester).viewHeight);
    await _end(tester, shells);
  });

  testWidgets('pinch_changes_the_size_within_limits', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    expect(_fontSize(tester), 14);
    final rows = _terminal(tester).viewHeight;
    await _pinch(tester, 100, 150);
    expect(_fontSize(tester), inInclusiveRange(17, 21));
    expect(_terminal(tester).viewHeight, lessThan(rows));
    expect(shells.last.resizes.last.last, _terminal(tester).viewHeight);
    await _pinch(tester, 60, 500);
    expect(_fontSize(tester), 24);
    await _pinch(tester, 500, 60);
    expect(_fontSize(tester), 8);
    await _pinch(tester, 100, 150);
    final chosen = _fontSize(tester);
    expect(chosen, greaterThan(8));

    // One finger still scrolls, and two that rest change nothing.
    shells.last.print([for (var i = 0; i < 200; i++) '$i\r\n'].join());
    await tester.pumpAndSettle();
    final position = tester
        .state<ScrollableState>(
          find.descendant(of: _view, matching: find.byType(Scrollable)),
        )
        .position;
    expect(position.pixels, position.maxScrollExtent);
    await tester.drag(_view, const Offset(0, 100));
    await tester.pumpAndSettle();
    expect(position.pixels, lessThan(position.maxScrollExtent));
    await _pinch(tester, 100, 106);
    expect(_fontSize(tester), chosen);
    await _end(tester, shells);

    // Kept for the next terminal, until the app closes.
    _router(tester).go('/hosts/h-a?tab=shell');
    await tester.pumpAndSettle();
    expect(_fontSize(tester), chosen);
  });

  testWidgets('screen_stays_on_only_while_connected', (tester) async {
    final shells = FakeShells()..autoOpen = false;
    final screen = <bool>[];
    await _openPage(tester, shells: shells, screen: screen);
    expect(screen, isEmpty); // still connecting
    shells.last.opened();
    await tester.pumpAndSettle();
    expect(screen, [true]);

    // Behind another tab, and back.
    await _tap(tester, _key('terminal-back'));
    expect(screen, [true, false]);
    _router(tester).go('$_web?tab=terminal');
    await tester.pumpAndSettle();
    expect(screen, [true, false, true]);

    // A browser forgets it with its page out of sight.
    for (final state in [
      AppLifecycleState.inactive,
      AppLifecycleState.hidden,
      AppLifecycleState.inactive,
      AppLifecycleState.resumed,
    ]) {
      tester.binding.handleAppLifecycleStateChanged(state);
    }
    await tester.pumpAndSettle();
    expect(screen, [true, false, true, true]);

    await _end(tester, shells);
    expect(screen.last, isFalse);

    // Left while open.
    shells.autoOpen = true;
    await _tap(tester, find.text('Reconnect'));
    expect(screen.last, isTrue);
    await _tap(tester, _key('terminal-back'));
    _router(tester).go('$_web?tab=terminal');
    await tester.pumpAndSettle();
    expect(screen.last, isTrue);
    _router(tester).go('/instances');
    await tester.pumpAndSettle();
    await _tap(tester, _key('confirm'));
    expect(screen.last, isFalse);
  });

  for (final (name, path) in [
    ('web1', '$_web?tab=terminal'),
    ('alpha', '/hosts/h-a?tab=shell'),
  ]) {
    testWidgets('crossing_840_px_keeps_the_shell ($name)', (tester) async {
      final shells = FakeShells();
      await _openPage(
        tester,
        shells: shells,
        size: const Size(839, 900),
        path: path,
      );
      if (name == 'alpha') await _tap(tester, find.text('Open shell'));
      final terminal = _terminal(tester);
      var output = '';
      for (final (width, slim) in [
        (839.0, true),
        (840.0, false),
        (839.0, true),
      ]) {
        tester.view.physicalSize = Size(width, 900);
        await tester.pumpAndSettle();
        expect(tester.takeException(), isNull);
        expect(_key('terminal-back'), slim ? findsOneWidget : findsNothing);
        expect(_key('back'), slim ? findsNothing : findsOneWidget);
        expect(find.byType(Sidebar), slim ? findsNothing : findsOneWidget);
        expect(_terminal(tester), same(terminal));
        shells.last.print('at $width ');
        await tester.pumpAndSettle();
        output += 'at $width ';
        expect(terminal.mainBuffer.getText().trim(), output.trim());
      }
      expect(shells.all, hasLength(1));
      expect(shells.last.closed, isFalse);
      await _type(tester, 'x');
      expect(shells.last.typed, 'x');
      await _end(tester, shells);
    });
  }

  for (final size in [_landscape, _wideLandscape]) {
    testWidgets('landscape_fits (${size.width.round()})', (tester) async {
      final shells = FakeShells();
      await _openPage(tester, shells: shells);
      shells.last.print('still here');
      final terminal = _terminal(tester);
      tester.view.physicalSize = size;
      tester.view.viewInsets = const FakeViewPadding(bottom: 200);
      await tester.pumpAndSettle();
      expect(tester.takeException(), isNull);
      expect(find.byType(NavigationBar), findsNothing);
      expect(find.byType(Sidebar), findsNothing);
      expect(
        tester.getRect(_key('key:Esc')).bottom,
        lessThanOrEqualTo(size.height - 200),
      );
      expect(terminal.viewHeight, greaterThanOrEqualTo(3));
      // The same shell, with its output.
      expect(_terminal(tester), same(terminal));
      expect(terminal.mainBuffer.getText(), contains('still here'));
      expect(shells.all, hasLength(1));
      expect(shells.last.closed, isFalse);

      // An error with a long reason fits as well.
      await shells.last.error('internal', 'It went wrong, and why: ' * 12);
      await tester.pumpAndSettle();
      expect(tester.takeException(), isNull);
      expect(find.textContaining('It went wrong'), findsOneWidget);

      tester.view.physicalSize = narrow;
      tester.view.resetViewInsets();
      await tester.pumpAndSettle();
      expect(tester.takeException(), isNull);
      expect(_terminal(tester), same(terminal));
    });
  }
}
