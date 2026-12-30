import 'dart:async';

import 'package:flutter/gestures.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:incusui/core/api.dart';
import 'package:incusui/core/hub_socket.dart';
import 'package:incusui/core/session.dart';
import 'package:incusui/features/auth/widgets/login_page.dart';
import 'package:incusui/features/terminal/data/browser_paste.dart';
import 'package:incusui/features/terminal/data/shell_target.dart';
import 'package:incusui/features/terminal/providers/open_shells.dart';
import 'package:incusui/features/terminal/providers/screen_awake.dart';
import 'package:incusui/features/terminal/widgets/terminal_pane.dart';
import 'package:incusui/router.dart';
import 'package:material_ui/material_ui.dart';
import 'package:xterm_plus/xterm_plus.dart';

import '../../support/fake_events.dart';
import '../../support/fake_hub.dart';
import '../../support/fake_shells.dart';
import '../../support/harness.dart';

const _web = '/api/v1/hosts/h-a/instances/web1';
const _db = '/api/v1/hosts/h-a/instances/db1';
const _question = 'Close the shell?';

final _web1 = instance('h-a', 'alpha', 'web1');
final _db1 = instance('h-a', 'alpha', 'db1', status: 'Stopped', kind: 'vm');

FakeHub _hub() => signedInHub()
  ..reply('GET', _web, FakeReply(200, instanceDetail(_web1)))
  ..reply('GET', _db, FakeReply(200, instanceDetail(_db1)))
  ..reply('GET', '$_web/snapshots', const FakeReply(200, <Object>[]));

Finder _key(String value) => find.byKey(ValueKey(value));

/// The page of [name] at `?tab=[tab]`.
Future<void> _openPage(
  WidgetTester tester, {
  required FakeShells shells,
  FakeHub? hub,
  FakeEvents? events,
  Size size = wide,
  String name = 'web1',
  String tab = 'terminal',
  List<bool>? unload,
}) async {
  await pumpApp(
    tester,
    hub: hub ?? _hub(),
    shells: shells,
    events: events,
    size: size,
    unload: unload,
  );
  _router(tester).go('/hosts/h-a/instances/$name?tab=$tab');
  await tester.pumpAndSettle();
}

ProviderContainer _container(WidgetTester tester) =>
    ProviderScope.containerOf(tester.element(find.byType(MaterialApp)));

GoRouter _router(WidgetTester tester) =>
    _container(tester).read(routerProvider);

Terminal _terminal(WidgetTester tester) => tester
    .widget<TerminalView>(find.byType(TerminalView, skipOffstage: false))
    .terminal;

String _screen(WidgetTester tester) =>
    _terminal(tester).mainBuffer.getText().trimRight();

/// How many shells are connected.
int _open(WidgetTester tester) => _container(tester).read(openShellsProvider);

