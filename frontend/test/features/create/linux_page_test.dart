import 'dart:async';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/features/cloud_init/widgets/cloud_init_editor.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_hub.dart';
import '../../support/harness.dart';
import '../auth/login_test.dart' show signIn;
import 'create_page_test.dart' hide main;

const imagesA = '/api/v1/hosts/h-a/images';
const imagesC = '/api/v1/hosts/h-c/images';
const optionsA = '/api/v1/hosts/h-a/options';
const optionsC = '/api/v1/hosts/h-c/options';

const noKvm = 'KVM support is missing (no /dev/kvm)';

FakeReply hostOptions({
  String? noVms,
  List<String> profiles = const ['default'],
  List<String> networks = const [],
}) => FakeReply(200, {
  'pools': ['default'],
  'volumes': <Object>[],
  'vms': noVms == null,
  'no_vms_reason': ?noVms,
  'profiles': profiles,
  'networks': networks,
});

Future<void> mode(WidgetTester tester, String label) async {
  await tester.ensureVisible(find.text(label));
  await tester.tap(find.text(label));
  await tester.pumpAndSettle();
}

String picked(WidgetTester tester) {
  // A VM has a second one, for what it is made from.
  final button = tester.widget<SegmentedButton<Object?>>(
    find.byKey(const ValueKey('mode')),
  );
  final value = button.selected.single;
  final segment = button.segments.singleWhere((s) => s.value == value);
  return (segment.label! as Text).data!;
}

Future<void> openPicker(WidgetTester tester) async {
  await tap(tester, 'linux-image');
  await tester.pumpAndSettle();
}

Future<void> pickImage(WidgetTester tester, String title) async {
  await openPicker(tester);
  await tester.tap(find.widgetWithText(ListTile, title));
  await tester.pumpAndSettle();
}

/// The rows of the open picker.
final imageRows = find.descendant(
  of: find.byType(Dialog),
  matching: find.byType(ListTile),
);

List<String> rows(WidgetTester tester) => [
  for (final tile in tester.widgetList<ListTile>(imageRows))
    (tile.title! as Text).data!,
];

Finder inField(String key, String text) =>
    find.descendant(of: field(key), matching: find.text(text));

/// The scrolling part of the open picker.
final imageList = find.descendant(
  of: find.byType(Dialog),
  matching: find.ancestor(of: imageRows, matching: find.byType(Scrollable)),
);

bool hasFocus(WidgetTester tester, String title) =>
    Focus.of(tester.element(find.text(title).last)).hasPrimaryFocus;

/// 40 images, `Alpine 3.0` first.
FakeReply manyImages() =>
    FakeReply(200, [for (var i = 0; i < 40; i++) linuxImage('Alpine', '3.$i')]);

SwitchListTile cloudInit(WidgetTester tester) =>
    tester.widget<SwitchListTile>(field('cloud-init'));

