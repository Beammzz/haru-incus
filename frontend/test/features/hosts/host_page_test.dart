import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:incusui/features/hosts/widgets/host_status.dart';
import 'package:incusui/features/terminal/providers/open_shells.dart';
import 'package:incusui/router.dart';
import 'package:material_ui/material_ui.dart';
import 'package:xterm_plus/xterm_plus.dart';

import '../../support/fake_events.dart';
import '../../support/fake_hub.dart';
import '../../support/fake_shells.dart';
import '../../support/harness.dart';

const _reason = 'A host shell gives full control of alpha.';
const _about = 'A shell on alpha itself, as its shell user.';
const _question = 'Close the shell?';
const _gone = 'This host no longer exists.';
const _longName = 'a-host-with-a-rather-long-name-for-a-phone';
const _idle = 'closed after 1 hour without typing';

FakeHub _hub() => signedInHub()
  ..reply('POST', '/api/v1/auth/reauth', const FakeReply(204))
  ..reply(
    'GET',
    '/api/v1/hosts/h-a/instances/web1',
    FakeReply(200, instanceDetail(instance('h-a', 'alpha', 'web1'))),
  );

Finder _key(String value) => find.byKey(ValueKey(value));

ProviderContainer _container(WidgetTester tester) =>
    ProviderScope.containerOf(tester.element(find.byType(MaterialApp)));

GoRouter _router(WidgetTester tester) =>
    _container(tester).read(routerProvider);

/// The host page of [id] at `?tab=[tab]`, as a link or a reload opens it.
Future<void> _openPage(
  WidgetTester tester, {
  FakeShells? shells,
  FakeHub? hub,
  FakeEvents? events,
  Size size = wide,
  String id = 'h-a',
  String tab = 'shell',
}) async {
  await pumpApp(
    tester,
    hub: hub ?? _hub(),
    shells: shells,
    events: events,
    size: size,
  );
  _router(tester).go('/hosts/$id?tab=$tab');
  await tester.pumpAndSettle();
}

/// The app on a phone, with [hosts] from the next page on: the Instances page,
/// where it starts, is too narrow for their long names.
Future<void> _openPhone(
  WidgetTester tester, {
  required List<Map<String, Object?>> hosts,
  FakeShells? shells,
}) async {
  final hub = _hub();
  await pumpApp(tester, hub: hub, shells: shells, size: narrow);
  _router(tester).go('/settings');
  await tester.pumpAndSettle();
  hub.reply('GET', '/api/v1/hosts', FakeReply(200, hosts));
}

Terminal _terminal(WidgetTester tester) => tester
    .widget<TerminalView>(find.byType(TerminalView, skipOffstage: false))
    .terminal;

String _screen(WidgetTester tester) =>
    _terminal(tester).mainBuffer.getText().trimRight();

/// How many shells are connected.
int _open(WidgetTester tester) => _container(tester).read(openShellsProvider);

Future<void> _tap(WidgetTester tester, Finder what) async {
  await tester.tap(what);
  await tester.pumpAndSettle();
}

Finder _menu(String label) => find.descendant(
  of: find.byType(NavigationRail),
  matching: find.text(label),
);

/// Ends the shell, so that no question is left for the next test.
Future<void> _end(WidgetTester tester, FakeShells shells) async {
  await shells.last.exit(null);
  await tester.pumpAndSettle();
}

/// The hub refuses the newest shell: the session is not fresh.
Future<void> _stale(WidgetTester tester, FakeShells shells) async {
  await shells.last.error('reauth_required', 'a fresh TOTP code is needed');
  await tester.pumpAndSettle();
}

Future<void> _enterCode(WidgetTester tester) async {
  await tester.enterText(_key('code'), '123456');
  await _tap(tester, _key('confirm-code'));
}

