import 'dart:async';

import 'package:dio/dio.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/core/api.dart';
import 'package:incusui/features/cloud_init/data/cloud_target.dart';
import 'package:incusui/features/cloud_init/widgets/cloud_init_editor.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_hub.dart';
import '../create/create_page_test.dart' as create;
import 'cloud_init_editor_test.dart' hide main;

const packagesPath = '/api/v1/packages';

const CloudTarget debian = (
  os: 'Debian',
  release: 'trixie',
  version: '13',
  arch: 'x86_64',
);

CloudTarget other(String os, {String arch = 'x86_64'}) =>
    (os: os, release: '1', version: null, arch: arch);

const missingText =
    'Not found in Debian 13. It may still work if another package provides it.';
const cantCheck = "Can't check for this system";
const noServer = 'The image has no SSH server.';

/// What `GET /packages` was asked for, in one request each.
List<List<Object?>> asked(FakeHub hub) => [
  for (final request in hub.sent('GET', packagesPath))
    (request.query['name'] as ListParam).value,
];

/// `git` and `curl` are found, `htpo` is missing, the rest is unknown.
FakeHub packageHub() => FakeHub()
  ..on('GET', packagesPath, (request) {
    final names = (request.query['name'] as ListParam).value.cast<String>();
    return FakeReply(200, [
      for (final name in names)
        switch (name) {
          'git' ||
          'curl' => {'name': name, 'state': 'found', 'version': '$name-1.2'},
          'htpo' => {'name': name, 'state': 'missing'},
          _ => {'name': name, 'state': 'unknown'},
        },
    ]);
  });

Future<void> openChecked(
  WidgetTester tester,
  FakeHub hub,
  String text, {
  CloudTarget? target = debian,
  double width = wide,
}) async {
  resize(tester, width);
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);
  await show(tester, hub, text, target);
}

/// Also to give the open editor another image.
Future<void> show(
  WidgetTester tester,
  FakeHub hub,
  String text,
  CloudTarget? target,
) => tester.pumpWidget(
  ProviderScope(
    overrides: [
      dioProvider.overrideWith((ref) => createDio(ref)..interceptors.add(hub)),
    ],
    child: EditorPage(text, target: target),
  ),
);

/// Until the request is out and answered.
Future<void> answered(WidgetTester tester) async {
  await tester.pump(const Duration(milliseconds: 800));
  await tester.pumpAndSettle();
}

String packages(List<String> names) =>
    '#cloud-config\npackages: [${names.join(', ')}]\n';

