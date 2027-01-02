import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_events.dart';
import '../../support/fake_hub.dart';
import '../../support/harness.dart';

const web = '/api/v1/hosts/h-a/instances/web1';
const old = '/api/v1/hosts/h-a/instances/web1-old';
const list = '/api/v1/instances';
const images = '/api/v1/hosts/h-a/images';
const localImages = '/api/v1/hosts/h-a/local-images';
const rebuild = '$web/rebuild';
const rollback = '$web/oci/rollback';
final print = '7' * 64;

Map<String, Object?> web1({
  String kind = 'container',
  String status = 'Running',
  String? previousOf,
  String? newFor,
}) => instance(
  'h-a',
  'alpha',
  'web1',
  kind: kind,
  status: status,
  previousOf: previousOf,
  newFor: newFor,
);

Map<String, Object?> web1Old({String kind = 'container'}) => instance(
  'h-a',
  'alpha',
  'web1-old',
  kind: kind,
  status: 'Stopped',
  previousOf: 'web1',
);

List<Map<String, Object?>> madeFrom(
  String variant, {
  String release = 'trixie',
  bool userData = false,
}) => [
  for (final (key, value) in [
    ('image.os', 'Debian'),
    ('image.release', release),
    ('image.variant', variant),
    if (userData) ('cloud-init.user-data', '#cloud-config\n'),
  ])
    {'key': key, 'value': value},
];

Map<String, Object?> localImage(
  String alias, {
  String type = 'container',
  bool oci = false,
}) => {
  'fingerprint': print,
  'project': 'default',
  'aliases': [alias],
  'description': '',
  'kind': type,
  'oci': oci,
  'architecture': 'aarch64',
  'size': 1 << 20,
  'created_at': 1797742800,
  'cached': false,
  'cloud_init': false,
};

FakeHub hubWith(
  Map<String, Object?> summary, {
  bool kept = false,
  List<Map<String, Object?>>? config,
  String? ociImage,
}) => signedInHub()
  ..reply(
    'GET',
    list,
    FakeReply(200, [
      summary,
      if (kept) web1Old(kind: summary['kind']! as String),
    ]),
  )
  ..reply(
    'GET',
    web,
    FakeReply(
      200,
      instanceDetail(
        summary,
        config: config ?? madeFrom('default'),
        ociImage: ociImage,
      ),
    ),
  )
  ..reply('GET', old, FakeReply(200, instanceDetail(web1Old())))
  ..reply(
    'GET',
    images,
    FakeReply(200, [
      linuxImage('Alpine', '3.22', cloud: false),
      linuxImage('Debian', 'trixie', version: '13'),
    ]),
  )
  ..reply('GET', localImages, FakeReply(200, [localImage('golden')]))
  ..reply('POST', rebuild, const FakeReply(202, {'job_id': 'b'}))
  ..reply('POST', rollback, const FakeReply(202, {'job_id': 'r'}));

Finder key(String value) => find.byKey(ValueKey(value));

Future<FakeEvents> openPage(
  WidgetTester tester,
  FakeHub hub, {
  String name = 'web1',
  Size size = wide,
}) async {
  final events = FakeEvents();
  await pumpApp(tester, hub: hub, events: events, size: size);
  await tester.tap(key('open:h-a/$name'));
  await tester.pumpAndSettle();
  return events;
}

Future<void> openMenu(WidgetTester tester, {String name = 'web1'}) async {
  await tester.tap(key('more:h-a/$name'));
  await tester.pumpAndSettle();
}

Future<void> openDialog(WidgetTester tester) async {
  await openMenu(tester);
  await tester.tap(key('rebuild:h-a/web1'));
  await tester.pumpAndSettle();
}

Future<void> pick(WidgetTester tester, String title) async {
  await tester.tap(key('rebuild-image'));
  await tester.pumpAndSettle();
  await tester.tap(find.text(title).last);
  await tester.pumpAndSettle();
}

Future<void> typeName(WidgetTester tester, [String name = 'web1']) async {
  await tester.enterText(key('rebuild-name'), name);
  await tester.pump();
}

Future<void> tap(WidgetTester tester, String value) async {
  await tester.ensureVisible(key(value));
  await tester.tap(key(value));
  // Not pumpAndSettle: a spinner may be turning.
  await tester.pump(const Duration(milliseconds: 500));
}

