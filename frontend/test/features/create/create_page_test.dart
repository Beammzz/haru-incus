import 'dart:async';

import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:incusui/features/create/widgets/create_page.dart';
import 'package:incusui/features/instances/widgets/detail/instance_detail_page.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_events.dart';
import '../../support/fake_hub.dart';
import '../../support/harness.dart';

const createA = '/api/v1/hosts/h-a/instances';
const reauth = '/api/v1/auth/reauth';

Finder field(String key) => find.byKey(ValueKey(key));

Future<void> tap(WidgetTester tester, String key) async {
  await tester.ensureVisible(field(key));
  await tester.pump();
  await tester.tap(field(key));
  // Not `pumpAndSettle`: a running create may keep something moving.
  await tester.pump();
  await tester.pump(const Duration(milliseconds: 400));
}

Future<void> step(WidgetTester tester, String id) => tap(tester, 'step-$id');

Future<void> type(WidgetTester tester, String key, String text) async {
  await tester.enterText(field(key), text);
  await tester.pump();
}

/// Open the dropdown [key] and take [item].
Future<void> pick(WidgetTester tester, String key, String item) async {
  await tap(tester, key);
  await tester.tap(find.text(item).last);
  await tester.pumpAndSettle();
}

/// The text of the input inside [key].
String typed(WidgetTester tester, String key) => tester
    .widget<EditableText>(
      find.descendant(of: field(key), matching: find.byType(EditableText)),
    )
    .controller
    .text;

bool canCreate(WidgetTester tester) =>
    tester.widget<ButtonStyleButton>(field('submit')).onPressed != null;

/// The hub takes a create and gives job `c1`.
FakeHub createHub() =>
    signedInHub()
      ..reply('POST', createA, const FakeReply(202, {'job_id': 'c1'}));

Future<FakeEvents> openCreate(
  WidgetTester tester,
  FakeHub hub, {
  Size size = wide,
}) async {
  final events = FakeEvents();
  await pumpApp(tester, hub: hub, events: events, size: size);
  await tap(tester, 'create');
  await tester.pumpAndSettle();
  return events;
}

Future<void> fillBasics(WidgetTester tester) async {
  await type(tester, 'name', 'app');
  await step(tester, 'source');
  await type(tester, 'image', 'nginx');
}

Future<void> addHostPath(WidgetTester tester) async {
  await step(tester, 'storage');
  await tap(tester, 'volumes-add');
  await pick(tester, 'volumes.0.kind', 'Host path');
  await type(tester, 'volumes.0.source', '/srv/app');
  await type(tester, 'volumes.0.path', '/data');
}

Future<void> jobEnds(
  WidgetTester tester,
  FakeEvents events, [
  String? failure,
]) async {
  events.emit({
    'type': 'job.updated',
    'job': {
      'id': 'c1',
      'kind': 'instance.create',
      'host_id': 'h-a',
      'state': failure == null ? 'success' : 'failure',
      'message': ?failure,
    },
  });
  await deliver(tester);
  await tester.pumpAndSettle();
}

InstanceDetailPage openedInstance(WidgetTester tester) =>
    tester.widget<InstanceDetailPage>(find.byType(InstanceDetailPage));

/// `alpha` and `gamma`, both online.
void twoOnlineHosts(FakeHub hub) {
  hub
    ..reply(
      'GET',
      '/api/v1/hosts',
      FakeReply(200, [host('h-a', 'alpha'), host('h-c', 'gamma')]),
    )
    ..reply(
      'GET',
      '/api/v1/hosts/h-c/options',
      const FakeReply(200, {
        'pools': ['fast', 'slow'],
        'volumes': <Object>[],
        'vms': true,
        'profiles': ['default'],
        'networks': <Object>[],
      }),
    );
}

