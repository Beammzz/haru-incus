import 'dart:async';
import 'dart:convert';

import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/core/api.dart';
import 'package:incusui/core/hub_socket.dart';
import 'package:incusui/core/session.dart';
import 'package:incusui/features/terminal/data/shell_connection.dart';
import 'package:incusui/features/terminal/data/shell_target.dart';
import 'package:incusui/features/terminal/providers/open_shells.dart';

import '../../support/fake_hub.dart';
import '../../support/fake_shells.dart';
import '../../support/harness.dart';

const _target = ShellTarget.instance('h-a', 'web1');

/// A widget's `ref` over a fake hub, signed in on the web.
Future<WidgetRef> refFor(
  WidgetTester tester,
  FakeShells shells, {
  FakeHub? hub,
  HubSocketConnector? connector,
}) async {
  late WidgetRef widgetRef;
  await tester.pumpWidget(
    ProviderScope(
      overrides: [
        authModeProvider.overrideWithValue(AuthMode.cookie),
        webOriginProvider.overrideWithValue(webOrigin),
        dioProvider.overrideWith(
          (ref) => createDio(ref)..interceptors.add(hub ?? signedInHub()),
        ),
        hubSocketConnectorProvider.overrideWithValue(
          connector ?? shells.connect,
        ),
      ],
      child: Consumer(
        builder: (_, ref, _) {
          widgetRef = ref;
          return const SizedBox();
        },
      ),
    ),
  );
  return widgetRef;
}

/// Why it doesn't open.
Future<Object> _failure(WidgetRef ref, [ShellOpening? opening]) async {
  try {
    await ShellConnection.open(ref, _target, 80, 24, opening: opening);
  } on Object catch (error) {
    return error;
  }
  return 'it opened';
}

Matcher hubError(String code) =>
    isA<HubError>().having((e) => e.code, 'code', code);

