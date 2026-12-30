import 'dart:async';

import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/features/screen/widgets/screen_pane.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_events.dart';
import '../../support/fake_hub.dart';
import '../../support/harness.dart';
import 'create_page_test.dart' hide main;
import 'linux_page_test.dart' hide main;

const _storageA = '/api/v1/hosts/h-a/storage';
const _storageC = '/api/v1/hosts/h-c/storage';

FakeReply _storage(List<String> isos) => FakeReply(
  200,
  hostStorage(
    pools: [storagePool('default')],
    volumes: [
      for (final name in isos) storedVolume(name, kind: 'iso'),
      storedVolume('data'),
    ],
  ),
);

FakeHub _hub() => createHub()
  ..reply('GET', _storageA, _storage(['debian', 'win11']))
  ..reply('GET', optionsA, hostOptions(networks: ['incusbr0']));

Future<FakeEvents> _openIso(
  WidgetTester tester,
  FakeHub hub, {
  Size size = wide,
}) async {
  final events = await openCreate(tester, hub, size: size);
  await mode(tester, 'Virtual machine');
  await step(tester, 'source');
  await mode(tester, 'ISO');
  return events;
}

SwitchListTile _switch(WidgetTester tester, String key) =>
    tester.widget<SwitchListTile>(field(key));

Future<void> _pickIso(WidgetTester tester, String name) =>
    pick(tester, 'iso', name);