void main() {
  for (final (label, size) in [('table', wide), ('card', narrow)]) {
    testWidgets('host_opens_from_table_and_card ($label)', (tester) async {
      await pumpApp(tester, hub: _hub(), size: size);
      _router(tester).go('/hosts');
      await tester.pumpAndSettle();
      await _tap(
        tester,
        label == 'card'
            // Anywhere on the card, not only the name.
            ? find.textContaining('Incus 6.20').first
            : find.text('alpha'),
      );
      expect(
        _router(tester).routerDelegate.currentConfiguration.uri.path,
        '/hosts/h-a',
      );
      expect(find.text('alpha'), findsWidgets);
      expect(find.text('Online'), findsOneWidget);
      expect(find.widgetWithText(Tab, 'Shell'), findsOneWidget);
      // Hosts stays highlighted.
      expect(
        label == 'card'
            ? tester
                  .widget<NavigationBar>(find.byType(NavigationBar))
                  .selectedIndex
            : tester
                  .widget<NavigationRail>(find.byType(NavigationRail))
                  .selectedIndex,
        1,
      );
      await _tap(tester, _key('back'));
      expect(find.text('Add host'), findsOneWidget);
    });
  }

  testWidgets('overview_lists_its_instances', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells, tab: 'nonsense');
    for (final fact in ['aarch64', '6.20', '0.2.0', 'now']) {
      expect(find.text(fact), findsOneWidget, reason: fact);
    }
    expect(find.text('web1'), findsOneWidget);
    expect(find.text('db1'), findsOneWidget);
    expect(find.text('cache1'), findsNothing);
    expect(find.byType(TerminalView, skipOffstage: false), findsNothing);
    await _tap(tester, find.text('web1'));
    expect(find.widgetWithText(Tab, 'Snapshots'), findsOneWidget);
    expect(shells.all, isEmpty);
  });

  testWidgets('shell_waits_for_the_button', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    expect(shells.all, isEmpty);
    expect(find.text(_about), findsOneWidget);

    await _tap(tester, find.text('Open shell'));
    final terminal = _terminal(tester);
    expect(
      shells.last.uri.toString(),
      'wss://hub.test/api/v1/hosts/h-a/shell'
      '?cols=${terminal.viewWidth}&rows=${terminal.viewHeight}',
    );
    shells.last.print('harumi@alpha:~\$ ');
    await tester.pumpAndSettle();

    // Another tab keeps it, without a question.
    await _tap(tester, find.widgetWithText(Tab, 'Overview'));
    expect(find.text(_question), findsNothing);
    await _tap(tester, find.widgetWithText(Tab, 'Shell'));
    expect(shells.all, hasLength(1));
    expect(shells.last.closed, isFalse);
    expect(_screen(tester), 'harumi@alpha:~\$');
    await _end(tester, shells);
    expect(find.text('Shell ended'), findsOneWidget);
  });

  testWidgets('stale_session_asks_for_a_code_then_opens', (tester) async {
    final shells = FakeShells()..autoOpen = false;
    final hub = _hub();
    await _openPage(tester, shells: shells, hub: hub);
    await _tap(tester, find.text('Open shell'));
    await _stale(tester, shells);
    expect(find.text(_reason), findsOneWidget);

    shells.autoOpen = true;
    await _enterCode(tester);
    expect(hub.sent('POST', '/api/v1/auth/reauth'), hasLength(1));
    expect(shells.all, hasLength(2));
    expect(_open(tester), 1);
    expect(find.text(_reason), findsNothing);
    await _end(tester, shells);
  });

  testWidgets('cancelled_code_opens_nothing', (tester) async {
    final shells = FakeShells()..autoOpen = false;
    await _openPage(tester, shells: shells);
    await _tap(tester, find.text('Open shell'));
    await _stale(tester, shells);
    await _tap(tester, _key('cancel-code'));
    expect(shells.all, hasLength(1));
    expect(_open(tester), 0);
    expect(find.text('Connecting\u2026'), findsNothing);
    // The page is as before.
    await _tap(tester, find.text('Open shell'));
    expect(shells.all, hasLength(2));
    await _stale(tester, shells);
    expect(find.text(_reason), findsOneWidget);
    await _tap(tester, _key('cancel-code'));
    await _tap(tester, _key('back'));
    expect(find.text(_question), findsNothing);
    expect(find.text('Add host'), findsOneWidget);
  });

  testWidgets('after_a_cancelled_code_the_button_has_the_focus', (
    tester,
  ) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    await _tap(tester, find.text('Open shell'));
    await _end(tester, shells);
    shells.autoOpen = false;
    for (var i = 0; i < 2; i++) {
      await tester.pump(const Duration(seconds: 1));
      await tester.sendKeyEvent(LogicalKeyboardKey.enter); // Reconnect
      await tester.pumpAndSettle();
      expect(shells.all, hasLength(i + 2));
      await _stale(tester, shells);
      expect(_key('code'), findsOneWidget);
      await _tap(tester, find.text('Cancel'));
      expect(FocusManager.instance.primaryFocus?.debugLabel, 'shell-connect');
    }
  }, variant: TargetPlatformVariant.only(TargetPlatform.linux));

  testWidgets('idle_close_says_why', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    await _tap(tester, find.text('Open shell'));
    shells.last.print('uptime');
    await shells.last.error('idle', _idle);
    await tester.pumpAndSettle();
    expect(find.text(_idle), findsOneWidget);
    expect(_screen(tester), 'uptime');

    // Reconnect goes through the same check.
    shells.autoOpen = false;
    await _tap(tester, find.text('Reconnect'));
    await _stale(tester, shells);
    expect(find.text(_reason), findsOneWidget);
    await _tap(tester, _key('cancel-code'));
    expect(shells.all, hasLength(2));
    expect(find.text(_idle), findsOneWidget);
  });

  testWidgets('old_agent_shows_the_hubs_message', (tester) async {
    final shells = FakeShells()..autoOpen = false;
    await _openPage(tester, shells: shells);
    await _tap(tester, find.text('Open shell'));
    await shells.last.error('agent_too_old', 'update the agent on alpha');
    await tester.pumpAndSettle();
    expect(find.text('update the agent on alpha'), findsOneWidget);
  });

  testWidgets('offline_host_has_no_shell_button', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells, id: 'h-b');
    expect(find.text('The host is offline.'), findsOneWidget);
    expect(find.text('Open shell'), findsNothing);
    expect(shells.all, isEmpty);
  });

  testWidgets('a host is removed with its name and a fresh code', (
    tester,
  ) async {
    const alpha = '/api/v1/hosts/h-a';
    final hub = _hub()
      ..reply(
        'DELETE',
        alpha,
        FakeReply.error(403, 'reauth_required', 'a fresh TOTP code is needed'),
      );
    await _openPage(tester, hub: hub, tab: 'overview');
    await _tap(tester, _key('remove-host'));
    expect(tester.widget<FilledButton>(_key('confirm')).onPressed, isNull);
    await tester.enterText(
      find.widgetWithText(TextField, 'Type alpha to confirm'),
      'alpha',
    );
    await tester.pumpAndSettle();
    await _tap(tester, _key('confirm'));
    expect(hub.sent('DELETE', alpha), hasLength(1));

    hub
      ..reply('DELETE', alpha, const FakeReply(204))
      ..reply('GET', '/api/v1/hosts', FakeReply(200, [host('h-b', 'beta')]));
    await _enterCode(tester);
    expect(hub.sent('DELETE', alpha), hasLength(2));
    expect(
      _router(tester).routerDelegate.currentConfiguration.uri.path,
      '/hosts',
    );
    expect(find.text('alpha'), findsNothing);
    expect(find.text('beta'), findsOneWidget);
  });

  testWidgets('an open shell stays when the host goes offline', (tester) async {
    final shells = FakeShells();
    final events = FakeEvents();
    await _openPage(tester, shells: shells, events: events);
    await _tap(tester, find.text('Open shell'));
    shells.last.print('still here');
    events.emit({
      'type': 'host.status',
      'host_id': 'h-a',
      'status': {'state': 'offline', 'last_seen': fiveMinutesAgo()},
    });
    await deliver(tester);
    await shells.last.error('host_offline', 'the host is offline');
    await tester.pumpAndSettle();
    expect(find.text('Offline'), findsOneWidget);
    expect(find.text('the host is offline'), findsOneWidget);
    expect(_screen(tester), 'still here');
  });

  testWidgets('host_goes_offline_while_the_code_is_asked', (tester) async {
    final shells = FakeShells()..autoOpen = false;
    final events = FakeEvents();
    await _openPage(tester, shells: shells, events: events);
    await _tap(tester, find.text('Open shell'));
    await _stale(tester, shells);
    events.emit({
      'type': 'host.status',
      'host_id': 'h-a',
      'status': {'state': 'offline', 'last_seen': fiveMinutesAgo()},
    });
    await deliver(tester);
    await _enterCode(tester);
    // No shell has opened, so there is no output to keep.
    expect(shells.all, hasLength(1));
    await _tap(tester, find.widgetWithText(Tab, 'Overview'));
    await _tap(tester, find.widgetWithText(Tab, 'Shell'));
    expect(find.text('The host is offline.'), findsOneWidget);
    expect(find.text('Open shell'), findsNothing);
  });

  testWidgets('leaving_asks_with_an_open_shell', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells);
    await _tap(tester, find.text('Open shell'));
    for (final leave in <Future<void> Function()>[
      () => _tap(tester, _key('back')),
      () => _tap(tester, _menu('Hosts')),
      () => _tap(tester, _menu('Instances')),
      () async {
        await tester.binding.handlePopRoute(); // Android's Back
        await tester.pumpAndSettle();
      },
      () async {
        _router(tester).go('/hosts/h-b');
        await tester.pumpAndSettle();
      },
    ]) {
      await leave();
      expect(find.text(_question), findsOneWidget);
      await _tap(tester, find.text('Cancel'));
      expect(find.byType(TerminalView), findsOneWidget);
      expect(shells.last.closed, isFalse);
    }
    await _tap(tester, _key('back'));
    await _tap(tester, _key('confirm'));
    expect(find.text('Add host'), findsOneWidget);
    expect(shells.last.closed, isTrue);
    expect(_open(tester), 0);
  });

  testWidgets('unknown_host_no_longer_exists', (tester) async {
    final shells = FakeShells();
    await _openPage(tester, shells: shells, id: 'h-zz');
    expect(find.text(_gone), findsOneWidget);
    await _tap(tester, find.text('Back to hosts'));
    expect(find.text('Add host'), findsOneWidget);
    expect(shells.all, isEmpty);
  });

  testWidgets('removed_host_no_longer_exists', (tester) async {
    final shells = FakeShells();
    final events = FakeEvents();
    await _openPage(tester, shells: shells, events: events);
    await _tap(tester, find.text('Open shell'));
    events.emit({'type': 'host.removed', 'host_id': 'h-a'});
    await deliver(tester);
    await tester.pumpAndSettle();
    expect(find.text(_gone), findsOneWidget);
    expect(shells.last.closed, isTrue);
    expect(_open(tester), 0);
    await _tap(tester, find.text('Back to hosts'));
    expect(find.text(_question), findsNothing);
  });

  testWidgets('the_name_gets_what_the_status_leaves', (tester) async {
    await _openPhone(tester, hosts: [host('h-a', _longName)]);
    _router(tester).go('/hosts/h-a');
    await tester.pumpAndSettle();
    final status = tester.getRect(find.byType(HostStatusLabel));
    expect(status.right, narrow.width - 16);
    expect(tester.getRect(find.text(_longName)).right, status.left - 20);
    expect(status.width, lessThan(narrow.width / 3));
  });

  testWidgets('fits_a_phone', (tester) async {
    final shells = FakeShells();
    await _openPhone(
      tester,
      shells: shells,
      hosts: [
        host(
          'h-a',
          _longName,
          status: {
            'state': 'error',
            'message': 'a long reason why this host is not well at all',
          },
        ),
        host('h-c', _longName),
      ],
    );
    _router(tester).go('/hosts/h-a?tab=shell');
    await tester.pumpAndSettle();
    expect(tester.takeException(), isNull);
    _router(tester).go('/hosts/h-c?tab=shell');
    await tester.pumpAndSettle();
    expect(tester.takeException(), isNull);
    await _tap(tester, find.text('Open shell'));
    expect(tester.takeException(), isNull);
    await _end(tester, shells);
    // The one with instances.
    _router(tester).go('/hosts/h-a?tab=overview');
    await tester.pumpAndSettle();
    expect(find.text('web1'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });
}
