import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_hub.dart';
import '../../support/harness.dart';

const _path = '/api/v1/settings/metrics';

/// A hub that keeps what it is told, and wants a fresh code first if [reauth].
FakeHub _hub({
  int keepDays = 30,
  bool prometheus = false,
  bool hasToken = false,
  bool reauth = false,
}) {
  var now = metricsSettings(
    keepDays: keepDays,
    prometheus: prometheus,
    hasToken: hasToken,
  );
  var fresh = !reauth;
  return signedInHub()
    ..on('GET', _path, (_) => FakeReply(200, now))
    ..on('PATCH', _path, (request) {
      if (!fresh) return FakeReply.error(403, 'reauth_required', 'code');
      now = {...now, ...request.json! as Map<String, Object?>};
      return FakeReply(200, now);
    })
    ..on('POST', '/api/v1/auth/reauth', (_) {
      fresh = true;
      return const FakeReply(204);
    })
    ..on('POST', '$_path/token', (_) {
      now = {...now, 'has_token': true};
      return const FakeReply(200, {'token': 'ium_example'});
    });
}

Iterable<RecordedRequest> _sent(FakeHub hub, String method) =>
    hub.requests.where((r) => r.method == method && r.path.startsWith(_path));

Future<void> _open(WidgetTester tester, FakeHub hub) async {
  await pumpApp(tester, hub: hub);
  await tester.tap(sidebarPage('Settings'));
  await tester.pumpAndSettle();
}

Future<void> _choose(WidgetTester tester, String days) async {
  await tester.tap(find.byKey(const ValueKey('keep-days')));
  await tester.pumpAndSettle();
  await tester.tap(find.text(days).last);
  await tester.pumpAndSettle();
}

void main() {
  testWidgets('less_history_asks_first', (tester) async {
    final hub = _hub();
    await _open(tester, hub);
    await _choose(tester, '7 days');
    await tester.tap(find.text('Cancel'));
    await tester.pumpAndSettle();
    expect(_sent(hub, 'PATCH'), isEmpty);
    await _choose(tester, '7 days');
    await tester.tap(find.byKey(const ValueKey('confirm')));
    await tester.pumpAndSettle();
    expect(_sent(hub, 'PATCH').single.json, {'keep_days': 7});
    // More deletes nothing.
    await _choose(tester, '90 days');
    expect(_sent(hub, 'PATCH').last.json, {'keep_days': 90});
  });

  testWidgets('the_first_time_makes_a_token_too', (tester) async {
    final hub = _hub(reauth: true);
    await _open(tester, hub);
    expect(find.text('New token'), findsNothing);
    await tester.tap(find.byKey(const ValueKey('metrics-export')));
    await tester.pumpAndSettle();
    await tester.enterText(find.byKey(const ValueKey('code')), '123456');
    await tester.tap(find.byKey(const ValueKey('confirm-code')));
    await tester.pumpAndSettle();
    expect(_sent(hub, 'PATCH').last.json, {'prometheus': true});
    expect(find.text('ium_example'), findsOneWidget);
    await tester.tap(find.text('Done'));
    await tester.pumpAndSettle();
    expect(find.textContaining('not read since'), findsOneWidget);

    // Off and on again keeps it.
    for (var i = 0; i < 2; i++) {
      await tester.tap(find.byKey(const ValueKey('metrics-export')));
      await tester.pumpAndSettle();
    }
    expect(_sent(hub, 'POST'), hasLength(1));
    expect(find.text('ium_example'), findsNothing);
  });

  testWidgets('a_new_token_asks_first', (tester) async {
    final hub = _hub(prometheus: true, hasToken: true);
    await _open(tester, hub);
    await tester.tap(find.text('New token'));
    await tester.pumpAndSettle();
    expect(_sent(hub, 'POST'), isEmpty);
    await tester.tap(find.byKey(const ValueKey('confirm')));
    await tester.pumpAndSettle();
    expect(find.text('ium_example'), findsOneWidget);
  });

  testWidgets('the_scrape_config_names_this_hub', (tester) async {
    String? copied;
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      SystemChannels.platform,
      (call) async {
        if (call.method == 'Clipboard.setData') {
          copied = (call.arguments as Map)['text'] as String;
        }
        return null;
      },
    );
    addTearDown(
      () => tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        null,
      ),
    );
    await _open(tester, _hub(prometheus: true, hasToken: true));
    await tester.tap(find.text('Copy scrape config'));
    await tester.pumpAndSettle();
    expect(copied, contains('"hub.test"'));
  });
}