void main() {
  test('targets_have_their_endpoints', () {
    expect(
      _target.uri(80, 24).toString(),
      '/api/v1/hosts/h-a/instances/web1/shell'
      '?kind=exec&force=false&cols=80&rows=24',
    );
    expect(
      const ShellTarget.instance(
        'h-a',
        'web1',
        console: true,
        force: true,
      ).uri(100, 30).toString(),
      '/api/v1/hosts/h-a/instances/web1/shell'
      '?kind=console&force=true&cols=100&rows=30',
    );
    expect(
      const ShellTarget.host('h-a').uri(80, 24).toString(),
      '/api/v1/hosts/h-a/shell?cols=80&rows=24',
    );
  });

  testWidgets('opens_after_opened', (tester) async {
    final shells = FakeShells()..autoOpen = false;
    final ref = await refFor(tester, shells);
    ShellConnection? opened;
    unawaited(
      ShellConnection.open(ref, _target, 80, 24).then((c) => opened = c),
    );
    await tester.pump();
    expect(
      shells.last.uri.toString(),
      'wss://hub.test/api/v1/hosts/h-a/instances/web1/shell'
      '?kind=exec&force=false&cols=80&rows=24',
    );
    expect(opened, isNull);
    expect(ref.read(openShellsProvider), 0);

    shells.last.opened();
    await tester.pump();
    expect(opened, isNotNull);
    expect(ref.read(openShellsProvider), 1);

    opened!.input('ls\r');
    expect(shells.last.typed, 'ls\r');
    // The size it was opened with isn't sent again.
    opened!.resize(80, 24);
    opened!.resize(100, 30);
    expect(shells.last.resizes, [
      [100, 30],
    ]);

    await opened!.close();
    await tester.pump();
    expect(shells.last.closed, isTrue);
    expect(ref.read(openShellsProvider), 0);
    // Too late, and harmless.
    opened!.input('x');
    expect(shells.last.typed, 'ls\r');
  });

  testWidgets('error_before_opened_throws', (tester) async {
    final shells = FakeShells()..autoOpen = false;
    final ref = await refFor(tester, shells);
    final refused = _failure(ref);
    await tester.pump();
    await shells.last.error('host_offline', 'the host is offline');
    expect(await refused, hubError('host_offline'));
    expect(shells.last.closed, isTrue);
    expect(ref.read(openShellsProvider), 0);
  });

  testWidgets('no_answer_gives_up_after_20_seconds', (tester) async {
    final shells = FakeShells()..autoOpen = false;
    final ref = await refFor(tester, shells);
    Object? error;
    unawaited(_failure(ref).then((e) => error = e));
    await tester.pump(const Duration(seconds: 19));
    expect(error, isNull);
    await tester.pump(const Duration(seconds: 1));
    expect(error, hubError('timeout'));
    expect(shells.last.closed, isTrue);
  });

  testWidgets('a_socket_that_connects_too_late_is_closed', (tester) async {
    final shells = FakeShells();
    final gate = Completer<void>();
    final ref = await refFor(
      tester,
      shells,
      connector: (uri, {bearer}) async {
        await gate.future;
        return shells.connect(uri, bearer: bearer);
      },
    );
    Object? error;
    unawaited(_failure(ref).then((e) => error = e));
    await tester.pump(const Duration(seconds: 20));
    expect(error, hubError('timeout'));
    gate.complete();
    await tester.pump();
    expect(shells.last.closed, isTrue);
    expect(ref.read(openShellsProvider), 0);
  });

  testWidgets('cancelled_while_opening_closes_at_once', (tester) async {
    final shells = FakeShells()..autoOpen = false;
    final hub = signedInHub();
    final ref = await refFor(tester, shells, hub: hub);
    final opening = ShellOpening();
    Object? error;
    unawaited(_failure(ref, opening).then((e) => error = e));
    await tester.pump();
    expect(shells.last.closed, isFalse);
    opening.cancel();
    expect(shells.last.closed, isTrue);
    await tester.pumpAndSettle();
    expect(error, isA<ShellCancelled>());
    expect(shells.last.frames, isEmpty);
    expect(shells.last.resizes, isEmpty);
    expect(ref.read(openShellsProvider), 0);
    expect(hub.sent('GET', '/api/v1/auth/me'), isEmpty);
  });

  for (final refuse in [false, true]) {
    testWidgets('cancelled_before_it_connects '
        '(${refuse ? 'the upgrade fails' : 'it connects later'})', (
      tester,
    ) async {
      final gate = Completer<void>();
      final shells = FakeShells()
        ..gate = gate.future
        ..refuse = refuse;
      final hub = signedInHub();
      final ref = await refFor(tester, shells, hub: hub);
      final opening = ShellOpening();
      Object? error;
      unawaited(_failure(ref, opening).then((e) => error = e));
      await tester.pump();
      opening.cancel();
      await tester.pump();
      // The caller needn't wait for the network.
      expect(error, isA<ShellCancelled>());

      gate.complete();
      await tester.pumpAndSettle();
      if (!refuse) {
        expect(shells.last.closed, isTrue);
        expect(shells.last.frames, isEmpty);
        expect(shells.last.resizes, isEmpty);
      }
      expect(ref.read(openShellsProvider), 0);
      expect(hub.sent('GET', '/api/v1/auth/me'), isEmpty);
    });
  }

  testWidgets('cancelled_before_it_starts_connects_nothing', (tester) async {
    final shells = FakeShells();
    final ref = await refFor(tester, shells);
    final opening = ShellOpening()..cancel();
    expect(await _failure(ref, opening), isA<ShellCancelled>());
    expect(shells.all, isEmpty);
  });

  testWidgets('failed_upgrade_asks_who_is_signed_in', (tester) async {
    final hub = signedInHub();
    final ref = await refFor(tester, FakeShells()..refuse = true, hub: hub);
    await expectLater(
      ShellConnection.open(ref, _target, 80, 24),
      throwsA(hubError('unreachable')),
    );
    await tester.pumpAndSettle();
    expect(hub.sent('GET', '/api/v1/auth/me'), hasLength(1));
  });

  testWidgets('a_character_split_over_two_frames_is_whole', (tester) async {
    final shells = FakeShells();
    final ref = await refFor(tester, shells);
    final shell = await ShellConnection.open(ref, _target, 80, 24);
    final output = StringBuffer();
    shell.output.listen(output.write);
    final bytes = utf8.encode('caf\u00e9!');
    shells.last.bytes(bytes.sublist(0, 4));
    await tester.pump();
    expect(output.toString(), 'caf');
    shells.last.bytes(bytes.sublist(4));
    // Not UTF-8 at all: shown as such, not an error.
    shells.last.bytes([0xff]);
    await tester.pump();
    expect(output.toString(), 'caf\u00e9!\ufffd');
    await shell.close();
  });

  testWidgets('long_input_is_split', (tester) async {
    final shells = FakeShells();
    final ref = await refFor(tester, shells);
    final shell = await ShellConnection.open(ref, _target, 80, 24);
    final text = '\u00e9' * (64 * 1024);
    shell.input('x$text');
    expect(shells.last.frames.map((f) => f.length), [65536, 65536, 1]);
    expect(shells.last.typed, 'x$text');
    await shell.close();
  });

  testWidgets('exit_then_close', (tester) async {
    final shells = FakeShells();
    final hub = signedInHub();
    final ref = await refFor(tester, shells, hub: hub);
    final shell = await ShellConnection.open(ref, _target, 80, 24);
    final output = StringBuffer();
    shell.output.listen(output.write);
    shells.last.print('bye');
    await shells.last.exit(3);
    final end = await shell.done;
    await tester.pump();
    expect(end.code, 3);
    expect(end.error, isNull);
    expect(end.lost, isFalse);
    expect(output.toString(), 'bye');
    expect(ref.read(openShellsProvider), 0);
    expect(hub.sent('GET', '/api/v1/auth/me'), isEmpty);
  });

  testWidgets('error_after_opened_is_its_end', (tester) async {
    final shells = FakeShells();
    final ref = await refFor(tester, shells);
    final shell = await ShellConnection.open(ref, _target, 80, 24);
    await shells.last.error('agent_unavailable', 'no agent');
    final end = await shell.done;
    expect(end.error, hubError('agent_unavailable'));
    expect(end.lost, isFalse);
  });

  testWidgets('drop_is_lost', (tester) async {
    final shells = FakeShells();
    final hub = signedInHub();
    final ref = await refFor(tester, shells, hub: hub);
    final shell = await ShellConnection.open(ref, _target, 80, 24);
    await shells.last.drop();
    final end = await shell.done;
    await tester.pumpAndSettle();
    expect(end.lost, isTrue);
    expect(end.code, isNull);
    expect(ref.read(openShellsProvider), 0);
    // It may be the session that ended.
    expect(hub.sent('GET', '/api/v1/auth/me'), hasLength(1));
  });
}