void main() {
  testWidgets('oci_form_is_first_and_unchanged', (tester) async {
    final hub = createHub()..hang('GET', imagesA);
    final events = await openCreate(tester, hub);
    expect(picked(tester), 'App image (OCI)');
    expect(field('linux-image'), findsNothing);
    await fillBasics(tester);
    await type(tester, 'tag', '1.2');
    await tap(tester, 'env-add');
    await type(tester, 'env.0.key', 'A');
    await type(tester, 'entrypoint', '/bin/app');
    expect(hub.sent('GET', imagesA), isEmpty);

    // A look at the others loses nothing.
    await mode(tester, 'Linux container');
    expect(field('registry'), findsNothing);
    expect(typed(tester, 'name'), 'app');
    expect(find.text('alpha'), findsOneWidget);
    await mode(tester, 'App image (OCI)');
    for (final (key, text) in [
      ('image', 'nginx'),
      ('tag', '1.2'),
      ('env.0.key', 'A'),
      ('entrypoint', '/bin/app'),
    ]) {
      expect(typed(tester, key), text, reason: key);
    }

    await tap(tester, 'submit');
    expect(hub.sent('POST', createA).single.json, {
      'kind': 'oci',
      'name': 'app',
      'registry': 'docker.io',
      'image': 'nginx',
      'tag': '1.2',
      'entrypoint': '/bin/app',
      'env': [
        {'key': 'A', 'value': ''},
      ],
      'ports': <Object>[],
      'volumes': <Object>[],
    });
    await jobEnds(tester, events);
    expect(openedInstance(tester).instance, (
      hostId: 'h-a',
      project: 'default',
      name: 'app',
    ));
  });

  testWidgets('container_is_sent_and_opens', (tester) async {
    final hub = createHub();
    final events = await openCreate(tester, hub);
    await mode(tester, 'Linux container');
    expect(
      find.text("Empty: the profile's limit, if it has one"),
      findsNWidgets(3),
    );
    await type(tester, 'name', 'web1');
    await pickImage(tester, 'Debian 13 (trixie)');
    expect(inField('linux-image', 'Debian 13 (trixie)'), findsOneWidget);
    await type(tester, 'memory', '2');
    await tap(tester, 'submit');
    expect(hub.sent('POST', createA).single.json, {
      'kind': 'image',
      'name': 'web1',
      'type': 'container',
      'alias': 'debian/trixie/default',
      'memory_mib': 2048,
      'profile': 'default',
    });
    expect(canCreate(tester), isFalse);
    await jobEnds(tester, events);
    expect(openedInstance(tester).instance, (
      hostId: 'h-a',
      project: 'default',
      name: 'web1',
    ));
  });

  testWidgets('a_vm_is_sent_with_everything', (tester) async {
    final hub = createHub()
      ..reply(
        'GET',
        optionsA,
        hostOptions(profiles: ['default', 'lan'], networks: ['net0']),
      );
    final events = await openCreate(tester, hub);
    await mode(tester, 'Virtual machine');
    for (final value in ['1 CPU', '1 GiB', '10 GiB']) {
      expect(
        find.text("Empty: the profile's limit, or $value"),
        findsOneWidget,
      );
    }
    await type(tester, 'name', 'vm1');
    await pickImage(tester, 'Alpine 3.22');
    await type(tester, 'cpus', '2');
    await type(tester, 'memory', '512');
    await pick(tester, 'memory-unit', 'MiB');
    await type(tester, 'disk', '20');
    await pick(tester, 'profile', 'lan');
    expect(inField('network', 'As in the profile'), findsOneWidget);
    await pick(tester, 'network', 'net0');
    await tap(tester, 'submit');
    expect(hub.sent('POST', createA).single.json, {
      'kind': 'image',
      'name': 'vm1',
      'type': 'vm',
      'alias': 'alpine/3.22/default',
      'cpus': 2,
      'memory_mib': 512,
      'disk_gib': 20,
      'profile': 'lan',
      'network': 'net0',
    });
    await jobEnds(tester, events);
    expect(openedInstance(tester).instance.name, 'vm1');
  });

  testWidgets('errors_show_after_create', (tester) async {
    final hub = createHub();
    await openCreate(tester, hub);
    await mode(tester, 'Linux container');
    // Not read as 15.
    await type(tester, 'memory', '1.5');
    expect(find.text('Pick an image.'), findsNothing);
    await tap(tester, 'submit');
    expect(find.text('Pick an image.'), findsOneWidget);
    expect(find.text('A whole number from 1 to 1024.'), findsOneWidget);
    expect(find.textContaining('1 to 59 letters'), findsOneWidget);
    expect(hub.sent('POST', createA), isEmpty);
  });

  testWidgets('vm_is_off_with_the_reason', (tester) async {
    final hub = createHub()..reply('GET', optionsA, hostOptions(noVms: noKvm));
    await openCreate(tester, hub);
    expect(find.textContaining(noKvm), findsOneWidget);
    await mode(tester, 'Virtual machine');
    expect(picked(tester), 'App image (OCI)');
    await mode(tester, 'Linux container');
    expect(find.textContaining(noKvm), findsOneWidget);
    await mode(tester, 'Virtual machine');
    expect(picked(tester), 'Linux container');
  });

  testWidgets('changing_to_a_host_without_vms_says_so', (tester) async {
    final hub = createHub();
    twoOnlineHosts(hub);
    hub
      ..reply('GET', optionsC, hostOptions(noVms: noKvm))
      ..reply(
        'GET',
        imagesC,
        FakeReply(200, [linuxImage('Debian', 'trixie', version: '13')]),
      );
    await openCreate(tester, hub);
    await pick(tester, 'host', 'alpha');
    await mode(tester, 'Virtual machine');
    await pickImage(tester, 'Debian 13 (trixie)');
    await type(tester, 'cpus', '2');
    expect(find.textContaining('Changed to'), findsNothing);

    await pick(tester, 'host', 'gamma');
    expect(picked(tester), 'Linux container');
    const why = "Changed to Linux container, because gamma can't run VMs.";
    expect(find.text(why), findsOneWidget);
    expect(find.textContaining(noKvm), findsOneWidget);
    expect(inField('linux-image', 'Debian 13 (trixie)'), findsOneWidget);
    expect(typed(tester, 'cpus'), '2');

    // It is about that change only.
    await pick(tester, 'host', 'alpha');
    expect(picked(tester), 'Linux container');
    expect(find.text(why), findsNothing);
    expect(find.textContaining(noKvm), findsNothing);
  });

  testWidgets('another_host_clears_what_it_lacks', (tester) async {
    final hub = createHub();
    twoOnlineHosts(hub);
    hub
      ..reply(
        'GET',
        optionsA,
        hostOptions(profiles: ['default', 'lan'], networks: ['net0']),
      )
      ..reply('GET', imagesC, FakeReply(200, [linuxImage('Alpine', '3.22')]));
    await openCreate(tester, hub);
    await type(tester, 'name', 'web1');
    await mode(tester, 'Linux container');
    await pick(tester, 'host', 'alpha');
    await pickImage(tester, 'Debian 13 (trixie)');
    await pick(tester, 'profile', 'lan');
    await pick(tester, 'network', 'net0');
    await type(tester, 'disk', '5');

    await pick(tester, 'host', 'gamma');
    expect(inField('linux-image', 'Debian 13 (trixie)'), findsNothing);
    expect(inField('profile', 'default'), findsOneWidget);
    expect(inField('network', 'As in the profile'), findsOneWidget);
    expect(typed(tester, 'disk'), '5');
    expect(typed(tester, 'name'), 'web1');
  });

  testWidgets('search_finds_by_name_and_number', (tester) async {
    await openCreate(tester, createHub());
    await mode(tester, 'Linux container');
    await openPicker(tester);
    expect(rows(tester), [
      'Alpine 3.22',
      'Alpine 3.22, tinycloud',
      'Debian 13 (trixie)',
    ]);
    await type(tester, 'image-search', 'deb 13');
    expect(rows(tester), ['Debian 13 (trixie)']);
    await type(tester, 'image-search', 'TRIXIE');
    expect(rows(tester), ['Debian 13 (trixie)']);
    await type(tester, 'image-search', 'deb 12');
    expect(rows(tester), isEmpty);
    expect(find.text('No image found.'), findsOneWidget);
    await tap(tester, 'image-close');
    await tester.pumpAndSettle();
    expect(field('image-search'), findsNothing);
    expect(inField('linux-image', 'Debian 13 (trixie)'), findsNothing);
  });

  testWidgets('the_picker_works_from_the_keyboard', (tester) async {
    await openCreate(tester, createHub());
    await mode(tester, 'Linux container');
    // From Name, the field before it.
    await tester.tap(field('name'));
    await tester.pump();
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(field('image-search'), findsOneWidget);

    // Enter takes the only one left, not one of many.
    await type(tester, 'image-search', 'alpine');
    await tester.testTextInput.receiveAction(TextInputAction.search);
    await tester.pumpAndSettle();
    expect(field('image-search'), findsOneWidget);
    await type(tester, 'image-search', 'deb');
    await tester.testTextInput.receiveAction(TextInputAction.search);
    await tester.pumpAndSettle();
    expect(field('image-search'), findsNothing);
    expect(inField('linux-image', 'Debian 13 (trixie)'), findsOneWidget);

    // Back on the field; into the list with Tab.
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(inField('linux-image', 'Alpine 3.22'), findsOneWidget);
  });

  testWidgets('the_list_opens_at_the_picked_image', (tester) async {
    final hub = createHub()..reply('GET', imagesA, manyImages());
    await openCreate(tester, hub);
    await mode(tester, 'Linux container');
    await openPicker(tester);
    await type(tester, 'image-search', '3.30');
    await tester.tap(imageRows);
    await tester.pumpAndSettle();

    await openPicker(tester);
    final row = find.widgetWithText(ListTile, 'Alpine 3.30');
    expect(row.hitTestable(), findsOneWidget);
    // On from there, not from the top.
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
    await tester.pumpAndSettle();
    expect(hasFocus(tester, 'Alpine 3.30'), isTrue);
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(inField('linux-image', 'Alpine 3.31'), findsOneWidget);
  });

  testWidgets('arrow_down_goes_from_the_search_to_the_list', (tester) async {
    await openCreate(tester, createHub());
    await mode(tester, 'Linux container');
    await openPicker(tester);
    // Nothing to go to.
    await type(tester, 'image-search', 'zz');
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
    await type(tester, 'image-search', 'deb');
    await tester.pumpAndSettle();
    expect(hasFocus(tester, 'Debian 13 (trixie)'), isFalse);
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
    await tester.pumpAndSettle();
    expect(hasFocus(tester, 'Debian 13 (trixie)'), isTrue);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(inField('linux-image', 'Debian 13 (trixie)'), findsOneWidget);
  });

  testWidgets('two_taps_on_create_send_one', (tester) async {
    final hub = createHub();
    final events = await openCreate(tester, hub);
    await fillBasics(tester);
    await tester.ensureVisible(field('submit'));
    await tester.pump();
    // Both before the next frame, which turns the button off.
    await tester.tap(field('submit'));
    await tester.tap(field('submit'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 400));
    expect(hub.sent('POST', createA), hasLength(1));
    await jobEnds(tester, events);
  });

  testWidgets('another_mode_starts_without_the_last_ones_errors', (
    tester,
  ) async {
    final events = await openCreate(tester, createHub());
    await fillBasics(tester);
    await tap(tester, 'submit');
    await jobEnds(tester, events, "created, but it didn't start: no such file");
    expect(field('open-instance'), findsOneWidget);

    await mode(tester, 'Linux container');
    expect(find.textContaining("didn't start"), findsNothing);
    expect(field('open-instance'), findsNothing);
    expect(find.text('Pick an image.'), findsNothing);
    await tap(tester, 'submit');
    expect(find.text('Pick an image.'), findsOneWidget);
  });

  testWidgets('a_screen_reader_hears_the_field', (tester) async {
    final semantics = tester.ensureSemantics();
    await openCreate(tester, createHub());
    await mode(tester, 'Linux container');
    await pickImage(tester, 'Debian 13 (trixie)');
    expect(
      tester.getSemantics(field('linux-image')),
      isSemantics(
        label: 'Image\nDebian 13 (trixie)',
        isButton: true,
        isEnabled: true,
        hasTapAction: true,
      ),
    );
    semantics.dispose();
  });

  testWidgets('mode_filters_the_images', (tester) async {
    await openCreate(tester, createHub());
    await mode(tester, 'Virtual machine');
    await openPicker(tester);
    expect(rows(tester), [
      'Alpine 3.22',
      'Debian 13 (trixie)',
      'Ubuntu 24.04 (noble), desktop',
    ]);
    await tester.tap(find.text('Debian 13 (trixie)'));
    await tester.pumpAndSettle();
    // Good for both.
    await mode(tester, 'Linux container');
    expect(inField('linux-image', 'Debian 13 (trixie)'), findsOneWidget);
    await pickImage(tester, 'Alpine 3.22, tinycloud');
    await mode(tester, 'Virtual machine');
    expect(inField('linux-image', 'Alpine 3.22, tinycloud'), findsNothing);
  });

  testWidgets('no_image_for_the_type_says_so', (tester) async {
    final hub = createHub()
      ..reply(
        'GET',
        imagesA,
        FakeReply(200, [linuxImage('Alpine', '3.22', vm: false)]),
      );
    await openCreate(tester, hub);
    await mode(tester, 'Virtual machine');
    // Nor does an error take its place.
    await tap(tester, 'submit');
    expect(find.text('Pick an image.'), findsNothing);
    expect(find.text('No image fits this host and type.'), findsOneWidget);
    await openPicker(tester);
    expect(field('image-search'), findsNothing);
  });

  testWidgets('image_list_failure_leaves_oci_alone', (tester) async {
    final hub = createHub()
      ..reply(
        'GET',
        imagesA,
        FakeReply.error(502, 'registry_error', 'no image list'),
      );
    final events = await openCreate(tester, hub);
    await mode(tester, 'Linux container');
    expect(find.textContaining('no image list'), findsOneWidget);
    expect(canCreate(tester), isFalse);

    await mode(tester, 'App image (OCI)');
    expect(find.textContaining('no image list'), findsNothing);
    await fillBasics(tester);
    await tap(tester, 'submit');
    expect(hub.sent('POST', createA), hasLength(1));
    await jobEnds(tester, events);
    expect(openedInstance(tester).instance.name, 'app');
  });

  testWidgets('retry_reads_the_images_again', (tester) async {
    final hub = createHub()
      ..reply(
        'GET',
        imagesA,
        FakeReply.error(502, 'registry_error', 'no image list'),
      );
    await openCreate(tester, hub);
    await mode(tester, 'Linux container');
    await type(tester, 'name', 'web1');
    await type(tester, 'cpus', '2');

    final reply = Completer<void>();
    hub
      ..reply('GET', imagesA, FakeReply(200, [linuxImage('Alpine', '3.22')]))
      ..hold('GET', imagesA, reply.future);
    await tap(tester, 'retry-images');
    // It can take 20 s, so it shows that it is at it.
    expect(find.text('Reading the image list…'), findsOneWidget);
    expect(find.textContaining('no image list'), findsNothing);
    reply.complete();
    await tester.pumpAndSettle();
    expect(find.text('Reading the image list…'), findsNothing);
    expect(hub.sent('GET', imagesA), hasLength(2));
    expect(typed(tester, 'name'), 'web1');
    expect(typed(tester, 'cpus'), '2');
    await pickImage(tester, 'Alpine 3.22');
    expect(canCreate(tester), isTrue);
  });

  testWidgets('options_failure_offers_a_retry_here_too', (tester) async {
    final hub = createHub()
      ..reply(
        'GET',
        optionsA,
        FakeReply.error(502, 'incus_error', 'no profiles today'),
      );
    await openCreate(tester, hub);
    await mode(tester, 'Linux container');
    expect(find.textContaining('no profiles today'), findsOneWidget);
    expect(canCreate(tester), isFalse);
    hub.reply('GET', optionsA, hostOptions(profiles: ['default', 'lan']));
    await tap(tester, 'retry-options');
    await tester.pumpAndSettle();
    expect(find.textContaining('no profiles today'), findsNothing);
    await pick(tester, 'profile', 'lan');
    expect(canCreate(tester), isTrue);
  });

  testWidgets('a_late_reply_of_an_earlier_host_changes_nothing', (
    tester,
  ) async {
    final late = Completer<void>();
    final hub = createHub();
    twoOnlineHosts(hub);
    hub
      ..hold('GET', imagesA, late.future)
      ..hold('GET', optionsA, late.future)
      ..reply('GET', optionsA, hostOptions(noVms: noKvm))
      ..reply('GET', imagesC, FakeReply(200, [linuxImage('Fedora', '43')]));
    await openCreate(tester, hub);
    await mode(tester, 'Virtual machine');
    await pick(tester, 'host', 'alpha');
    expect(canCreate(tester), isFalse);
    await pick(tester, 'host', 'gamma');
    await pickImage(tester, 'Fedora 43');
    late.complete();
    await tester.pumpAndSettle();
    expect(picked(tester), 'Virtual machine');
    expect(find.textContaining(noKvm), findsNothing);
    expect(inField('linux-image', 'Fedora 43'), findsOneWidget);
    await openPicker(tester);
    expect(rows(tester), ['Fedora 43']);
  });

  testWidgets('an_offline_host_keeps_what_was_typed', (tester) async {
    final hub = createHub()
      ..reply(
        'POST',
        createA,
        FakeReply.error(409, 'host_offline', 'the host is not online'),
      );
    final events = await openCreate(tester, hub);
    await mode(tester, 'Linux container');
    await type(tester, 'name', 'web1');
    await pickImage(tester, 'Debian 13 (trixie)');
    await type(tester, 'cpus', '2');
    events.emit({
      'type': 'host.status',
      'host_id': 'h-a',
      'status': {'state': 'offline', 'last_seen': fiveMinutesAgo()},
    });
    await deliver(tester);
    await tester.pumpAndSettle();
    expect(find.text('alpha (offline)'), findsOneWidget);
    expect(picked(tester), 'Linux container');
    await tap(tester, 'submit');
    await tester.pumpAndSettle();
    expect(find.text('the host is not online'), findsOneWidget);
    expect(typed(tester, 'name'), 'web1');
    expect(typed(tester, 'cpus'), '2');
    expect(inField('linux-image', 'Debian 13 (trixie)'), findsOneWidget);
  });

  testWidgets('a_profile_with_host_access_asks_for_a_code', (tester) async {
    var creates = 0;
    final hub = createHub()
      ..on('POST', createA, (_) {
        return ++creates == 1
            ? FakeReply.error(403, 'reauth_required', 'enter a fresh code')
            : const FakeReply(202, {'job_id': 'c1'});
      })
      ..reply('POST', reauth, const FakeReply(204));
    final events = await openCreate(tester, hub);
    await mode(tester, 'Linux container');
    await type(tester, 'name', 'web1');
    await pickImage(tester, 'Debian 13 (trixie)');
    await tap(tester, 'submit');
    expect(find.text('This profile gives access to the host.'), findsOneWidget);
    await type(tester, 'code', '222222');
    await tap(tester, 'confirm-code');
    expect(creates, 2);
    await jobEnds(tester, events);
    expect(openedInstance(tester).instance.name, 'web1');
  });

  testWidgets('the_cloud_alias_is_sent', (tester) async {
    final hub = createHub();
    final events = await openCreate(tester, hub);
    await mode(tester, 'Linux container');
    expect(cloudInit(tester).onChanged, isNull);
    await type(tester, 'name', 'web1');
    await pickImage(tester, 'Debian 13 (trixie)');
    expect(cloudInit(tester).value, isFalse);
    expect(field('ci-user'), findsNothing);
    await tap(tester, 'cloud-init');
    expect(typed(tester, 'ci-yaml'), '#cloud-config\n');
    await type(tester, 'ci-user', 'harumi');
    await tap(tester, 'submit');
    expect(hub.sent('POST', createA).single.json, {
      'kind': 'image',
      'name': 'web1',
      'type': 'container',
      'alias': 'debian/trixie/cloud',
      'profile': 'default',
      'user_data': '#cloud-config\nuser:\n  name: harumi\n',
    });
    await jobEnds(tester, events);
  });

  testWidgets('the_settings_fit_the_picked_image', (tester) async {
    await openCreate(tester, createHub());
    await mode(tester, 'Linux container');
    await pickImage(tester, 'Debian 13 (trixie)');
    await tap(tester, 'cloud-init');
    for (final (image, has, hasNot) in [
      ('Debian 13 (trixie)', 'apt', 'apk_repos'),
      ('Alpine 3.22', 'apk_repos', 'apt'),
    ]) {
      await pickImage(tester, image);
      final editor = tester.widget<CloudInitEditor>(
        find.byType(CloudInitEditor),
      );
      expect(editor.target?.arch, 'aarch64');
      await tap(tester, 'ci-add-setting');
      await tester.pumpAndSettle();
      expect(field('setting-$has'), findsOneWidget);
      expect(field('setting-$hasNot'), findsNothing);
      await tap(tester, 'setting-close');
      await tester.pumpAndSettle();
    }
  });

  testWidgets('switched_off_the_text_is_kept_and_not_sent', (tester) async {
    final hub = createHub();
    final events = await openCreate(tester, hub);
    await mode(tester, 'Linux container');
    await type(tester, 'name', 'web1');
    await pickImage(tester, 'Debian 13 (trixie)');
    await tap(tester, 'cloud-init');
    await type(tester, 'ci-yaml', 'half');
    // Another mode and image, and back.
    await mode(tester, 'App image (OCI)');
    await mode(tester, 'Virtual machine');
    expect(typed(tester, 'ci-yaml'), 'half');
    await tap(tester, 'cloud-init');
    await pickImage(tester, 'Alpine 3.22');
    await tap(tester, 'submit');
    final sent = hub.sent('POST', createA).single.json! as Map;
    expect(sent['alias'], 'alpine/3.22/default');
    expect(sent, isNot(contains('user_data')));
    await tap(tester, 'cloud-init');
    expect(typed(tester, 'ci-yaml'), 'half');
    await jobEnds(tester, events);
  });

  testWidgets('an_image_without_cloud_init_turns_it_off_and_keeps_the_text', (
    tester,
  ) async {
    const none = 'This image has no version with cloud-init.';
    final hub = createHub();
    twoOnlineHosts(hub);
    hub
      ..reply(
        'GET',
        imagesA,
        FakeReply(200, [
          linuxImage('Alpine', '3.22', cloud: false),
          linuxImage('Debian', 'trixie', version: '13'),
        ]),
      )
      ..reply(
        'GET',
        imagesC,
        FakeReply(200, [
          linuxImage('Debian', 'trixie', version: '13', cloud: false),
        ]),
      );
    await openCreate(tester, hub);
    await mode(tester, 'Linux container');
    await pick(tester, 'host', 'alpha');
    await pickImage(tester, 'Debian 13 (trixie)');
    await tap(tester, 'cloud-init');
    await type(tester, 'ci-user', 'harumi');
    expect(find.text(none), findsNothing);

    await pickImage(tester, 'Alpine 3.22');
    expect(find.text(none), findsOneWidget);
    expect(cloudInit(tester).value, isFalse);
    expect(cloudInit(tester).onChanged, isNull);
    expect(field('ci-yaml'), findsNothing);

    await pickImage(tester, 'Debian 13 (trixie)');
    expect(find.text(none), findsNothing);
    await tap(tester, 'cloud-init');
    expect(typed(tester, 'ci-user'), 'harumi');

    // The same row, but another host's has none.
    await pick(tester, 'host', 'gamma');
    expect(inField('linux-image', 'Debian 13 (trixie)'), findsOneWidget);
    expect(cloudInit(tester).value, isFalse);
    expect(find.text(none), findsOneWidget);
  });

  testWidgets('a_cleared_image_leaves_cloud_init_on', (tester) async {
    final hub = createHub();
    twoOnlineHosts(hub);
    hub.reply('GET', imagesC, FakeReply(200, [linuxImage('Alpine', '3.22')]));
    await openCreate(tester, hub);
    await mode(tester, 'Linux container');
    await pick(tester, 'host', 'alpha');
    await pickImage(tester, 'Debian 13 (trixie)');
    await tap(tester, 'cloud-init');
    await type(tester, 'ci-user', 'harumi');
    await pick(tester, 'host', 'gamma');
    expect(inField('linux-image', 'Debian 13 (trixie)'), findsNothing);
    expect(typed(tester, 'ci-user'), 'harumi');
    await pickImage(tester, 'Alpine 3.22');
    expect(typed(tester, 'ci-user'), 'harumi');
  });

  testWidgets('a_header_alone_is_not_sent', (tester) async {
    final hub = createHub();
    final events = await openCreate(tester, hub);
    await mode(tester, 'Linux container');
    await type(tester, 'name', 'web1');
    await pickImage(tester, 'Debian 13 (trixie)');
    await tap(tester, 'cloud-init');
    await tap(tester, 'submit');
    final sent = hub.sent('POST', createA).single.json! as Map;
    expect(sent['alias'], 'debian/trixie/cloud');
    expect(sent, isNot(contains('user_data')));
    await jobEnds(tester, events);
  });

  testWidgets('create_checks_the_text', (tester) async {
    final hub = createHub();
    final events = await openCreate(tester, hub);
    await mode(tester, 'Linux container');
    await type(tester, 'name', 'web1');
    await pickImage(tester, 'Debian 13 (trixie)');
    await tap(tester, 'cloud-init');
    await type(tester, 'ci-yaml', 'packages: [git]\n');
    final why = find.textContaining('The first line must be #cloud-config,');
    expect(why, findsNothing);
    await tap(tester, 'submit');
    expect(why, findsOneWidget);
    expect(hub.sent('POST', createA), isEmpty);
    await type(tester, 'ci-yaml', '#cloud-config\npackages: [git]\n');
    expect(why, findsNothing);
    await tap(tester, 'submit');
    expect(hub.sent('POST', createA), hasLength(1));
    await jobEnds(tester, events);
  });

  testWidgets('success_says_that_setup_goes_on', (tester) async {
    const goesOn =
        'Cloud-init is still setting up web1. `cloud-init status --wait` in '
        'the Terminal shows when it is done.';
    final hub = createHub();
    final events = await openCreate(tester, hub);
    await mode(tester, 'Linux container');
    await type(tester, 'name', 'web1');
    await pickImage(tester, 'Debian 13 (trixie)');
    await tap(tester, 'cloud-init');
    await tap(tester, 'submit');
    // What was sent counts, not what is changed while the job runs.
    await tap(tester, 'cloud-init');
    expect(find.text(goesOn), findsNothing);
    await jobEnds(tester, events);
    expect(openedInstance(tester).instance.name, 'web1');
    expect(find.text(goesOn), findsOneWidget);
  });

  testWidgets('without_cloud_init_success_says_nothing', (tester) async {
    final events = await openCreate(tester, createHub());
    await mode(tester, 'Linux container');
    await type(tester, 'name', 'web1');
    await pickImage(tester, 'Debian 13 (trixie)');
    await tap(tester, 'submit');
    await jobEnds(tester, events);
    expect(openedInstance(tester).instance.name, 'web1');
    expect(find.byType(SnackBar), findsNothing);
  });

  testWidgets('another_tab_does_not_go_back_to_the_name', (tester) async {
    await openCreate(tester, createHub(), size: narrow);
    await mode(tester, 'Linux container');
    await pickImage(tester, 'Debian 13 (trixie)');
    await tap(tester, 'cloud-init');
    await type(tester, 'name', 'web1');
    await tap(tester, 'ci-tab-yaml');
    await type(tester, 'ci-yaml', '#cloud-config\npackages: [git]\n');
    await tap(tester, 'ci-tab-fields');
    await tester.pumpAndSettle();
    // That would scroll up to it and open the keyboard.
    final name = find.descendant(
      of: field('name'),
      matching: find.byType(EditableText),
    );
    expect(tester.widget<EditableText>(name).focusNode.hasFocus, isFalse);
    expect(typed(tester, 'ci-packages.0'), 'git');
  });

  testWidgets('the_page_is_wider_with_cloud_init', (tester) async {
    await openCreate(tester, createHub());
    double width() => tester.getSize(field('mode')).width;
    await mode(tester, 'Linux container');
    await pickImage(tester, 'Debian 13 (trixie)');
    expect(width(), 720);
    await tap(tester, 'cloud-init');
    expect(width(), 1080);
    expect(field('ci-user'), findsOneWidget);
    expect(field('ci-yaml'), findsOneWidget);
    await mode(tester, 'App image (OCI)');
    expect(width(), 720);
  });

  testWidgets('the_picker_fills_a_phone_on_its_side', (tester) async {
    const onItsSide = Size(900, 400);
    await openCreate(tester, createHub(), size: onItsSide);
    await mode(tester, 'Linux container');
    await openPicker(tester);
    expect(tester.getSize(find.byType(Dialog)), onItsSide);
    expect(tester.getSize(imageList).height, greaterThan(300));
  });

  testWidgets('phone_layout_fits', (tester) async {
    final long = 'a-very-long-name-' * 4;
    final hub = createHub()
      ..reply(
        'GET',
        optionsA,
        hostOptions(
          noVms: 'The reason of a host can be long. ' * 5,
          profiles: ['default', long],
          networks: ['${long}net'],
        ),
      )
      ..reply(
        'GET',
        imagesA,
        FakeReply(200, [
          linuxImage(long, long, version: '13'),
          for (var i = 0; i < 40; i++) linuxImage('Alpine', '3.$i'),
        ]),
      );
    await openCreate(tester, hub, size: narrow);
    await mode(tester, 'Linux container');
    await openPicker(tester);
    // The whole screen, also with the keyboard open.
    expect(tester.getSize(find.byType(Dialog)), narrow);
    tester.view.viewInsets = const FakeViewPadding(bottom: 350);
    await tester.pumpAndSettle();
    expect(tester.takeException(), isNull);
    expect(tester.getBottomLeft(imageList).dy, lessThanOrEqualTo(450));
    tester.view.resetViewInsets();
    await tester.pumpAndSettle();
    await tester.tap(imageRows.first);
    await tester.pumpAndSettle();
    await pick(tester, 'profile', long);
    await pick(tester, 'network', '${long}net');
    await tap(tester, 'cloud-init');
    await type(tester, 'ci-user', long);
    // With every error showing, too.
    for (final key in ['cpus', 'memory', 'disk']) {
      await type(tester, key, 'x');
    }
    await tap(tester, 'submit');
    expect(find.textContaining('A whole number from'), findsNWidgets(3));
    expect(tester.takeException(), isNull);
  });

  testWidgets('create_with_invalid_fields_shows_summary_near_button', (
    tester,
  ) async {
    await openCreate(tester, createHub(), size: narrow);
    await mode(tester, 'Linux container');
    await pickImage(tester, 'Debian 13 (trixie)');
    await tap(tester, 'cloud-init');
    await tap(tester, 'submit');
    expect(field('form-errors'), findsOneWidget);
    expect(tester.widget<Text>(field('form-errors')).data, contains('Name'));
  });

  testWidgets('expired_session_keeps_the_create_form_draft', (tester) async {
    final hub = createHub()
      ..reply(
        'POST',
        createA,
        const FakeReply(401, {
          'error': {'code': 'unauthorized', 'message': 'Expired'},
        }),
      );
    await openCreate(tester, hub);
    await mode(tester, 'Linux container');
    await type(tester, 'name', 'web1');
    await pickImage(tester, 'Debian 13 (trixie)');
    await tap(tester, 'cloud-init');
    await type(tester, 'ci-user', 'harumi');
    await tap(tester, 'submit');
    await tester.pumpAndSettle();

    // Signed out: sign back in and return to /create.
    expect(find.text('Sign in'), findsOneWidget);
    hub
      ..reply(
        'POST',
        '/api/v1/auth/login',
        const FakeReply(200, {
          'token': 'tok-2',
          'user': {'id': 1, 'username': 'owner'},
        }),
      )
      ..reply(
        'GET',
        '/api/v1/auth/me',
        const FakeReply(200, {'id': 1, 'username': 'owner'}),
      );
    await signIn(tester);

    expect(picked(tester), 'Linux container');
    expect(typed(tester, 'name'), 'web1');
    expect(typed(tester, 'ci-user'), 'harumi');
  });

  testWidgets('expired_session_keeps_the_draft_after_a_failed_create', (
    tester,
  ) async {
    final hub = createHub();
    final events = await openCreate(tester, hub);
    await fillBasics(tester);
    await tap(tester, 'submit');
    await jobEnds(tester, events, "image not found, or it's private");

    // Corrected, but the session has expired meanwhile.
    await type(tester, 'image', 'redis');
    hub
      ..reply(
        'POST',
        createA,
        FakeReply.error(401, 'unauthorized', 'session expired'),
      )
      ..reply(
        'POST',
        '/api/v1/auth/login',
        const FakeReply(200, {
          'user': {'id': 1, 'username': 'owner'},
        }),
      );
    await tap(tester, 'submit');
    await tester.pumpAndSettle();
    await signIn(tester);

    expect(typed(tester, 'name'), 'app');
    expect(typed(tester, 'image'), 'redis');
  });

  testWidgets('snippet_load_disables_create_while_loading', (tester) async {
    final load = Completer<void>();
    final hub = createHub()
      ..reply(
        'GET',
        '/api/v1/cloud-init/snippets',
        const FakeReply(200, [
          {'id': 1, 'name': 'base', 'updated_at': 100},
        ]),
      )
      ..reply(
        'GET',
        '/api/v1/cloud-init/snippets/1',
        const FakeReply(200, {
          'id': 1,
          'name': 'base',
          'text': '#cloud-config\npackages: [git]\n',
          'updated_at': 100,
        }),
      )
      ..hold('GET', '/api/v1/cloud-init/snippets/1', load.future);
    await openCreate(tester, hub);
    await mode(tester, 'Linux container');
    await type(tester, 'name', 'web1');
    await pickImage(tester, 'Debian 13 (trixie)');
    await tap(tester, 'cloud-init');
    await tap(tester, 'snippet-load');
    await tester.tap(find.text('base'));
    await tester.pump();

    expect(tester.widget<FilledButton>(field('submit')).onPressed, isNull);
    load.complete();
    await tester.pumpAndSettle();
    expect(tester.widget<FilledButton>(field('submit')).onPressed, isNotNull);
  });

  testWidgets('leaving_create_during_snippet_load_does_not_throw', (
    tester,
  ) async {
    final load = Completer<void>();
    final hub = createHub()
      ..reply(
        'GET',
        '/api/v1/cloud-init/snippets',
        const FakeReply(200, [
          {'id': 1, 'name': 'base', 'updated_at': 100},
        ]),
      )
      ..reply(
        'GET',
        '/api/v1/cloud-init/snippets/1',
        const FakeReply(200, {
          'id': 1,
          'name': 'base',
          'text': '#cloud-config\npackages: [git]\n',
          'updated_at': 100,
        }),
      )
      ..hold('GET', '/api/v1/cloud-init/snippets/1', load.future);
    await openCreate(tester, hub);
    await mode(tester, 'Linux container');
    await pickImage(tester, 'Debian 13 (trixie)');
    await tap(tester, 'cloud-init');
    await tap(tester, 'snippet-load');
    await tester.tap(find.text('base'));
    await tester.pump();

    // Navigate away while the snippet fetch is still in flight.
    await tester.tap(find.text('Instances'));
    await tester.pumpAndSettle();
    load.complete();
    await tester.pumpAndSettle();
    expect(tester.takeException(), isNull);
  });

  testWidgets('oci_profile_reauth_reason_mentions_profile', (tester) async {
    final hub = createHub()
      ..reply(
        'POST',
        createA,
        const FakeReply(403, {
          'error': {'code': 'reauth_required', 'message': 'Fresh TOTP needed'},
        }),
      );
    await openCreate(tester, hub);
    await fillBasics(tester);
    await tap(tester, 'submit');
    await tester.pump();
    await tester.pump();
    expect(
      find.descendant(
        of: find.byType(AlertDialog),
        matching: find.textContaining('profile'),
      ),
      findsOneWidget,
    );
  });
}