Future<void> _tab(WidgetTester tester, String label) async {
  await tester.tap(find.widgetWithText(Tab, label));
  await tester.pumpAndSettle();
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

/// Whether what is typed goes to the terminal.
bool _focused() => FocusManager.instance.primaryFocus?.debugLabel == 'terminal';

/// Whether the button [key] has the focus.
bool _on(String key) {
  final context = FocusManager.instance.primaryFocus?.context;
  var found = false;
  context?.visitAncestorElements((element) {
    found = element.widget.key == ValueKey(key);
    return !found;
  });
  return found;
}

/// Long enough after the last key for the next one to be meant.
Future<void> _pause(WidgetTester tester) =>
    tester.pump(const Duration(seconds: 1));

const _linux = TargetPlatformVariant({TargetPlatform.linux});

/// What the device's clipboard says to a read. What is written to it goes to
/// [copied].
void _clipboard(
  WidgetTester tester,
  String Function() read, {
  List<String>? copied,
}) {
  final messenger = tester.binding.defaultBinaryMessenger;
  Future<Object?> answer(MethodCall call) async {
    switch (call.method) {
      case 'Clipboard.setData':
        final data = call.arguments as Map<Object?, Object?>;
        copied?.add(data['text']! as String);
      case 'Clipboard.getData':
        return {'text': read()};
      case 'Clipboard.hasStrings':
        return {'value': true};
    }
    return null;
  }

  messenger.setMockMethodCallHandler(SystemChannels.platform, answer);
  addTearDown(
    () => messenger.setMockMethodCallHandler(SystemChannels.platform, null),
  );
}

Future<void> _ctrlShiftC(WidgetTester tester) async {
  await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
  await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
  await tester.sendKeyEvent(LogicalKeyboardKey.keyC);
  await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
  await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
  await tester.pumpAndSettle();
}

/// Selects the start of the first line, without holding the mouse still first.
Future<void> _drag(WidgetTester tester) async {
  final from =
      tester.getTopLeft(find.byType(TerminalView)) + const Offset(10, 16);
  final mouse = await tester.startGesture(from, kind: PointerDeviceKind.mouse);
  for (var i = 0; i < 5; i++) {
    await mouse.moveBy(const Offset(20, 0));
  }
  await mouse.up();
  await mouse.removePointer();
  await tester.pump();
}

Future<void> _ctrlV(WidgetTester tester) async {
  await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
  await tester.sendKeyEvent(LogicalKeyboardKey.keyV);
  await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
  await tester.pumpAndSettle();
}

/// Ends the shell, so that no question is left for the next test.
Future<void> _end(WidgetTester tester, FakeShells shells) async {
  await shells.last.exit(0);
  await tester.pumpAndSettle();
}

void main() {
  testWidgets('typing_goes_to_the_shell', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    expect(shells.all, hasLength(1));
    final terminal = _terminal(tester);
    expect(
      shells.last.uri.toString(),
      'wss://hub.test$_web/shell?kind=exec&force=false'
      '&cols=${terminal.viewWidth}&rows=${terminal.viewHeight}',
    );
    expect(_open(tester), 1);

    shells.last.print('root@web1:~# ');
    await tester.pumpAndSettle();
    expect(_screen(tester), 'root@web1:~#');

    // It has the focus once it is open.
    await _type(tester, 'ls');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(shells.last.typed, 'ls\r');
    await _end(tester, shells);
  });

  testWidgets('looks_as_specified', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    final view = tester.widget<TerminalView>(find.byType(TerminalView));
    expect(view.textStyle.fontFamily, 'JetBrainsMono');
    expect(view.textStyle.fontSize, 14);
    expect(view.keyboardType, TextInputType.visiblePassword);
    expect(view.enableSuggestions, isFalse);
    // The tests' platform is Android.
    expect(view.deleteDetection, isTrue);
    expect(view.terminal.maxLines, 5000);
    await _end(tester, shells);
  });

  testWidgets('layout_change_resizes', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    expect(shells.last.resizes, isEmpty);
    tester.view.physicalSize = const Size(1300, 700);
    await tester.pumpAndSettle();
    final terminal = _terminal(tester);
    expect(shells.last.resizes.last, [terminal.viewWidth, terminal.viewHeight]);

    // To the phone's layout: another frame around it, the same shell.
    tester.view.physicalSize = narrow;
    await tester.pumpAndSettle();
    expect(tester.takeException(), isNull);
    expect(shells.all, hasLength(1));
    expect(_terminal(tester), same(terminal));
    expect(shells.last.resizes.last, [terminal.viewWidth, terminal.viewHeight]);
    await _end(tester, shells);
  });

  testWidgets('exit_code_and_reconnect', (tester) async {
    final shells = FakeShells()..autoOpen = false;
    await _openPage(tester, shells: shells);
    expect(find.text('Connecting…'), findsOneWidget);
    expect(find.text('Reconnect'), findsNothing);
    shells.last.opened();
    await tester.pumpAndSettle();
    expect(find.text('Connecting…'), findsNothing);
    expect(find.text('Reconnect'), findsNothing);

    await shells.last.exit(3);
    await tester.pumpAndSettle();
    expect(find.text('Shell ended (code 3)'), findsOneWidget);
    // Nobody is there to type to.
    await _type(tester, 'x');
    expect(shells.last.typed, '');

    shells.autoOpen = true;
    await tester.tap(find.text('Reconnect'));
    await tester.pumpAndSettle();
    expect(shells.all, hasLength(2));
    expect(find.textContaining('Shell ended'), findsNothing);

    await shells.last.exit(null);
    await tester.pumpAndSettle();
    expect(find.text('Shell ended'), findsOneWidget);

    await tester.tap(find.text('Reconnect'));
    await tester.pumpAndSettle();
    await shells.last.drop();
    await tester.pumpAndSettle();
    expect(find.text('Connection lost'), findsOneWidget);
    expect(find.text('Reconnect'), findsOneWidget);
  });

  testWidgets('reconnect_keeps_the_output', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    shells.last.print('one\r\ntwo\r\n# ');
    // Cut off inside a full-screen program, and inside an escape sequence.
    shells.last.print('\x1b[?1049h\x1b[?1h\x1b[?2004h\x1b[31mvim\x1b[1');
    await tester.pumpAndSettle();
    expect(_terminal(tester).isUsingAltBuffer, isTrue);
    await shells.last.drop();
    await tester.pumpAndSettle();
    await tester.tap(find.text('Reconnect'));
    await tester.pumpAndSettle();
    shells.last.print('three');
    await tester.pumpAndSettle();
    final terminal = _terminal(tester);
    expect(_screen(tester), 'one\ntwo\n#\n── New shell ──\nthree');
    expect(terminal.isUsingAltBuffer, isFalse);
    expect(terminal.cursorKeysMode, isFalse);
    expect(terminal.bracketedPasteMode, isFalse);
    await _end(tester, shells);
  });

  testWidgets('only_a_shell_below_output_is_called_new', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    // The first one, and one after a shell that said nothing.
    expect(_screen(tester), '');
    await shells.last.drop();
    await tester.pumpAndSettle();
    await tester.tap(find.text('Reconnect'));
    await tester.pumpAndSettle();
    expect(_screen(tester), '');
    await _end(tester, shells);

    // What runs in the instance goes on, so its console isn't new.
    await tester.tap(find.text('Console'));
    await tester.pumpAndSettle();
    shells.last.print('login:');
    await tester.pumpAndSettle();
    await shells.last.drop();
    await tester.pumpAndSettle();
    await tester.tap(find.text('Reconnect'));
    await tester.pumpAndSettle();
    shells.last.print('again');
    await tester.pumpAndSettle();
    expect(_screen(tester), 'login:\nagain');
    await _end(tester, shells);
  });

  testWidgets('new_shell_line_after_a_full_screen', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    final rows = _terminal(tester).viewHeight;
    shells.last.print([for (var i = 0; i < rows; i++) 'line $i'].join('\r\n'));
    await tester.pumpAndSettle();
    await shells.last.drop();
    await tester.pumpAndSettle();
    await tester.tap(find.text('Reconnect'));
    await tester.pumpAndSettle();
    shells.last.print('# ');
    await tester.pumpAndSettle();
    expect(
      _screen(tester),
      endsWith('line ${rows - 2}\nline ${rows - 1}\n── New shell ──\n#'),
    );
    await _end(tester, shells);
  });

  testWidgets('no_agent_offers_the_console', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    // A VM's agent is only missed after the opening.
    await shells.last.error('agent_unavailable', 'The VM has no incus-agent.');
    await tester.pumpAndSettle();
    expect(find.text('The VM has no incus-agent.'), findsOneWidget);
    expect(find.text('Reconnect'), findsOneWidget);
    await tester.tap(find.text('Open the console'));
    await tester.pumpAndSettle();
    expect(shells.last.uri.queryParameters['kind'], 'console');
    expect(shells.last.uri.queryParameters['force'], 'false');
    expect(
      find.text(
        "This is the instance's own console. In an OCI container, "
        'Ctrl-C stops the app.',
      ),
      findsOneWidget,
    );
    await _end(tester, shells);
  });

  testWidgets('no_shell_offers_the_console', (tester) async {
    final shells = FakeShells()..autoOpen = false;
    await _openPage(tester, shells: shells, size: narrow);
    await shells.last.error('no_shell', 'There is no shell in it.');
    await tester.pumpAndSettle();
    expect(find.text('There is no shell in it.'), findsOneWidget);
    expect(find.text('Open the console'), findsOneWidget);
    expect(find.text('Take over'), findsNothing);
    expect(tester.takeException(), isNull);
  });

  testWidgets('busy_console_offers_take_over', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    await _end(tester, shells);
    shells.autoOpen = false;
    await tester.tap(find.text('Console'));
    await tester.pump();
    for (var i = 0; i < 2; i++) {
      await shells.last.error('console_busy', 'Someone has it open.');
      await tester.pumpAndSettle();
      expect(find.text('Someone has it open.'), findsOneWidget);
      expect(find.text('Open the console'), findsNothing);
      await tester.tap(find.text('Take over'));
      await tester.pump();
      expect(shells.last.uri.queryParameters['kind'], 'console');
      expect(shells.last.uri.queryParameters['force'], 'true');
    }
    shells.last.opened();
    await tester.pumpAndSettle();
    await shells.last.drop();
    await tester.pumpAndSettle();
    // Taking it over was meant once, not for good.
    await tester.tap(find.text('Reconnect'));
    await tester.pump();
    expect(shells.last.uri.queryParameters['force'], 'false');
    await shells.last.exit(null);
    await tester.pumpAndSettle();
  });

  testWidgets('switching_asks_while_one_is_open', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    await tester.tap(find.text('Console'));
    await tester.pumpAndSettle();
    expect(find.text(_question), findsOneWidget);
    expect(find.text('What runs in it is stopped.'), findsOneWidget);
    await tester.tap(find.text('Cancel'));
    await tester.pumpAndSettle();
    expect(shells.all, hasLength(1));
    expect(shells.last.closed, isFalse);

    await tester.tap(find.text('Console'));
    await tester.pumpAndSettle();
    await tester.tap(_key('confirm'));
    await tester.pumpAndSettle();
    expect(shells.all.first.closed, isTrue);
    expect(shells.all, hasLength(2));
    expect(_open(tester), 1);
    await _end(tester, shells);
  });

  testWidgets('stopped_instance_opens_nothing', (tester) async {
    final shells = FakeShells();
    final events = FakeEvents();
    await _openPage(tester, shells: shells, events: events, name: 'db1');
    expect(find.text('Start the instance to open a shell.'), findsOneWidget);
    expect(shells.all, isEmpty);

    // Started while another tab is shown: only opened on the way back.
    await _tab(tester, 'Snapshots');
    events.emit({
      'type': 'instance.updated',
      'instance': instance('h-a', 'alpha', 'db1', kind: 'vm'),
    });
    await tester.pumpAndSettle();
    expect(shells.all, isEmpty);
    await _tab(tester, 'Terminal');
    expect(shells.all, hasLength(1));

    // Stopped again: what it said stays.
    shells.last.print('Power down.');
    await _end(tester, shells);
    events.emit({
      'type': 'instance.updated',
      'instance': instance(
        'h-a',
        'alpha',
        'db1',
        kind: 'vm',
        status: 'Stopped',
      ),
    });
    await tester.pumpAndSettle();
    expect(_screen(tester), 'Power down.');
    expect(find.text('Shell ended (code 0)'), findsOneWidget);
  });

  testWidgets('offline_host_opens_nothing', (tester) async {
    final shells = FakeShells();
    final hub = _hub()
      ..reply(
        'GET',
        '/api/v1/hosts/h-b/instances/cache1',
        FakeReply.error(503, 'host_offline', 'the host is offline'),
      );
    await pumpApp(tester, hub: hub, shells: shells);
    _router(tester).go('/hosts/h-b/instances/cache1?tab=terminal');
    await tester.pumpAndSettle();
    expect(find.text('The host is offline.'), findsOneWidget);
    expect(shells.all, isEmpty);
  });

  testWidgets('other_tabs_keep_the_shell', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells, tab: 'overview');
    expect(shells.all, isEmpty);
    await _tab(tester, 'Terminal');
    expect(shells.all, hasLength(1));
    shells.last.print('one ');
    await _tab(tester, 'Snapshots');
    expect(find.byType(TerminalView), findsNothing);
    expect(find.text(_question), findsNothing);
    shells.last.print('two');
    await tester.pumpAndSettle();
    await _tab(tester, 'Terminal');
    expect(shells.all, hasLength(1));
    expect(shells.last.closed, isFalse);
    expect(shells.last.resizes, isEmpty);
    expect(_screen(tester), 'one two');
    await _end(tester, shells);
  });

  testWidgets('back_asks_with_an_open_shell', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells, size: narrow);
    // With the whole screen it only goes to the first tab.
    await tester.tap(_key('terminal-back'));
    await tester.pumpAndSettle();
    // Android's Back.
    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    expect(find.text(_question), findsOneWidget);
    // Back again: only the question goes.
    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    expect(find.text(_question), findsNothing);
    expect(find.widgetWithText(Tab, 'Terminal'), findsOneWidget);
    expect(shells.last.closed, isFalse);

    await tester.tap(_key('back'));
    await tester.pumpAndSettle();
    await tester.tap(_key('confirm'));
    await tester.pumpAndSettle();
    expect(_key('open:h-a/web1'), findsOneWidget);
    expect(shells.last.closed, isTrue);
    expect(_open(tester), 0);
  });

  testWidgets('menu_asks_with_an_open_shell', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    final hosts = sidebarPage('Hosts');
    // Asked every time, not just the first.
    for (var i = 0; i < 2; i++) {
      await tester.tap(hosts);
      await tester.pumpAndSettle();
      expect(find.text(_question), findsOneWidget);
      await tester.tap(find.text('Cancel'));
      await tester.pumpAndSettle();
      expect(find.byType(TerminalView), findsOneWidget);
    }
    // Two ways out at once, as with a browser's Back: one question.
    _router(tester).go('/instances');
    await tester.pumpAndSettle();
    _router(tester).go('/hosts');
    await tester.pumpAndSettle();
    expect(find.text(_question), findsOneWidget);
    await tester.tap(_key('confirm'));
    await tester.pumpAndSettle();
    expect(find.text('Add host'), findsOneWidget);
    expect(shells.last.closed, isTrue);
  });

  testWidgets('leaving_while_connecting_closes_the_socket', (tester) async {
    final shells = FakeShells()..autoOpen = false;
    final hub = _hub();
    await _openPage(tester, shells: shells, hub: hub);
    final probes = hub.sent('GET', '/api/v1/auth/me').length;
    await tester.tap(_key('back'));
    await tester.pumpAndSettle();
    expect(find.text(_question), findsNothing);
    expect(_key('open:h-a/web1'), findsOneWidget);
    expect(shells.last.closed, isTrue);
    expect(shells.last.resizes, isEmpty);
    expect(_open(tester), 0);
    expect(hub.sent('GET', '/api/v1/auth/me'), hasLength(probes));
  });

  testWidgets('switching_while_connecting_closes_the_socket', (tester) async {
    final shells = FakeShells()..autoOpen = false;
    await _openPage(tester, shells: shells);
    for (final (i, label) in ['Console', 'Shell', 'Console'].indexed) {
      await tester.tap(find.text(label));
      await tester.pumpAndSettle();
      expect(find.text(_question), findsNothing);
      expect(shells.all, hasLength(i + 2));
      // Only the newest is left.
      expect(shells.all.where((s) => !s.closed), [shells.last]);
    }
    expect(find.text('Connecting\u2026'), findsOneWidget);
    shells.last.opened();
    await tester.pumpAndSettle();
    expect(_open(tester), 1);
    await _end(tester, shells);
  });

  testWidgets('leaving_before_it_connects_opens_nothing', (tester) async {
    final gate = Completer<void>();
    final shells = FakeShells()..gate = gate.future;
    await _openPage(tester, shells: shells);
    await tester.tap(_key('back'));
    await tester.pumpAndSettle();
    gate.complete();
    await tester.pumpAndSettle();
    expect(shells.last.closed, isTrue);
    expect(shells.last.resizes, isEmpty);
    expect(_open(tester), 0);
  });

  testWidgets('returning_to_the_tab_gives_the_focus_back', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    expect(_focused(), isTrue);
    await _tab(tester, 'Snapshots');
    expect(_focused(), isFalse);
    await _tab(tester, 'Terminal');
    expect(_focused(), isTrue);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    expect(shells.last.typed, '\r');
    await _end(tester, shells);
  }, variant: TargetPlatformVariant.only(TargetPlatform.linux));

  testWidgets('returning_to_the_tab_leaves_the_phones_keyboard_down', (
    tester,
  ) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells, size: narrow);
    // Opening one does bring it up.
    expect(tester.testTextInput.isVisible, isTrue);
    await tester.tap(_key('terminal-back'));
    await tester.pumpAndSettle();
    await _tab(tester, 'Terminal');
    expect(_focused(), isFalse);
    expect(tester.testTextInput.isVisible, isFalse);
    await _end(tester, shells);
  });

  testWidgets('opening_behind_a_dialog_leaves_the_focus_there', (tester) async {
    final shells = FakeShells()..autoOpen = false;
    await _openPage(tester, shells: shells);
    await _tapDelete(tester);
    await tester.pump(const Duration(seconds: 1));
    expect(find.byType(AlertDialog), findsOneWidget);
    shells.last.opened();
    await tester.pumpAndSettle();
    expect(_open(tester), 1);
    expect(_focused(), isFalse);
    tester.testTextInput.enterText('web1');
    await tester.pump();
    expect(shells.last.typed, '');
    expect(
      find.descendant(
        of: find.byType(AlertDialog),
        matching: find.widgetWithText(TextField, 'web1'),
      ),
      findsOneWidget,
    );
    await _end(tester, shells);
  });

  testWidgets('opening_behind_another_tab_takes_no_focus', (tester) async {
    final shells = FakeShells()..autoOpen = false;
    await _openPage(tester, shells: shells);
    await _tab(tester, 'Snapshots');
    shells.last.opened();
    await tester.pumpAndSettle();
    expect(_focused(), isFalse);
    await _tab(tester, 'Terminal');
    expect(_focused(), isTrue);
    await _end(tester, shells);
  }, variant: TargetPlatformVariant.only(TargetPlatform.linux));

  testWidgets('no_question_once_the_shell_has_ended', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    await _end(tester, shells);
    await tester.tap(_key('back'));
    await tester.pumpAndSettle();
    expect(find.text(_question), findsNothing);
    expect(_key('open:h-a/web1'), findsOneWidget);
  });

  for (final asking in [false, true]) {
    testWidgets('expired_session_goes_to_sign_in_without_asking'
        '${asking ? ' (a question is open)' : ''}', (tester) async {
      final shells = FakeShells();
      await _openPage(tester, shells: shells);
      if (asking) {
        await tester.tap(_key('back'));
        await tester.pumpAndSettle();
        expect(find.text(_question), findsOneWidget);
      }
      _container(tester).read(unauthorizedProvider.notifier).report();
      await tester.pumpAndSettle();
      expect(find.text(_question), findsNothing);
      expect(find.byType(LoginPage), findsOneWidget);
      expect(shells.last.closed, isTrue);
      expect(_open(tester), 0);
    });
  }

  testWidgets('session_closed_by_the_hub_goes_to_sign_in', (tester) async {
    final shells = FakeShells();
    final hub = _hub();
    await _openPage(tester, shells: shells, hub: hub);
    hub.reply(
      'GET',
      '/api/v1/auth/me',
      FakeReply.error(401, 'unauthorized', 'not signed in'),
    );
    await shells.last.drop();
    await tester.pumpAndSettle();
    expect(find.byType(LoginPage), findsOneWidget);
  });

  testWidgets('huge_paste_is_refused', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    _terminal(tester).paste('é' * (128 * 1024) + 'x');
    await tester.pump();
    expect(shells.last.frames, isEmpty);
    expect(
      find.text('That is more than 256 KiB. Nothing was sent.'),
      findsOneWidget,
    );
    _terminal(tester).paste('é' * (128 * 1024));
    expect(shells.last.frames.map((f) => f.length), List.filled(4, 64 * 1024));
    await _end(tester, shells);
  });

  testWidgets('guard_decides_whether_it_opens', (tester) async {
    final shells = FakeShells();
    var allow = false;
    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          authModeProvider.overrideWithValue(AuthMode.cookie),
          webOriginProvider.overrideWithValue(webOrigin),
          hubSocketConnectorProvider.overrideWithValue(shells.connect),
          keepScreenOnProvider.overrideWithValue((_) async {}),
        ],
        child: MaterialApp(
          home: Scaffold(
            body: TerminalPane(
              target: const ShellTarget.host('h-a'),
              title: 'alpha',
              autoStart: false,
              guard: (body) async {
                if (allow) await body();
                return allow;
              },
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(shells.all, isEmpty);
    await tester.tap(find.text('Open shell'));
    await tester.pumpAndSettle();
    expect(shells.all, isEmpty);
    expect(find.text('Open shell'), findsOneWidget);

    allow = true;
    await tester.tap(find.text('Open shell'));
    await tester.pumpAndSettle();
    expect(shells.last.uri.path, '/api/v1/hosts/h-a/shell');
    await shells.last.error('idle', 'Closed after an hour without input.');
    await tester.pumpAndSettle();

    // Reconnect goes through it too; what was said stays when it says no.
    allow = false;
    await tester.tap(find.text('Reconnect'));
    await tester.pumpAndSettle();
    expect(shells.all, hasLength(1));
    expect(find.text('Closed after an hour without input.'), findsOneWidget);
  });

  testWidgets('leaving_a_console_says_that_it_goes_on', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    await _end(tester, shells);
    await tester.tap(find.text('Console'));
    await tester.pumpAndSettle();
    for (final leave in <Future<void> Function()>[
      () => tester.tap(find.text('Shell')),
      () => tester.tap(_key('back')),
      () => tester.binding.handlePopRoute(),
    ]) {
      await leave();
      await tester.pumpAndSettle();
      expect(find.text('Close the console?'), findsOneWidget);
      expect(find.text('What runs in the instance goes on.'), findsOneWidget);
      expect(find.text(_question), findsNothing);
      await tester.tap(find.text('Cancel'));
      await tester.pumpAndSettle();
      expect(shells.last.closed, isFalse);
    }

    // And a shell after it is a shell again.
    await tester.tap(find.text('Shell'));
    await tester.pumpAndSettle();
    await tester.tap(_key('confirm'));
    await tester.pumpAndSettle();
    expect(shells.last.uri.queryParameters['kind'], 'exec');
    await tester.tap(_key('back'));
    await tester.pumpAndSettle();
    expect(find.text(_question), findsOneWidget);
    await tester.tap(find.text('Cancel'));
    await tester.pumpAndSettle();
    await _end(tester, shells);
  });

  testWidgets('an_ended_console_is_closed', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    await _end(tester, shells);
    await tester.tap(find.text('Console'));
    await tester.pumpAndSettle();
    await shells.last.exit(null);
    await tester.pumpAndSettle();
    expect(find.text('Console closed'), findsOneWidget);
    expect(find.textContaining('Shell ended'), findsNothing);
  });

  testWidgets('the_browser_asks_while_one_is_open', (tester) async {
    final shells = FakeShells();
    final asks = <bool>[];
    await _openPage(tester, shells: shells, unload: asks);
    expect(asks, [true]);
    await _end(tester, shells);
    expect(asks, [true, false]);
  });

  testWidgets('the_end_moves_the_focus_to_reconnect', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    for (var i = 1; i <= 2; i++) {
      expect(_focused(), isTrue);
      await shells.last.exit(0);
      await tester.pumpAndSettle();
      expect(_on('shell-connect'), isTrue);
      await _pause(tester);
      await tester.sendKeyEvent(
        i == 1 ? LogicalKeyboardKey.enter : LogicalKeyboardKey.space,
      );
      await tester.pumpAndSettle();
      expect(shells.all, hasLength(i + 1));
    }
    expect(_focused(), isTrue);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    expect(shells.last.typed, '\r');

    // Refused: once more to the button.
    await shells.last.exit(0);
    await tester.pumpAndSettle();
    await _pause(tester);
    shells.refuse = true;
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(find.text("Can't reach the server."), findsOneWidget);
    expect(_on('shell-connect'), isTrue);
  }, variant: _linux);

  testWidgets('the_other_button_is_one_tab_away', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    await shells.last.error('agent_unavailable', 'The VM has no incus-agent.');
    await tester.pumpAndSettle();
    await _pause(tester);
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.pump();
    expect(_on('shell-action:agent_unavailable'), isTrue);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(shells.last.uri.queryParameters['kind'], 'console');
    expect(_focused(), isTrue);
    await _end(tester, shells);
  }, variant: _linux);

  testWidgets('typing_on_when_it_ends_presses_nothing', (tester) async {
    const enter = LogicalKeyboardKey.enter;
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    // The Enter of `exit` is still down, and starts to repeat late.
    await tester.sendKeyDownEvent(enter);
    await shells.last.exit(0);
    await tester.pumpAndSettle();
    expect(_on('shell-connect'), isTrue);
    await _pause(tester);
    for (var i = 0; i < 60; i++) {
      await tester.sendKeyRepeatEvent(enter);
      await tester.pump(const Duration(milliseconds: 30));
    }
    await tester.sendKeyUpEvent(enter);
    // The next command, typed without looking.
    for (final key in [
      LogicalKeyboardKey.keyL,
      LogicalKeyboardKey.tab,
      LogicalKeyboardKey.space,
      LogicalKeyboardKey.keyA,
      enter,
      LogicalKeyboardKey.keyL,
      enter,
    ]) {
      await tester.sendKeyEvent(key);
      await tester.pump(const Duration(milliseconds: 300));
    }
    expect(shells.all, hasLength(1));
    expect(_on('shell-connect'), isTrue);

    await _pause(tester);
    await tester.sendKeyEvent(enter);
    await tester.pumpAndSettle();
    expect(shells.all, hasLength(2));
    await _end(tester, shells);
  }, variant: _linux);

  testWidgets('tab_leaves_a_terminal_without_a_shell', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    // An open one gets it.
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.pump();
    expect(shells.last.typed, '\t');
    expect(_focused(), isTrue);
    await _end(tester, shells);
    for (final back in [false, true]) {
      await tester.tap(find.byType(TerminalView)); // to copy from it
      await tester.pump(const Duration(seconds: 1));
      expect(_focused(), isTrue);
      if (back) await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
      await tester.sendKeyEvent(LogicalKeyboardKey.tab);
      if (back) await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
      await tester.pump();
      expect(_focused(), isFalse);
      expect(_on('shell-connect'), !back);
    }
  }, variant: _linux);

  testWidgets('a_quick_drag_after_the_end_can_be_copied', (tester) async {
    final copied = <String>[];
    _clipboard(tester, () => '', copied: copied);
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    shells.last.print('hello world, this is the output');
    await _end(tester, shells);
    expect(_on('shell-connect'), isTrue);
    await _drag(tester);
    await _ctrlShiftC(tester);
    expect(copied.single, startsWith('hello'));
  }, variant: _linux);

  testWidgets('a_selection_from_before_the_end_can_be_copied', (tester) async {
    final copied = <String>[];
    _clipboard(tester, () => '', copied: copied);
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    shells.last.print('hello world, this is the output');
    await tester.pumpAndSettle();
    await _drag(tester);
    await _end(tester, shells);
    await _ctrlShiftC(tester);
    expect(copied.single, startsWith('hello'));
  }, variant: _linux);

  testWidgets('tab_leads_from_a_selection_to_the_button', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    shells.last.print('hello world, this is the output');
    await tester.pumpAndSettle();
    await _drag(tester);
    await _end(tester, shells);
    expect(_focused(), isTrue);
    // Still meant for the shell, as is the Enter after it.
    for (final key in [LogicalKeyboardKey.tab, LogicalKeyboardKey.enter]) {
      await tester.sendKeyEvent(key);
      await tester.pump(const Duration(milliseconds: 300));
    }
    expect(_focused(), isTrue);
    expect(shells.all, hasLength(1));
    await _pause(tester);
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.pump();
    expect(_on('shell-connect'), isTrue);
  }, variant: _linux);

  testWidgets('the_end_behind_another_window_moves_the_focus_later', (
    tester,
  ) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    await tester.pumpAndSettle();
    await _end(tester, shells);
    expect(_on('shell-connect'), isFalse);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pumpAndSettle();
    expect(_on('shell-connect'), isTrue);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(shells.all, hasLength(1));

    // Only once: a terminal that was clicked since then keeps the focus.
    await tester.tap(find.byType(TerminalView));
    await tester.pump(const Duration(seconds: 1));
    for (final state in [
      AppLifecycleState.inactive,
      AppLifecycleState.resumed,
    ]) {
      tester.binding.handleAppLifecycleStateChanged(state);
      await tester.pumpAndSettle();
    }
    expect(_focused(), isTrue);
  }, variant: _linux);

  testWidgets('the_end_takes_no_focus_from_a_dialog', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    await _tapDelete(tester);
    await tester.pumpAndSettle();
    final focus = FocusManager.instance.primaryFocus;
    await _end(tester, shells);
    expect(find.byType(AlertDialog), findsOneWidget);
    expect(FocusManager.instance.primaryFocus, same(focus));
    expect(_on('shell-connect'), isFalse);
  }, variant: _linux);

  testWidgets('the_end_leaves_the_focus_on_a_phone', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells, size: narrow);
    await _end(tester, shells);
    expect(_focused(), isTrue);
  });

  testWidgets('a_screen_reader_knows_the_terminal', (tester) async {
    final semantics = tester.ensureSemantics();
    final shells = FakeShells();
    await _openPage(tester, shells: shells, size: narrow);
    final node = find.semantics.byLabel('Terminal, web1');
    expect(node, findsOne);
    FocusManager.instance.primaryFocus!.unfocus();
    await tester.pumpAndSettle();
    expect(tester.testTextInput.isVisible, isFalse);
    // Activating it brings up the keyboard, and typing works.
    // (The view's own answer to that is to select a line.)
    tester.semantics.tap(node);
    await tester.pumpAndSettle();
    expect(_focused(), isTrue);
    expect(tester.testTextInput.isVisible, isTrue);
    await _type(tester, 'ls');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    expect(shells.last.typed, 'ls\r');
    await _end(tester, shells);
    semantics.dispose();
  });

  testWidgets('reconnect_undoes_the_colours', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    shells.last.print(
      '\x1b]4;1;#00ff00\x07\x1b]10;#111111\x07'
      '\x1b]11;#eeeeee\x07\x1b]12;#ff0000\x07',
    );
    await tester.pumpAndSettle();
    final terminal = _terminal(tester);
    expect(terminal.dynamicBackground, 0xeeeeee);
    expect(terminal.dynamicPalette, {1: 0x00ff00});
    await _end(tester, shells);
    await tester.tap(find.text('Reconnect'));
    await tester.pumpAndSettle();
    expect(terminal.dynamicForeground, isNull);
    expect(terminal.dynamicBackground, isNull);
    expect(terminal.dynamicCursor, isNull);
    expect(terminal.dynamicPalette, isEmpty);
    // None of it went to the new shell.
    expect(shells.last.typed, '');
    await _end(tester, shells);
  });

  testWidgets('a_paste_is_bracketed', (tester) async {
    _clipboard(tester, () => 'one two');
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    shells.last.print('\x1b[?2004h');
    await tester.pumpAndSettle();
    await _ctrlV(tester);
    expect(shells.last.typed, '\x1b[200~one two\x1b[201~');
    expect(find.byType(SnackBar), findsNothing);
    await _end(tester, shells);
  }, variant: _linux);

  testWidgets('a_denied_paste_is_said', (tester) async {
    _clipboard(tester, () => throw PlatformException(code: 'paste_fail'));
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    await _ctrlV(tester);
    expect(shells.last.typed, '');
    expect(
      find.text("The browser didn't allow reading the clipboard."),
      findsOneWidget,
    );
    await _end(tester, shells);
  }, variant: _linux);

  testWidgets('web_paste_uses_browser_event_without_reading_clipboard', (
    tester,
  ) async {
    var clipboardReads = 0;
    _clipboard(tester, () {
      clipboardReads++;
      return 'should not be read';
    });
    BrowserPasteHandler? listener;
    var unsubscribed = false;
    final shells = FakeShells();
    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          authModeProvider.overrideWithValue(AuthMode.cookie),
          webOriginProvider.overrideWithValue(webOrigin),
          hubSocketConnectorProvider.overrideWithValue(shells.connect),
          keepScreenOnProvider.overrideWithValue((_) async {}),
          browserPasteProvider.overrideWithValue((handler) {
            listener = handler;
            return () => unsubscribed = true;
          }),
        ],
        child: MaterialApp(
          home: Scaffold(
            body: TerminalPane(
              target: ShellTarget.instance('h-a', 'web1'),
              title: 'web1',
              autoStart: true,
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(listener, isNotNull);
    shells.last.print('\x1b[?2004h');
    await tester.pumpAndSettle();

    // Ctrl+Shift+V and Ctrl+V are left to the browser (no Clipboard.getData,
    // no ^V sent to the shell).
    await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
    await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
    await tester.sendKeyEvent(LogicalKeyboardKey.keyV);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
    await _ctrlV(tester);
    expect(clipboardReads, 0);
    expect(shells.last.typed, '');

    // The browser's own paste event delivers the text directly.
    expect(listener!('one two'), isTrue);
    await tester.pump();
    expect(shells.last.typed, '\x1b[200~one two\x1b[201~');

    // Unfocused: the listener declines so other fields can take the paste.
    FocusManager.instance.primaryFocus?.unfocus();
    await tester.pump();
    expect(listener!('other'), isFalse);
    expect(shells.last.typed, '\x1b[200~one two\x1b[201~');

    await _end(tester, shells);
    await tester.pumpWidget(const SizedBox.shrink());
    expect(unsubscribed, isTrue);
  }, variant: _linux);
}

/// Not `pumpAndSettle`: a shell that is still opening shows a spinner.
Future<void> _tapDelete(WidgetTester tester) async {
  for (final target in [find.byTooltip('More actions'), find.text('Delete')]) {
    await tester.tap(target);
    await tester.pump();
    await tester.pump(const Duration(seconds: 1));
  }
}
