import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/features/shell_layout/widgets/sidebar.dart';
import 'package:incusui/router.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_events.dart';
import '../../support/fake_hub.dart';
import '../../support/fake_shells.dart';
import '../../support/harness.dart';

const _vm = '/api/v1/hosts/h-a/instances/db1';
const _editable = '$_vm/editable';
const _accepted = FakeReply(202, {'job_id': 'j1'});
const _drive = {'type': 'disk', 'source': 'agent:config'};

FakeHub _hub({
  String kind = 'vm',
  Map<String, Map<String, String>> devices = const {},
  Map<String, (String, Map<String, String>)> inherited = const {},
}) {
  final row = instance('h-a', 'alpha', 'db1', kind: kind);
  return signedInHub()
    ..reply('GET', _vm, FakeReply(200, instanceDetail(row)))
    ..reply('GET', '/api/v1/instances', FakeReply(200, [row]))
    ..reply(
      'GET',
      _editable,
      FakeReply(
        200,
        editable(kind: kind, devices: devices, inherited: inherited),
      ),
    );
}

Future<FakeShells> _open(
  WidgetTester tester,
  FakeHub hub, {
  String query = '',
  FakeEvents? events,
}) async {
  final shells = FakeShells();
  await pumpApp(tester, hub: hub, shells: shells, events: events);
  ProviderScope.containerOf(tester.element(find.byType(MaterialApp)))
      .read(routerProvider)
      .go('/popout/hosts/h-a/instances/db1$query');
  await tester.pumpAndSettle();
  return shells;
}

Finder get _button => find.byKey(const ValueKey('agent-drive'));

bool _enabled(WidgetTester tester) =>
    tester.widget<ButtonStyleButton>(_button).enabled;

Future<void> _jobEnds(
  WidgetTester tester,
  FakeEvents events, {
  String state = 'success',
  String? message,
}) async {
  events.emit({
    'type': 'job.updated',
    'job': {
      'id': 'j1',
      'kind': 'instance.edit',
      'host_id': 'h-a',
      'target': 'db1',
      'state': state,
      'message': ?message,
    },
  });
  await tester.pumpAndSettle();
}

void main() {
  testWidgets('opens_the_shell_without_the_rest_of_the_app', (tester) async {
    final shells = await _open(tester, _hub());
    expect(find.byType(Sidebar), findsNothing);
    expect(find.text('db1 (alpha)'), findsOneWidget);
    expect(shells.last.uri.path, '$_vm/shell');
    expect(shells.last.uri.queryParameters['kind'], isNot('console'));
    expect(_button, findsNothing);
  });

  testWidgets('the_address_names_the_project_and_the_view', (tester) async {
    final hub = _hub();
    final shells = await _open(
      tester,
      hub,
      query: '?project=media&view=console',
    );
    expect(shells.last.uri.queryParameters['project'], 'media');
    expect(shells.last.uri.queryParameters['kind'], 'console');
    expect(hub.sent('GET', _vm).first.query['project'], 'media');
    expect(find.textContaining('Ctrl-C stops the app'), findsOneWidget);
  });

  testWidgets('leaving_an_open_shell_asks_first', (tester) async {
    final shells = await _open(tester, _hub());
    final shell = shells.last;
    await tester.tap(find.text('Console'));
    await tester.pumpAndSettle();
    expect(shell.closed, isFalse);
    await tester.tap(find.byKey(const ValueKey('confirm')));
    await tester.pumpAndSettle();
    expect(shell.closed, isTrue);
    expect(shells.all, hasLength(2));
    expect(shells.last.uri.queryParameters['kind'], 'console');
  });

  testWidgets('a_container_has_no_screen', (tester) async {
    await _open(tester, _hub(kind: 'container'));
    expect(find.text('Console'), findsOneWidget);
    expect(find.text('Screen'), findsNothing);
  });

  group('the_agent_drive', () {
    testWidgets('is_added', (tester) async {
      final events = FakeEvents();
      final hub = _hub()..reply('PUT', '$_vm/devices/agent', _accepted);
      await _open(tester, hub, query: '?view=screen', events: events);
      await tester.tap(find.text('Add agent drive'));
      await deliver(tester);
      expect(hub.sent('PUT', '$_vm/devices/agent').single.json, {
        'version': 'v1',
        'device': {'kind': 'agent_disk'},
      });
      // Not twice.
      expect(_enabled(tester), isFalse);
      expect(find.text('Agent drive added.'), findsNothing);
      await _jobEnds(tester, events);
      expect(find.text('Agent drive added.'), findsOneWidget);
    });

    testWidgets('is_removed_by_its_own_name', (tester) async {
      final events = FakeEvents();
      final hub = _hub(devices: {'cfg': _drive})
        ..reply('DELETE', '$_vm/devices/cfg', _accepted);
      await _open(tester, hub, query: '?view=screen', events: events);
      await tester.tap(find.text('Remove agent drive'));
      await deliver(tester);
      final sent = hub.sent('DELETE', '$_vm/devices/cfg').single;
      expect(sent.query['version'], 'v1');
      await _jobEnds(tester, events);
      expect(find.text('Agent drive removed.'), findsOneWidget);
    });

    testWidgets('says_why_it_failed_and_can_be_tried_again', (tester) async {
      final events = FakeEvents();
      final hub = _hub()..reply('PUT', '$_vm/devices/agent', _accepted);
      await _open(tester, hub, query: '?view=screen', events: events);
      await tester.tap(_button);
      await deliver(tester);
      await _jobEnds(tester, events, state: 'failure', message: 'no slot left');
      expect(
        find.textContaining("Couldn't add agent drive: no slot left"),
        findsOneWidget,
      );
      expect(_enabled(tester), isTrue);
    });

    testWidgets('of_a_profile_is_not_changed_here', (tester) async {
      final hub = _hub(inherited: {'agent': ('vms', _drive)});
      await _open(tester, hub, query: '?view=screen');
      expect(_enabled(tester), isFalse);
      expect(
        find.byTooltip('Agent drive comes from a profile'),
        findsOneWidget,
      );
    });
  });
}