void main() {
  testWidgets('marks_found_and_missing', (tester) async {
    final semantics = tester.ensureSemantics();
    final hub = packageHub();
    await openChecked(tester, hub, packages(['git', 'htpo', 'git=2', 'zz']));
    await answered(tester);
    expect(asked(hub), [
      ['git', 'htpo', 'zz'],
    ]);
    expect(
      hub.sent('GET', packagesPath).single.query,
      containsPair('os', 'Debian'),
    );
    expect(
      hub.sent('GET', packagesPath).single.query,
      containsPair('release', 'trixie'),
    );
    expect(find.text('git-1.2'), findsNWidgets(2));
    expect(find.bySemanticsLabel(RegExp('^Found\ngit-1.2')), findsNWidgets(2));
    expect(find.text(missingText), findsOneWidget);
    expect(find.text(cantCheck), findsOneWidget);
    semantics.dispose();
  });

  testWidgets('names_only_in_the_yaml_are_listed_under_it', (tester) async {
    final hub = packageHub();
    await openChecked(
      tester,
      hub,
      '#cloud-config\npackages: [[git, "1"], htpo, zz]\n',
    );
    await answered(tester);
    expect(find.text(otherForm), findsOneWidget);
    for (final text in ['git', 'git-1.2', 'htpo', missingText, cantCheck]) {
      expect(find.text(text), findsOneWidget, reason: text);
    }
    expect(
      tester.getTopLeft(find.text('git-1.2')).dy,
      greaterThan(tester.getBottomLeft(field('ci-yaml')).dy),
    );
  });

  testWidgets('asks_once_after_typing_stops', (tester) async {
    final hub = packageHub();
    await openChecked(tester, hub, packages(['htpo', '"a b"', '-x']));
    await tester.pump(const Duration(milliseconds: 500));
    for (final text in ['g', 'gi', 'git']) {
      await type(tester, 'ci-packages.1', text);
      await tester.pump(const Duration(milliseconds: 500));
    }
    expect(asked(hub), isEmpty);
    await tester.pump(const Duration(milliseconds: 299));
    expect(asked(hub), isEmpty);
    await tester.pump(const Duration(milliseconds: 1));
    await tester.pumpAndSettle();
    // Not the one that the hub would refuse.
    expect(asked(hub), [
      ['htpo', 'git'],
    ]);

    await type(tester, 'ci-packages.2', 'curl');
    // What is known stays.
    expect(find.text('git-1.2'), findsOneWidget);
    await answered(tester);
    expect(asked(hub).last, ['curl']);
    expect(find.text('curl-1.2'), findsOneWidget);
  });

  testWidgets('many_names_are_split', (tester) async {
    final hub = packageHub();
    await openChecked(
      tester,
      hub,
      packages([for (var i = 0; i < 120; i++) 'p$i']),
    );
    await answered(tester);
    expect([for (final names in asked(hub)) names.length], [50, 50, 20]);
  });

  testWidgets('another_image_asks_again', (tester) async {
    final release = Completer<void>();
    final hub = packageHub()..hold('GET', packagesPath, release.future);
    final text = packages(['git']);
    await openChecked(tester, hub, text);
    await tester.pump(const Duration(milliseconds: 800));
    expect(asked(hub), hasLength(1));

    await show(tester, hub, text, other('Alpine'));
    release.complete();
    await tester.pumpAndSettle();
    // The answer for Debian isn't Alpine's.
    expect(find.text('git-1.2'), findsNothing);
    await answered(tester);
    expect(asked(hub), hasLength(2));
    expect(hub.sent('GET', packagesPath).last.query['os'], 'Alpine');
    expect(find.text('git-1.2'), findsOneWidget);
  });

  testWidgets('a_failure_is_unknown_and_create_still_works', (tester) async {
    final hub = create.createHub()
      ..reply('GET', packagesPath, FakeReply.error(500, 'internal', 'broke'));
    final events = await create.openCreate(tester, hub);
    await tester.tap(find.text('Linux container'));
    await tester.pumpAndSettle();
    await create.type(tester, 'name', 'web1');
    await create.tap(tester, 'step-source');
    await create.tap(tester, 'linux-image');
    await tester.pumpAndSettle();
    await tester.tap(find.widgetWithText(ListTile, 'Debian 13 (trixie)'));
    await tester.pumpAndSettle();
    await create.tap(tester, 'step-setup');
    await create.tap(tester, 'cloud-init');
    await create.tap(tester, 'ci-packages-add');
    await create.type(tester, 'ci-packages.0', 'git');
    await answered(tester);
    expect(asked(hub), hasLength(1));
    expect(find.text(cantCheck), findsOneWidget);
    expect(find.textContaining('broke'), findsNothing);
    await create.tap(tester, 'submit');
    expect(hub.sent('POST', create.createA), hasLength(1));
    await create.jobEnds(tester, events);
  });

  testWidgets('an_unknown_architecture_cannot_be_checked', (tester) async {
    final hub = packageHub();
    await openChecked(
      tester,
      hub,
      packages(['git']),
      target: other('Debian', arch: ''),
    );
    await answered(tester);
    expect(asked(hub), isEmpty);
    expect(find.text(cantCheck), findsOneWidget);
  });

  testWidgets('no_target_asks_nothing', (tester) async {
    final hub = packageHub();
    await openChecked(
      tester,
      hub,
      '#cloud-config\nssh_authorized_keys: [k]\npackages: [git]\n',
      target: null,
    );
    await answered(tester);
    expect(asked(hub), isEmpty);
    expect(find.text(cantCheck), findsNothing);
    expect(find.text(noServer), findsNothing);
  });

  testWidgets('ssh_key_offers_the_server', (tester) async {
    final hub = packageHub();
    await openChecked(tester, hub, '#cloud-config\n# mine\ntimezone: UTC\n');
    expect(find.text(noServer), findsNothing);
    await tap(tester, 'ci-keys-add');
    await type(tester, 'ci-keys.0', 'ssh-ed25519 AAAA');
    expect(find.text(noServer), findsOneWidget);
    await tester.ensureVisible(field('ci-ssh-server'));
    await tap(tester, 'ci-ssh-server');
    expect(
      yaml(tester),
      '#cloud-config\n# mine\ntimezone: UTC\n'
      'ssh_authorized_keys:\n  - ssh-ed25519 AAAA\n'
      'packages:\n  - openssh-server\n',
    );
    expect(shown(tester, 'ci-packages.0'), 'openssh-server');
    expect(find.text(noServer), findsNothing);
    await answered(tester);
    // Only the name leaves the app.
    expect(asked(hub), [
      ['openssh-server'],
    ]);
    expect(
      hub.requests.single.query.keys,
      unorderedEquals(['os', 'release', 'arch', 'name']),
    );
  });

  testWidgets('a_refused_server_says_why', (tester) async {
    await openChecked(
      tester,
      packageHub(),
      '#cloud-config\nssh_authorized_keys: [k]\npackages: &p [git]\nx: *p\n',
    );
    await tester.ensureVisible(field('ci-ssh-server'));
    await tap(tester, 'ci-ssh-server');
    expect(
      find.text('The YAML has an alias (*). Edit it there.'),
      findsAtLeastNWidgets(1),
    );
  });

  testWidgets('alpine_offers_openssh', (tester) async {
    for (final os in ['Alpine', 'Archlinux', 'Opensuse']) {
      await tester.pumpWidget(const SizedBox());
      await openChecked(
        tester,
        packageHub(),
        '#cloud-config\nssh_authorized_keys: [k]\n',
        target: other(os),
      );
      expect(find.text('Add openssh'), findsOneWidget, reason: os);
      await tester.ensureVisible(field('ci-ssh-server'));
      await tap(tester, 'ci-ssh-server');
      expect(yaml(tester), contains('packages:\n  - openssh\n'), reason: os);
      expect(find.text(noServer), findsNothing, reason: os);
    }
  });

  testWidgets('marks_do_not_move_the_field_being_typed_in', (tester) async {
    await openChecked(
      tester,
      packageHub(),
      packages(['htpo', 'git']),
      width: phone,
    );
    // A page that can be scrolled, so that it can follow.
    tester.view.physicalSize = const Size(phone, 400);
    await tester.pump();
    await tester.ensureVisible(field('ci-add-setting'));
    await tester.showKeyboard(field('ci-packages.1'));
    await tester.pump();
    final before = tester.getTopLeft(field('ci-packages.1'));
    await answered(tester);
    expect(find.text(missingText), findsOneWidget);
    expect(tester.getTopLeft(field('ci-packages.1')), before);
  });
  for (final gesture in [drag, fling]) {
    for (final (mark, names, row) in [
      ('above', ['htpo', 'zz'], 'ci-packages.1'),
      ('below', ['zz', 'htpo'], 'ci-packages.0'),
    ]) {
      testWidgets('a_${gesture.name}_goes_on_with_a_mark_$mark', (
        tester,
      ) async {
        Future<List<double>> offsets({required bool answers}) async {
          await tester.pumpWidget(const SizedBox());
          final release = Completer<void>();
          final hub = packageHub()..hold('GET', packagesPath, release.future);
          // More below, so the end of the page isn't what stops it.
          await openFocused(tester, hub, [...names, 'a', 'b', 'c', 'd'], row);
          return gesture.run(tester, () async {
            if (!answers) return;
            release.complete();
            await tester.idle();
          });
        }

        final without = await offsets(answers: false);
        expect(await offsets(answers: true), [
          for (final offset in without) closeTo(offset, 0.001),
        ]);
        expect(find.text(missingText), findsOneWidget);
      });
    }
  }

  testWidgets('answers_that_come_together_move_the_page_once', (tester) async {
    final release = Completer<void>();
    final hub = packageHub()..hold('GET', packagesPath, release.future);
    // Two requests, both answered before the next frame.
    final names = ['htpo', for (var i = 0; i < 50; i++) 'p$i'];
    await openFocused(tester, hub, names, 'ci-packages.1');
    expect(asked(hub), hasLength(2));
    final before = tester.getTopLeft(field('ci-packages.1'));
    release.complete();
    await tester.pumpAndSettle();
    expect(tester.getTopLeft(field('ci-packages.1')), before);
  });
}