void main() {
  testWidgets('the_choice_is_only_under_virtual_machine', (tester) async {
    await openCreate(tester, _hub());
    await step(tester, 'source');
    expect(field('source'), findsNothing);
    await mode(tester, 'Linux container');
    await step(tester, 'source');
    expect(field('source'), findsNothing);
    await mode(tester, 'Virtual machine');
    await step(tester, 'source');
    expect(field('source'), findsOneWidget);
    expect(field('linux-image'), findsOneWidget);
    expect(field('iso'), findsNothing);

    await mode(tester, 'ISO');
    expect(field('linux-image'), findsNothing);
    // Cloud-init step is omitted for VM from ISO.
    expect(field('step-setup'), findsNothing);
    expect(_switch(tester, 'secure-boot').value, true);
    expect(_switch(tester, 'windows').value, false);
  });

  testWidgets('an_iso_and_a_disk_are_needed', (tester) async {
    final hub = _hub();
    await _openIso(tester, hub);
    await step(tester, 'basics');
    await type(tester, 'name', 'vm1');
    await step(tester, 'review');
    await tap(tester, 'submit');
    expect(
      find.text('Check the highlighted fields above: ISO, Disk.'),
      findsOneWidget,
    );
    expect(hub.sent('POST', createA), isEmpty);
    await tap(tester, 'review-fix-source');
    expect(find.text('Pick an ISO.'), findsOneWidget);
    await step(tester, 'resources');
    expect(find.text('A VM from an ISO needs a disk size.'), findsOneWidget);
  });

  testWidgets('the_vm_is_sent_and_its_screen_opens', (tester) async {
    final hub = _hub();
    final vm1 = instance('h-a', 'alpha', 'vm1', kind: 'vm');
    hub.reply('GET', '$createA/vm1', FakeReply(200, instanceDetail(vm1)));
    final events = await openCreate(tester, hub);
    await mode(tester, 'Virtual machine');
    // What was typed for an image and fits both stays; what doesn't isn't sent.
    await step(tester, 'source');
    await pickImage(tester, 'Debian 13 (trixie)');
    await step(tester, 'setup');
    await tap(tester, 'cloud-init');
    await step(tester, 'resources');
    await type(tester, 'cpus', '2');
    await type(tester, 'memory', '4');

    await step(tester, 'source');
    await mode(tester, 'ISO');
    await _pickIso(tester, 'debian');

    await step(tester, 'resources');
    expect(typed(tester, 'cpus'), '2');
    await type(tester, 'disk', '20');

    await step(tester, 'network');
    await pick(tester, 'network', 'incusbr0');

    await step(tester, 'basics');
    await type(tester, 'name', 'vm1');

    await tap(tester, 'submit');
    expect(hub.sent('POST', createA).single.json, {
      'kind': 'iso',
      'name': 'vm1',
      'pool': 'default',
      'iso': 'debian',
      'cpus': 2,
      'memory_mib': 4096,
      'disk_gib': 20,
      'profile': 'default',
      'network': 'incusbr0',
      'secure_boot': true,
      'windows': false,
    });
    await jobEnds(tester, events);
    await tester.pump(const Duration(milliseconds: 400));
    expect(openedInstance(tester).instance, (
      hostId: 'h-a',
      project: 'default',
      name: 'vm1',
    ));
    expect(openedInstance(tester).tab, 'terminal');
    expect(find.byType(ScreenPane), findsOneWidget);
    expect(find.textContaining('Cloud-init'), findsNothing);
  });

  testWidgets('back_to_image_sends_nothing_of_the_iso', (tester) async {
    final hub = _hub();
    final events = await _openIso(tester, hub);
    await _pickIso(tester, 'debian');
    await tap(tester, 'windows');
    await mode(tester, 'Image');
    await pickImage(tester, 'Debian 13 (trixie)');
    await step(tester, 'basics');
    await type(tester, 'name', 'vm1');
    await tap(tester, 'submit');
    final sent = hub.sent('POST', createA).single.json as Map<String, Object?>;
    expect(sent['kind'], 'image');
    expect(sent.keys, isNot(contains('iso')));
    expect(sent.keys, isNot(contains('windows')));
    await jobEnds(tester, events);
  });

  testWidgets('windows_says_what_it_lacks_and_offers_the_driver', (
    tester,
  ) async {
    final hub = _hub();
    final events = await _openIso(tester, hub);
    expect(field('add-driver-iso'), findsNothing);
    await tap(tester, 'windows');
    expect(
      find.textContaining("Windows has no driver for the VM's disk"),
      findsOneWidget,
    );
    await tap(tester, 'add-driver-iso');
    await tester.pumpAndSettle();
    expect(find.text('Add ISO'), findsOneWidget);
    expect(typed(tester, 'iso-name'), 'virtio-win');
    await tester.tap(find.widgetWithText(TextButton, 'Cancel').last);
    await tester.pumpAndSettle();

    await _pickIso(tester, 'win11');
    await tap(tester, 'secure-boot');
    await step(tester, 'basics');
    await type(tester, 'name', 'vm1');
    await step(tester, 'resources');
    await type(tester, 'disk', '64');
    await tap(tester, 'submit');
    final sent = hub.sent('POST', createA).single.json as Map<String, Object?>;
    expect(sent['windows'], true);
    expect(sent['secure_boot'], false);
    await jobEnds(tester, events);
  });

  testWidgets('another_host_clears_an_iso_it_lacks', (tester) async {
    final hub = _hub();
    twoOnlineHosts(hub);
    hub
      ..reply('GET', optionsC, hostOptions())
      ..reply('GET', _storageC, _storage(['debian']));
    await openCreate(tester, hub);
    await pick(tester, 'host', 'alpha');
    await mode(tester, 'Virtual machine');
    await step(tester, 'source');
    await mode(tester, 'ISO');
    await _pickIso(tester, 'debian');
    await step(tester, 'basics');
    await pick(tester, 'host', 'gamma');
    await step(tester, 'source');
    expect(inField('iso', 'debian'), findsOneWidget);
    await step(tester, 'basics');
    await pick(tester, 'host', 'alpha');
    await step(tester, 'source');
    await _pickIso(tester, 'win11');
    await step(tester, 'basics');
    await pick(tester, 'host', 'gamma');
    await step(tester, 'source');
    expect(inField('iso', 'win11'), findsNothing);
    await step(tester, 'basics');
    await type(tester, 'name', 'vm1');
    await step(tester, 'resources');
    await type(tester, 'disk', '20');
    await step(tester, 'review');
    await tap(tester, 'submit');
    await tap(tester, 'review-fix-source');
    expect(find.text('Pick an ISO.'), findsOneWidget);
  });

  testWidgets('a_host_without_vms_leaves_the_iso_form', (tester) async {
    final hub = _hub();
    twoOnlineHosts(hub);
    hub.reply('GET', optionsC, hostOptions(noVms: noKvm));
    await openCreate(tester, hub);
    await pick(tester, 'host', 'alpha');
    await mode(tester, 'Virtual machine');
    await step(tester, 'source');
    await mode(tester, 'ISO');
    await step(tester, 'basics');
    await pick(tester, 'host', 'gamma');
    expect(picked(tester), 'Linux container');
    await step(tester, 'source');
    expect(field('iso'), findsNothing);
  });

  testWidgets('a_host_without_isos_offers_to_add_one', (tester) async {
    final hub = _hub()..reply('GET', _storageA, _storage([]));
    await _openIso(tester, hub, size: narrow);
    expect(find.text('No ISO on this host yet.'), findsOneWidget);
    await tap(tester, 'add-iso-create');
    await tester.pumpAndSettle();
    expect(find.text('Add ISO'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('create_waits_for_the_isos', (tester) async {
    final answered = Completer<void>();
    final hub = _hub()..hold('GET', _storageA, answered.future);
    await _openIso(tester, hub);
    await step(tester, 'review');
    expect(canCreate(tester), false);
    answered.complete();
    await tester.pumpAndSettle();
    expect(canCreate(tester), true);
  });
}