void main() {
  testWidgets('create_sends_the_form_and_opens_the_instance', (tester) async {
    final hub = createHub();
    final events = await openCreate(tester, hub);

    // Early Create is disabled until required fields are entered.
    expect(canCreate(tester), isFalse);
    await type(tester, 'name', 'app');
    await tap(tester, 'wizard-next');
    await type(tester, 'image', 'ghcr.io/owner/app:1.2');
    expect(typed(tester, 'image'), 'owner/app');
    expect(typed(tester, 'tag'), '1.2');
    await type(tester, 'entrypoint', '/bin/app');
    expect(canCreate(tester), isTrue);

    // Resources
    await tap(tester, 'wizard-next');
    await type(tester, 'cpus', '0');
    await type(tester, 'memory', '1');

    // Profiles & network (ports)
    await tap(tester, 'wizard-next');
    await tap(tester, 'ports-add');
    await type(tester, 'ports.0.host', '8080');
    await type(tester, 'ports.0.container', '80');

    // Storage & devices (volumes)
    await tap(tester, 'wizard-next');
    await tap(tester, 'volumes-add');
    await type(tester, 'volumes.0.source', 'app-data');
    await type(tester, 'volumes.0.path', '/data');

    // Environment
    await tap(tester, 'wizard-next');
    await tap(tester, 'env-add');
    await type(tester, 'env.0.key', 'TOKEN');
    await type(tester, 'env.0.value', 'a b');

    // Submitting with an invalid CPU count jumps back to Resources and shows it.
    await tap(tester, 'submit');
    expect(find.text('A whole number from 1 to 256.'), findsOneWidget);
    await type(tester, 'cpus', '2');
    await tap(tester, 'submit');

    expect(hub.sent('POST', createA).single.json, {
      'kind': 'oci',
      'name': 'app',
      'registry': 'ghcr.io',
      'image': 'owner/app',
      'tag': '1.2',
      'entrypoint': '/bin/app',
      'cpus': 2,
      'memory_mib': 1024,
      'env': [
        {'key': 'TOKEN', 'value': 'a b'},
      ],
      'ports': [
        {'protocol': 'tcp', 'host': 8080, 'container': 80},
      ],
      'volumes': [
        {
          'kind': 'new',
          'pool': 'default',
          'source': 'app-data',
          'path': '/data',
        },
      ],
    });
    expect(canCreate(tester), isFalse);
    expect(
      find.text('Downloading and creating. This can take a few minutes.'),
      findsOneWidget,
    );

    await jobEnds(tester, events);
    expect(openedInstance(tester).instance, (
      hostId: 'h-a',
      project: 'default',
      name: 'app',
    ));
  });

  for (final (name, gpus, label, note) in [
    (
      'a built-in GPU',
      [
        {'driver': 'msm_dpu', 'renders': true},
      ],
      'Built-in GPU (msm_dpu)',
      null,
    ),
    (
      'only a display',
      [
        {'driver': 'simple-framebuffer', 'renders': false},
      ],
      null,
      'No usable GPU on this host',
    ),
    ('no GPU at all', <Object>[], null, 'No usable GPU on this host'),
  ]) {
    testWidgets('the GPU dialog on a host with $name', (tester) async {
      final hub = createHub()
        ..reply(
          'GET',
          '/api/v1/hosts/h-a/options',
          FakeReply(200, {
            'pools': ['default'],
            'volumes': <Object>[],
            'vms': true,
            'profiles': ['default'],
            'networks': ['incusbr0'],
            'built_in_gpus': gpus,
          }),
        );
      await openCreate(tester, hub);
      await step(tester, 'storage');
      await tap(tester, 'extra-device-add');
      await tap(tester, 'add-extra-gpu');
      expect(find.text('PCI address (optional)'), findsNothing);
      if (label != null) {
        expect(find.text(label), findsOneWidget);
      } else {
        expect(field('device-gpu'), findsNothing);
      }
      if (note != null) expect(find.textContaining(note), findsOneWidget);
      await tap(tester, 'device-save');
      // Added, or refused with the dialog still there.
      expect(field('device-save'), note == null ? findsNothing : findsOne);
    });
  }

  testWidgets('wizard_navigates_and_sends_new_options', (tester) async {
    final hub = createHub()
      ..reply(
        'GET',
        '/api/v1/hosts/h-a/options',
        const FakeReply(200, {
          'pools': ['default'],
          'volumes': <Object>[],
          'vms': true,
          'profiles': ['default', 'lan'],
          'networks': ['incusbr0'],
          'gpus': [
            {'pci': '0000:01:00.0', 'name': 'RTX 4090'},
          ],
        }),
      );
    final events = await openCreate(tester, hub);

    // Step 1: Basics (name + description)
    expect(field('wizard-back'), findsNothing);
    await type(tester, 'name', 'proxy');
    await type(tester, 'description', 'Edge reverse proxy');
    await tap(tester, 'wizard-next');

    // Step 2: Source
    expect(field('wizard-back'), findsOneWidget);
    await type(tester, 'image', 'nginx');
    await tap(tester, 'wizard-back');
    expect(typed(tester, 'name'), 'proxy');
    await tap(tester, 'wizard-next');
    await tap(tester, 'wizard-next');

    // Step 3: Resources -> skip to Step 4: Profiles & network
    await tap(tester, 'wizard-next');
    await tap(tester, 'profile-add');
    await tester.tap(find.text('lan').last);
    await tester.pumpAndSettle();
    expect(field('profile-up-1'), findsOneWidget);
    await tap(tester, 'profile-up-1'); // now ['lan', 'default']

    // Step 5: Storage & devices -> add GPU extra device
    await tap(tester, 'wizard-next');
    await tap(tester, 'extra-device-add');
    await tap(tester, 'add-extra-gpu');
    await pick(tester, 'device-gpu', 'RTX 4090 (0000:01:00.0)');
    await tap(tester, 'device-save');
    expect(find.text('GPU 0000:01:00.0'), findsOneWidget);

    // Step 6: Environment -> skip to Step 7: Advanced
    await tap(tester, 'wizard-next');
    await tap(tester, 'wizard-next');
    await pick(tester, 'boot-autostart', 'On');
    await pick(tester, 'security-nesting', 'On');
    await tap(tester, 'config-add');
    await type(tester, 'config.0.key', 'limits.cpu.allowance');
    await type(tester, 'config.0.value', '50%');

    // Step 8: Review
    await tap(tester, 'wizard-next');
    expect(field('wizard-next'), findsNothing);
    expect(find.text('Edge reverse proxy'), findsOneWidget);
    expect(find.text('lan, default'), findsWidgets);
    expect(
      find.textContaining('This configuration gives access to the host'),
      findsOneWidget,
    );

    // Edit link jumps back to Basics.
    await tap(tester, 'review-edit-basics');
    expect(field('description'), findsOneWidget);
    await step(tester, 'review');

    await tap(tester, 'submit');
    expect(hub.sent('POST', createA).single.json, {
      'kind': 'oci',
      'name': 'proxy',
      'description': 'Edge reverse proxy',
      'registry': 'docker.io',
      'image': 'nginx',
      'tag': 'latest',
      'profiles': ['lan', 'default'],
      'extra_devices': [
        {
          'name': 'gpu',
          'device': {'kind': 'gpu', 'pci': '0000:01:00.0'},
        },
      ],
      'config': [
        {'key': 'boot.autostart', 'value': 'true'},
        {'key': 'security.nesting', 'value': 'true'},
        {'key': 'limits.cpu.allowance', 'value': '50%'},
      ],
      'env': <Object>[],
      'ports': <Object>[],
      'volumes': <Object>[],
    });
    await jobEnds(tester, events);
  });

  testWidgets('errors_show_under_the_fields_after_create', (tester) async {
    final hub = createHub();
    await openCreate(tester, hub);
    await step(tester, 'network');
    await tap(tester, 'ports-add');
    await type(tester, 'ports.0.host', '7a0b000');
    expect(typed(tester, 'ports.0.host'), '70000');
    expect(find.text('A port from 1 to 65535.'), findsNothing);

    await step(tester, 'review');
    await tap(tester, 'submit');
    expect(hub.sent('POST', createA), isEmpty);
    expect(find.text('Fix Profiles & network'), findsOneWidget);

    await tap(tester, 'review-fix-network');
    expect(find.text('A port from 1 to 65535.'), findsNWidgets(2));

    await type(tester, 'ports.0.host', '80');
    expect(find.text('A port from 1 to 65535.'), findsOneWidget);
  });

  // In the middle, and left at the end by a copy.
  for (final (name, text) in [('inside', 'a\nb'), ('at_the_end', '/a\r\n')]) {
    testWidgets('a_line_break_${name}_is_kept_and_refused', (tester) async {
      final hub = createHub();
      await openCreate(tester, hub);
      await fillBasics(tester);
      await type(tester, 'entrypoint', text);
      await step(tester, 'storage');
      await tap(tester, 'volumes-add');
      await pick(tester, 'volumes.0.kind', 'Host path');
      await type(tester, 'volumes.0.source', text);
      await type(tester, 'volumes.0.path', text);
      await step(tester, 'setup');
      await tap(tester, 'env-add');
      await type(tester, 'env.0.key', 'A');
      await type(tester, 'env.0.value', text);

      await tap(tester, 'submit');
      expect(hub.sent('POST', createA), isEmpty);

      for (final (s, keys) in [
        ('source', ['entrypoint']),
        ('storage', ['volumes.0.source', 'volumes.0.path']),
        ('setup', ['env.0.value']),
      ]) {
        await step(tester, s);
        for (final key in keys) {
          expect(typed(tester, key), text, reason: key);
          expect(
            find.descendant(
              of: field(key),
              matching: find.text("Line breaks aren't allowed."),
            ),
            findsOneWidget,
            reason: key,
          );
        }
      }
    });
  }

  testWidgets('failure_keeps_the_form', (tester) async {
    final hub = createHub();
    final events = await openCreate(tester, hub);
    await fillBasics(tester);
    await step(tester, 'setup');
    await tap(tester, 'env-add');
    await type(tester, 'env.0.key', 'A');
    await tap(tester, 'submit');
    await jobEnds(tester, events, "image not found, or it's private");

    expect(find.text("image not found, or it's private"), findsOneWidget);
    expect(typed(tester, 'env.0.key'), 'A');
    expect(field('open-instance'), findsNothing);
    expect(canCreate(tester), isTrue);

    await step(tester, 'basics');
    expect(typed(tester, 'name'), 'app');
    await step(tester, 'source');
    expect(typed(tester, 'image'), 'nginx');

    // A refusal of the call itself reads the same way.
    hub.reply(
      'POST',
      createA,
      FakeReply.error(409, 'host_offline', 'the host is not online'),
    );
    await tap(tester, 'submit');
    await tester.pumpAndSettle();
    expect(find.text('the host is not online'), findsOneWidget);
    expect(find.text("image not found, or it's private"), findsNothing);
  });

  testWidgets('not_started_offers_the_instance', (tester) async {
    final events = await openCreate(tester, createHub());
    await fillBasics(tester);
    await tap(tester, 'submit');
    await jobEnds(tester, events, "created, but it didn't start: no such file");

    expect(
      find.text("created, but it didn't start: no such file"),
      findsOneWidget,
    );
    expect(find.text('Open app'), findsOneWidget);
    // What was sent, not what is typed now.
    await step(tester, 'basics');
    await type(tester, 'name', 'other');
    await tap(tester, 'open-instance');
    await tester.pumpAndSettle();
    expect(openedInstance(tester).instance, (
      hostId: 'h-a',
      project: 'default',
      name: 'app',
    ));
  });

  testWidgets('leaving_while_the_job_runs', (tester) async {
    final events = await openCreate(tester, createHub());
    await fillBasics(tester);
    await tap(tester, 'submit');
    GoRouter.of(tester.element(find.byType(CreatePage))).go('/hosts');
    await tester.pumpAndSettle();

    await jobEnds(tester, events);
    expect(find.byType(InstanceDetailPage), findsNothing);
    expect(find.byType(CreatePage), findsNothing);
    expect(find.byType(SnackBar), findsNothing);
  });

  testWidgets('a create that fails after the page was left says so', (
    tester,
  ) async {
    final events = await openCreate(tester, createHub());
    await fillBasics(tester);
    await tap(tester, 'submit');
    GoRouter.of(tester.element(find.byType(CreatePage))).go('/hosts');
    await tester.pumpAndSettle();
    await jobEnds(tester, events, 'image not found');
    expect(find.text('Create app: image not found'), findsOneWidget);
    expect(find.byType(CreatePage), findsNothing);
  });

  testWidgets('a code asked for after the page was left says so', (
    tester,
  ) async {
    final reply = Completer<void>();
    final hub = createHub()
      ..reply(
        'POST',
        createA,
        FakeReply.error(403, 'reauth_required', 'enter a fresh code'),
      )
      ..hold('POST', createA, reply.future);
    await openCreate(tester, hub);
    await fillBasics(tester);
    await addHostPath(tester);
    await tap(tester, 'submit');
    GoRouter.of(tester.element(find.byType(CreatePage))).go('/hosts');
    await tester.pumpAndSettle();
    reply.complete();
    await tester.pumpAndSettle();
    expect(find.byType(CreatePage), findsNothing);
    expect(field('code'), findsNothing);
    expect(find.text('Create app: enter a fresh code'), findsOneWidget);
    expect(hub.sent('POST', createA), hasLength(1));
  });

  testWidgets('a typed reference is split on submit', (tester) async {
    for (final (typedImage, typedTag, registry, image, tag) in [
      ('ghcr.io/owner/app:1.2', 'latest', 'ghcr.io', 'owner/app', '1.2'),
      // Its own tag field counts if the reference has none.
      ('ghcr.io/owner/app', '1.3', 'ghcr.io', 'owner/app', '1.3'),
      ('docker.io/redis:7', 'latest', 'docker.io', 'redis', '7'),
    ]) {
      final hub = createHub()
        ..reply('POST', createA, FakeReply.error(409, 'conflict', 'busy'));
      await openCreate(tester, hub);
      await type(tester, 'name', 'app');
      await step(tester, 'source');
      await type(tester, 'tag', typedTag);
      for (var i = 1; i <= typedImage.length; i++) {
        await tester.enterText(field('image'), typedImage.substring(0, i));
      }
      await tester.pump();
      expect(typed(tester, 'image'), typedImage);
      await tap(tester, 'submit');
      await tester.pumpAndSettle();
      final sent = hub.sent('POST', createA).single.json! as Map;
      expect(
        (sent['registry'], sent['image'], sent['tag']),
        (registry, image, tag),
      );
      // And the form shows what was sent.
      expect(typed(tester, 'image'), image);
      expect(typed(tester, 'tag'), tag);
      expect(
        find.descendant(of: field('registry'), matching: find.text(registry)),
        findsOneWidget,
      );
      await tester.pumpWidget(const SizedBox());
    }
  });

  testWidgets('enter adds no line break', (tester) async {
    await openCreate(tester, createHub());
    for (final (s, setupStep, keys) in [
      ('source', () async {}, ['entrypoint']),
      (
        'storage',
        () async {
          await tap(tester, 'volumes-add');
          await pick(tester, 'volumes.0.kind', 'Host path');
        },
        ['volumes.0.source', 'volumes.0.path'],
      ),
      ('setup', () => tap(tester, 'env-add'), ['env.0.value']),
    ]) {
      await step(tester, s);
      await setupStep();
      for (final key in keys) {
        await type(tester, key, '/ab');
        await type(tester, key, '/ab\n');
        expect(typed(tester, key), '/ab', reason: key);
        await type(tester, key, '/a\nb');
        expect(typed(tester, key), '/ab', reason: key);
        await type(tester, key, '/ab\nc');
        expect(typed(tester, key), '/ab\nc', reason: key);
        await type(tester, key, '/ab\nc\n');
        expect(typed(tester, key), '/ab\nc', reason: key);
      }
    }
  });

  testWidgets('downloading shows once the hub has taken the create', (
    tester,
  ) async {
    const downloading =
        'Downloading and creating. This can take a few minutes.';
    var creates = 0;
    final hub = createHub()
      ..on('POST', createA, (_) {
        return ++creates == 1
            ? FakeReply.error(403, 'reauth_required', 'enter a fresh code')
            : const FakeReply(202, {'job_id': 'c1'});
      })
      ..reply('POST', reauth, const FakeReply(204));
    final events = await openCreate(tester, hub);
    await fillBasics(tester);
    await addHostPath(tester);
    await tap(tester, 'submit');
    expect(field('code'), findsOneWidget);
    expect(find.byType(LinearProgressIndicator), findsOneWidget);
    expect(find.text(downloading), findsNothing);
    await type(tester, 'code', '222222');
    await tap(tester, 'confirm-code');
    expect(find.text(downloading), findsOneWidget);

    // Not left over from the last try.
    await jobEnds(tester, events, 'no space left');
    expect(find.text(downloading), findsNothing);
    hub.hang('POST', createA);
    await tap(tester, 'submit');
    expect(find.byType(LinearProgressIndicator), findsOneWidget);
    expect(find.text(downloading), findsNothing);
  });

  testWidgets('remove buttons say what they remove', (tester) async {
    await openCreate(tester, createHub());
    for (final (s, list, what) in [
      ('network', 'ports', 'port'),
      ('storage', 'volumes', 'volume'),
      ('setup', 'env', 'variable'),
    ]) {
      await step(tester, s);
      await tap(tester, '$list-add');
      expect(find.byTooltip('Remove $what'), findsOneWidget);
    }
  });

  testWidgets('only_online_hosts_are_offered', (tester) async {
    final hub = createHub();
    await openCreate(tester, hub);
    // The only one is preselected, so its volumes were read.
    expect(hub.sent('GET', '/api/v1/hosts/h-a/options'), hasLength(1));
    await tap(tester, 'host');
    expect(find.text('alpha'), findsWidgets);
    expect(find.text('beta'), findsNothing);
  });

  testWidgets('an_offline_host_stays_selected', (tester) async {
    final hub = createHub()
      ..reply(
        'POST',
        createA,
        FakeReply.error(409, 'host_offline', 'the host is not online'),
      );
    final events = await openCreate(tester, hub);
    await fillBasics(tester);
    events.emit({
      'type': 'host.status',
      'host_id': 'h-a',
      'status': {'state': 'offline', 'last_seen': fiveMinutesAgo()},
    });
    await deliver(tester);
    await tester.pumpAndSettle();

    await step(tester, 'basics');
    expect(find.text('alpha (offline)'), findsOneWidget);
    expect(typed(tester, 'name'), 'app');
    await tap(tester, 'submit');
    await tester.pumpAndSettle();
    expect(find.text('the host is not online'), findsOneWidget);
  });

  testWidgets('changing_the_host_reloads_volumes', (tester) async {
    final hub = createHub();
    twoOnlineHosts(hub);
    await openCreate(tester, hub);
    // Two to choose from, so none is preselected.
    expect(hub.sent('GET', '/api/v1/hosts/h-a/options'), isEmpty);

    await pick(tester, 'host', 'alpha');
    await step(tester, 'storage');
    await tap(tester, 'volumes-add');
    await pick(tester, 'volumes.0.kind', 'Existing volume');
    expect(field('volumes.0.pool'), findsNothing);
    await pick(tester, 'volumes.0.source', 'data (default)');
    expect(find.text('Used by web1'), findsOneWidget);
    await tap(tester, 'volumes-add');

    await step(tester, 'basics');
    await pick(tester, 'host', 'gamma');
    expect(hub.sent('GET', '/api/v1/hosts/h-c/options'), hasLength(1));
    await step(tester, 'storage');
    expect(find.text('data (default)'), findsNothing);
    expect(find.text('Used by web1'), findsNothing);
    // The new volume moves to a pool the host has.
    expect(
      find.descendant(of: field('volumes.1.pool'), matching: find.text('fast')),
      findsOneWidget,
    );
    expect(
      find.descendant(
        of: field('volumes.1.pool'),
        matching: find.text('default'),
      ),
      findsNothing,
    );
  });

  testWidgets('options_failure_offers_a_retry', (tester) async {
    final hub = createHub()
      ..reply(
        'GET',
        '/api/v1/hosts/h-a/options',
        FakeReply.error(502, 'incus_error', 'no storage today'),
      );
    await openCreate(tester, hub);
    await fillBasics(tester);
    await step(tester, 'storage');
    expect(find.textContaining('no storage today'), findsOneWidget);

    hub.reply(
      'GET',
      '/api/v1/hosts/h-a/options',
      const FakeReply(200, {
        'pools': ['default'],
        'volumes': <Object>[],
        'vms': true,
        'profiles': ['default'],
        'networks': <Object>[],
      }),
    );
    await tap(tester, 'retry-options');
    await tester.pumpAndSettle();
    expect(find.textContaining('no storage today'), findsNothing);
    await step(tester, 'basics');
    expect(typed(tester, 'name'), 'app');
  });

  testWidgets('removing_a_row_keeps_the_others_text', (tester) async {
    await openCreate(tester, createHub());
    await step(tester, 'setup');
    for (var i = 0; i < 3; i++) {
      await tap(tester, 'env-add');
      await type(tester, 'env.$i.key', 'K$i');
    }
    await tap(tester, 'env.1.remove');
    expect(typed(tester, 'env.0.key'), 'K0');
    expect(typed(tester, 'env.1.key'), 'K2');
    expect(field('env.2.key'), findsNothing);
  });

  testWidgets('another_volume_type_starts_empty', (tester) async {
    await openCreate(tester, createHub());
    await step(tester, 'storage');
    await tap(tester, 'volumes-add');
    await type(tester, 'volumes.0.source', 'app-data');
    await type(tester, 'volumes.0.path', '/data');
    await pick(tester, 'volumes.0.kind', 'Host path');
    expect(typed(tester, 'volumes.0.source'), '');
    expect(typed(tester, 'volumes.0.path'), '/data');
  });

  testWidgets('host_path_asks_for_a_code_then_retries', (tester) async {
    var creates = 0;
    var codes = 0;
    final hub = createHub()
      ..on('POST', createA, (_) {
        return ++creates == 1
            ? FakeReply.error(403, 'reauth_required', 'enter a fresh code')
            : const FakeReply(202, {'job_id': 'c1'});
      })
      ..on('POST', reauth, (_) {
        return ++codes == 1
            ? FakeReply.error(401, 'bad_credentials', 'wrong code')
            : const FakeReply(204);
      });
    final events = await openCreate(tester, hub);
    await fillBasics(tester);
    await addHostPath(tester);
    await tap(tester, 'submit');

    expect(
      find.text('A host path gives the container access to files on the host.'),
      findsOneWidget,
    );
    await type(tester, 'code', '111111');
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 400));
    expect(find.textContaining('Wrong code'), findsOneWidget);
    expect(typed(tester, 'code'), '');
    final input = find.descendant(
      of: field('code'),
      matching: find.byType(EditableText),
    );
    expect(tester.widget<EditableText>(input).focusNode.hasFocus, isTrue);
    expect(creates, 1);

    await type(tester, 'code', '222222');
    await tap(tester, 'confirm-code');
    await tester.pump(const Duration(milliseconds: 400));
    expect(field('code'), findsNothing);
    expect(
      [for (final r in hub.sent('POST', reauth)) r.json],
      [
        {'totp': '111111'},
        {'totp': '222222'},
      ],
    );
    expect(creates, 2);
    expect(
      hub.sent('POST', createA).last.json,
      hub.sent('POST', createA).first.json,
    );
    await jobEnds(tester, events);
    expect(openedInstance(tester).instance.name, 'app');
  });

  testWidgets('cancelled_code_creates_nothing', (tester) async {
    final hub = createHub()
      ..reply(
        'POST',
        createA,
        FakeReply.error(403, 'reauth_required', 'enter a fresh code'),
      );
    await openCreate(tester, hub);
    await fillBasics(tester);
    await addHostPath(tester);
    await tap(tester, 'submit');
    await type(tester, 'code', '123');
    await tap(tester, 'cancel-code');
    await tester.pumpAndSettle();

    expect(hub.sent('POST', createA), hasLength(1));
    expect(hub.sent('POST', reauth), isEmpty);
    expect(find.text('enter a fresh code'), findsNothing);
    expect(typed(tester, 'volumes.0.source'), '/srv/app');
    expect(canCreate(tester), isTrue);

    await tap(tester, 'submit');
    expect(typed(tester, 'code'), '');
  });

  testWidgets('fits_a_phone', (tester) async {
    await openCreate(tester, createHub(), size: narrow);
    await step(tester, 'network');
    for (var i = 0; i < 2; i++) {
      await tap(tester, 'ports-add');
    }
    await type(tester, 'ports.0.host', '0');

    await step(tester, 'storage');
    for (var i = 0; i < 2; i++) {
      await tap(tester, 'volumes-add');
    }
    await pick(tester, 'volumes.1.kind', 'Existing volume');
    await pick(tester, 'volumes.1.source', 'data (default)');
    await type(tester, 'volumes.0.path', 'x');
    expect(
      find.text(
        "Data outside a volume doesn't move to the new version when you update.",
      ),
      findsOneWidget,
    );

    await step(tester, 'setup');
    for (var i = 0; i < 2; i++) {
      await tap(tester, 'env-add');
    }
    await type(tester, 'env.0.value', 'v');

    await step(tester, 'review');
    await tap(tester, 'submit');
    expect(tester.takeException(), isNull);
  });

  for (final size in [wide, narrow]) {
    testWidgets('the_buttons_stay_at_the_bottom ($size)', (tester) async {
      await openCreate(tester, createHub(), size: size);
      final before = tester.getRect(field('submit'));
      expect(before.bottom, lessThanOrEqualTo(size.height));
      await tester.drag(
        find.byType(SingleChildScrollView).last,
        const Offset(0, -400),
      );
      await tester.pumpAndSettle();
      expect(tester.getRect(field('submit')), before);
      final (host, name) = (
        tester.getTopLeft(field('host')).dy,
        tester.getTopLeft(field('name')).dy,
      );
      expect(host == name, size == wide);
      await tester.tap(field('cancel'));
      await tester.pumpAndSettle();
      expect(field('create'), findsOneWidget);
    });
  }

  testWidgets('the form has room above a keyboard on a low screen', (
    tester,
  ) async {
    await pumpApp(tester, hub: signedInHub(), size: const Size(740, 360));
    GoRouter.of(tester.element(find.byType(Scaffold).first)).go('/create');
    await tester.pumpAndSettle();
    final name = find.byKey(const ValueKey('name'));
    await tester.ensureVisible(name);
    await tester.pumpAndSettle();
    await tester.tap(name);
    tester.view.viewInsets = const FakeViewPadding(bottom: 200);
    addTearDown(tester.view.resetViewInsets);
    await tester.pumpAndSettle();
    expect(tester.takeException(), isNull);
    tester.testTextInput.enterText('web2');
    await tester.pumpAndSettle();
    expect(find.text('web2').hitTestable(), findsOne);
    await tester.ensureVisible(find.byKey(const ValueKey('submit')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('submit')).hitTestable(), findsOne);
  });
}
