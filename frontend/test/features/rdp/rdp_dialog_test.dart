import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_hub.dart';
import '../../support/harness.dart';

const _web = '/api/v1/hosts/h-a/instances/web1';
const _tokens = '$_web/rdp/tokens';
const _reauth = '/api/v1/auth/reauth';
const _file = 'gatewayaccesstoken:s:made-for-the-test';

Finder _key(String key) => find.byKey(ValueKey(key));

const _created = FakeReply(201, {
  'token': {
    'id': 7,
    'label': 'Laptop',
    'port': 3389,
    'target_uuid': '00000000-0000-4000-8000-000000000000',
    'created_at': 1797742800,
  },
  'rdp_file': _file,
  'filename': 'web1.rdp',
});

/// A hub that wants a fresh code before it saves a file.
FakeHub _hub() {
  final hub = signedInHub()
    ..reply(
      'GET',
      _web,
      FakeReply(200, instanceDetail(instance('h-a', 'alpha', 'web1'))),
    )
    ..reply('GET', _tokens, const FakeReply(200, <Object>[]))
    ..reply('POST', _reauth, const FakeReply(204));
  hub.on(
    'POST',
    _tokens,
    (_) => hub.sent('POST', _reauth).isEmpty
        ? FakeReply.error(403, 'reauth_required', 'a fresh code is needed')
        : _created,
  );
  return hub;
}

/// The button spins for as long as a code is asked for, so this can't settle.
Future<void> _pump(WidgetTester tester) async {
  for (var i = 0; i < 10; i++) {
    await tester.pump(const Duration(milliseconds: 100));
  }
}

/// Opens the dialog and asks for a saved file; gives what the clipboard gets,
/// which is where a file goes in tests.
Future<List<String>> _save(WidgetTester tester, FakeHub hub) async {
  final copied = <String>[];
  final messenger = tester.binding.defaultBinaryMessenger;
  messenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
    if (call.method == 'Clipboard.setData') {
      copied.add((call.arguments as Map)['text'] as String);
    }
    return null;
  });
  addTearDown(
    () => messenger.setMockMethodCallHandler(SystemChannels.platform, null),
  );
  await pumpApp(tester, hub: hub);
  await tester.tap(_key('open:h-a/web1'));
  await tester.pumpAndSettle();
  await tester.tap(_key('rdp:h-a/web1').last);
  await tester.pumpAndSettle();
  await tester.enterText(_key('rdp-label'), 'Laptop');
  await tester.tap(_key('rdp-create-saved'));
  await _pump(tester);
  return copied;
}

bool _canSave(WidgetTester tester) =>
    tester.widget<ButtonStyleButton>(_key('rdp-create-saved')).onPressed !=
    null;

void main() {
  testWidgets('a saved file asks for a fresh code, then is made', (
    tester,
  ) async {
    final hub = _hub();
    final copied = await _save(tester, hub);
    expect(_key('code'), findsOneWidget);
    expect(copied, isEmpty);

    await tester.enterText(_key('code'), '123456');
    await tester.tap(_key('confirm-code'));
    await _pump(tester);

    expect(_key('code'), findsNothing);
    expect(hub.sent('POST', _reauth).single.json, {'totp': '123456'});
    expect(hub.sent('POST', _tokens), hasLength(2));
    expect(hub.sent('POST', _tokens).last.json, {
      'label': 'Laptop',
      'port': 3389,
    });
    expect(copied, [_file]);
    expect(find.text('Laptop (port 3389)'), findsOneWidget);
    expect(_canSave(tester), isTrue);
  });

  testWidgets('without the code nothing is made, and nothing is wrong', (
    tester,
  ) async {
    final hub = _hub();
    final copied = await _save(tester, hub);
    await tester.tap(_key('cancel-code'));
    await _pump(tester);

    expect(hub.sent('POST', _tokens), hasLength(1));
    expect(copied, isEmpty);
    expect(find.text('a fresh code is needed'), findsNothing);
    expect(find.text('No saved .rdp files for this instance.'), findsOneWidget);
    // It can be asked for again, with what was typed.
    expect(find.text('Laptop'), findsOneWidget);
    expect(_canSave(tester), isTrue);
  });

  testWidgets('a session that is fresh is not asked', (tester) async {
    final hub = _hub()..reply('POST', _tokens, _created);
    final copied = await _save(tester, hub);
    expect(_key('code'), findsNothing);
    expect(copied, [_file]);
  });

  testWidgets('what else the hub refuses is said', (tester) async {
    final hub = _hub()
      ..reply(
        'POST',
        _tokens,
        FakeReply.error(409, 'conflict', 'port 3389 is not reachable'),
      );
    final copied = await _save(tester, hub);
    expect(find.text('port 3389 is not reachable'), findsOneWidget);
    expect(copied, isEmpty);
  });
}