/// A short page with [row] focused, and the request out.
Future<void> openFocused(
  WidgetTester tester,
  FakeHub hub,
  List<String> names,
  String row,
) async {
  await openChecked(tester, hub, packages(names), width: phone);
  tester.view.physicalSize = const Size(phone, 400);
  await tester.pump();
  await tester.showKeyboard(field(row));
  await tester.pumpAndSettle();
  await tester.pump(const Duration(milliseconds: 800));
}

double offset(WidgetTester tester) =>
    Scrollable.of(tester.element(find.byType(CloudInitEditor))).position.pixels;

const frame = Duration(milliseconds: 16);

/// Scrolls the page, calls [during] on the way, and gives where the page was
/// after each frame from then on.
typedef Gesture = ({
  String name,
  Future<List<double>> Function(
    WidgetTester tester,
    Future<void> Function() during,
  )
  run,
});

final Gesture drag = (
  name: 'drag',
  run: (tester, during) async {
    final finger = await tester.startGesture(const Offset(5, 350));
    final offsets = <double>[];
    for (var i = 0; i < 6; i++) {
      if (i == 3) await during();
      await finger.moveBy(const Offset(0, -20));
      await tester.pump(frame);
      offsets.add(offset(tester));
    }
    await finger.up();
    await tester.pumpAndSettle();
    return [...offsets, offset(tester)];
  },
);

final Gesture fling = (
  name: 'fling',
  run: (tester, during) async {
    final finger = await tester.startGesture(const Offset(5, 350));
    for (var i = 1; i < 5; i++) {
      await finger.moveBy(
        const Offset(0, -10),
        timeStamp: Duration(milliseconds: 10 * i),
      );
    }
    await finger.up(timeStamp: const Duration(milliseconds: 41));
    await tester.pump(frame);
    await during();
    final offsets = <double>[];
    for (var i = 0; i < 4; i++) {
      await tester.pump(frame);
      offsets.add(offset(tester));
    }
    await tester.pumpAndSettle();
    return [...offsets, offset(tester)];
  },
);