Future<void> jobEnds(
  WidgetTester tester,
  FakeEvents events,
  String id, [
  String? failure,
]) async {
  events.emit({
    'type': 'job.updated',
    'job': {
      'id': id,
      'kind': 'x',
      'host_id': 'h-a',
      'state': failure == null ? 'success' : 'failure',
      'message': ?failure,
    },
  });
  await deliver(tester);
  await tester.pumpAndSettle();
}

bool enabled(WidgetTester tester, String value) =>
    tester.widget<ButtonStyleButton>(key(value)).onPressed != null;

void main() {
  for (final (label, summary, there) in [
    ('a container', web1(), true),
    ('a VM', web1(kind: 'vm'), true),
    ('an OCI container', web1(kind: 'oci'), false),
    ('a kept version', web1(previousOf: 'db1'), false),
    ('an unfinished version', web1(newFor: 'db1'), false),
  ]) {
    testWidgets('the menu of $label', (tester) async {
      await openPage(tester, hubWith(summary));
      await openMenu(tester);
      expect(key('rebuild:h-a/web1'), there ? findsOneWidget : findsNothing);
    });
  }

  testWidgets('a paused one has to be resumed first', (tester) async {
    await openPage(tester, hubWith(web1(status: 'Frozen')));
    await openMenu(tester);
    final entry = key('rebuild:h-a/web1');
    expect(
      find.descendant(of: entry, matching: find.text('Resume it first')),
      findsOneWidget,
    );
    await tester.tap(entry);
    await tester.pumpAndSettle();
    expect(key('rebuild-image'), findsNothing);
  });

  for (final (label, size) in [('wide', wide), ('narrow', narrow)]) {
    testWidgets('it says what stays, and sends ($label)', (tester) async {
      final hub = hubWith(web1(), config: madeFrom('cloud'));
      final events = await openPage(tester, hub, size: size);
      await openDialog(tester);
      expect(find.text('Rebuild web1?'), findsOneWidget);
      expect(find.text('Debian 13 (trixie)'), findsOneWidget);
      expect(
        find.text(
          'web1 gets a fresh system from this image. Its settings, devices, '
          'volumes and addresses stay, and cloud-init runs again.',
        ),
        findsOneWidget,
      );
      expect(
        find.text(
          'The new one is made first, then web1 is down for a few seconds. '
          'Files outside a volume, and its snapshots, stay in web1-old, which '
          'you can roll back to.',
        ),
        findsOneWidget,
      );
      expect(find.textContaining('This deletes'), findsNothing);
      expect(find.textContaining('no cloud-init'), findsNothing);
      expect(enabled(tester, 'confirm'), isFalse);
      await typeName(tester, 'web');
      expect(enabled(tester, 'confirm'), isFalse);
      await typeName(tester);
      await tap(tester, 'confirm');
      expect(hub.sent('POST', rebuild).single.json, {
        'alias': 'debian/trixie/cloud',
        'local': false,
      });
      expect(find.text('Rebuilding…'), findsOneWidget);
      await jobEnds(tester, events, 'b');
      expect(find.text('Rebuilding…'), findsNothing);
      expect(find.byType(SnackBar), findsNothing);
      expect(tester.takeException(), isNull);
    });
  }

  testWidgets('one without cloud-init keeps an image without it', (
    tester,
  ) async {
    final hub = hubWith(web1());
    final events = await openPage(tester, hub);
    await openDialog(tester);
    expect(find.textContaining('cloud-init'), findsNothing);
    await typeName(tester);
    await tap(tester, 'confirm');
    expect(hub.sent('POST', rebuild).single.json, {
      'alias': 'debian/trixie/default',
      'local': false,
    });
    await jobEnds(tester, events, 'b', 'No space left on device');
    expect(find.text('Rebuild web1: No space left on device'), findsOneWidget);
  });

  testWidgets('an image that is not there any more has to be picked', (
    tester,
  ) async {
    final hub = hubWith(
      web1(),
      config: madeFrom('default', release: 'bullseye'),
    );
    final events = await openPage(tester, hub);
    await openDialog(tester);
    await typeName(tester);
    expect(enabled(tester, 'confirm'), isFalse);
    await pick(tester, 'golden');
    await tap(tester, 'confirm');
    expect(hub.sent('POST', rebuild).single.json, {
      'alias': print,
      'local': true,
    });
    await jobEnds(tester, events, 'b');
  });

  testWidgets('the host\'s images are enough', (tester) async {
    final hub = hubWith(web1())
      ..reply(
        'GET',
        images,
        FakeReply.error(502, 'registry_error', 'no answer'),
      );
    await openPage(tester, hub);
    await openDialog(tester);
    expect(find.textContaining('no answer'), findsOneWidget);
    await pick(tester, 'golden');
    await typeName(tester);
    expect(enabled(tester, 'confirm'), isTrue);
  });

  testWidgets('cloud-init settings that would do nothing are told', (
    tester,
  ) async {
    const why =
        "This image has no cloud-init, so your cloud-init settings won't run.";
    final hub = hubWith(web1(), config: madeFrom('cloud', userData: true));
    await openPage(tester, hub);
    await openDialog(tester);
    expect(find.text(why), findsNothing);
    await pick(tester, 'Alpine 3.22');
    expect(find.text(why), findsOneWidget);
  });

  testWidgets('it says that the kept one is deleted', (tester) async {
    await openPage(tester, hubWith(web1(), kept: true));
    await openDialog(tester);
    expect(
      find.text('This deletes the current web1-old and its snapshots.'),
      findsOneWidget,
    );
  });

  testWidgets('back to the system before', (tester) async {
    final hub = hubWith(web1(), kept: true);
    final events = await openPage(tester, hub);
    expect(key('image-card'), findsNothing);
    expect(find.text('Previous system'), findsOneWidget);
    await tap(tester, 'rollback');
    expect(find.text('Roll web1 back?'), findsOneWidget);
    await tap(tester, 'confirm');
    expect(hub.sent('POST', rollback), hasLength(1));
    expect(find.text('Rolling back…'), findsOneWidget);
    expect(key('rollback'), findsNothing);
    await jobEnds(tester, events, 'r');
    expect(key('rollback'), findsOneWidget);
  });

  testWidgets('the kept one can be restored', (tester) async {
    final hub = hubWith(web1(), kept: true);
    final events = await openPage(tester, hub, name: 'web1-old');
    expect(find.text('Previous system'), findsOneWidget);
    expect(find.text('Restore as web1'), findsOneWidget);
    await tap(tester, 'restore');
    await tap(tester, 'confirm');
    expect(hub.sent('POST', rollback), hasLength(1));
    await jobEnds(tester, events, 'r');
  });

  testWidgets('one cut short can be finished or undone', (tester) async {
    final hub = hubWith(web1(newFor: 'web1'));
    final events = await openPage(tester, hub);
    expect(
      find.text('A rebuild is running, or was cut short.'),
      findsOneWidget,
    );
    await tap(tester, 'rollback');
    expect(find.text('Finish or undo the rebuild of web1?'), findsOneWidget);
    await tap(tester, 'confirm');
    expect(hub.sent('POST', rollback), hasLength(1));
    await jobEnds(tester, events, 'r');
  });

  testWidgets('without a kept one there is no card', (tester) async {
    await openPage(tester, hubWith(web1()));
    expect(find.text('Previous system'), findsNothing);
  });

  testWidgets('an OCI container has only its Image card', (tester) async {
    final hub =
        hubWith(
          web1(kind: 'oci'),
          kept: true,
          ociImage: 'docker.io/library/redis:7',
        )..reply(
          'GET',
          '$web/oci/update-check',
          const FakeReply(200, {
            'image': 'docker.io/library/redis:7',
            'running_digest': 'sha256:a',
            'latest_digest': 'sha256:a',
            'update_available': false,
          }),
        );
    await openPage(tester, hub);
    expect(key('image-card'), findsOneWidget);
    expect(find.text('Previous system'), findsNothing);
  });

  testWidgets('the card is off while the host is offline', (tester) async {
    final events = await openPage(tester, hubWith(web1(), kept: true));
    events.emit({
      'type': 'host.status',
      'host_id': 'h-a',
      'status': {'state': 'offline', 'last_seen': fiveMinutesAgo()},
    });
    await deliver(tester);
    expect(enabled(tester, 'rollback'), isFalse);
    expect(find.text('The host is not online.'), findsOneWidget);
  });
}
