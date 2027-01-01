import 'dart:convert';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_events.dart';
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

/// Opens the dialog and asks for a saved file; gives what is written to the
/// place that was picked. Without a [place], none is.
Future<List<String>> _save(
  WidgetTester tester,
  FakeHub hub, {
  String? place = 'content://picked',
  FakeEvents? events,
}) async {
  final saved = <String>[];
  final messenger = tester.binding.defaultBinaryMessenger;
  const channel = MethodChannel('dev.harumi.haruincus/documents');
  messenger.setMockMethodCallHandler(channel, (call) async {
    switch (call.method) {
      case 'create':
        expect(call.arguments, 'web1.rdp');
        return place;
      case 'openWrite':
        return 1;
      case 'write':
        saved.add(utf8.decode((call.arguments as Map)['bytes'] as List<int>));
    }
    return null;
  });
  addTearDown(() => messenger.setMockMethodCallHandler(channel, null));
  // It would be there for other apps to read.
  messenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
    expect(call.method, isNot('Clipboard.setData'));
    return null;
  });
  addTearDown(
    () => messenger.setMockMethodCallHandler(SystemChannels.platform, null),
  );
  await pumpApp(tester, hub: hub, events: events);
  await tester.tap(_key('open:h-a/web1'));
  await tester.pumpAndSettle();
  await tester.tap(_key('rdp:h-a/web1').last);
  await tester.pumpAndSettle();
  await tester.enterText(_key('rdp-label'), 'Laptop');
  await tester.tap(_key('rdp-create-saved'));
  await _pump(tester);
  return saved;
}

bool _canSave(WidgetTester tester) =>
    tester.widget<ButtonStyleButton>(_key('rdp-create-saved')).onPressed !=
    null;

void main() {
  testWidgets('a saved file asks for a fresh code, then is made', (
    tester,
  ) async {
    final hub = _hub();
    final saved = await _save(tester, hub);
    expect(_key('code'), findsOneWidget);
    expect(saved, isEmpty);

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
    expect(saved, [_file]);
    expect(find.text('Laptop (port 3389)'), findsOneWidget);
    expect(_canSave(tester), isTrue);
  });

  testWidgets('without the code nothing is made, and nothing is wrong', (
    tester,
  ) async {
    final hub = _hub();
    final saved = await _save(tester, hub);
    await tester.tap(_key('cancel-code'));
    await _pump(tester);

    expect(hub.sent('POST', _tokens), hasLength(1));
    expect(saved, isEmpty);
    expect(find.text('a fresh code is needed'), findsNothing);
    expect(find.text('No saved .rdp files for this instance.'), findsOneWidget);
    // It can be asked for again, with what was typed.
    expect(find.text('Laptop'), findsOneWidget);
    expect(_canSave(tester), isTrue);
  });

  testWidgets('a session that is fresh is not asked', (tester) async {
    final hub = _hub()..reply('POST', _tokens, _created);
    final saved = await _save(tester, hub);
    expect(_key('code'), findsNothing);
    expect(saved, [_file]);
  });

  testWidgets('what else the hub refuses is said', (tester) async {
    final hub = _hub()
      ..reply(
        'POST',
        _tokens,
        FakeReply.error(409, 'conflict', 'port 3389 is not reachable'),
      );
    final saved = await _save(tester, hub);
    expect(find.text('port 3389 is not reachable'), findsOneWidget);
    expect(saved, isEmpty);
  });

  testWidgets('a file that is saved nowhere is said to be lost', (
    tester,
  ) async {
    final hub = _hub()..reply('POST', _tokens, _created);
    final saved = await _save(tester, hub, place: null);
    expect(saved, isEmpty);
    expect(find.text('Laptop (port 3389)'), findsOneWidget);
    expect(find.textContaining('was not saved'), findsOneWidget);
  });

  testWidgets('an instance that stops meanwhile gets no more files', (
    tester,
  ) async {
    final events = FakeEvents();
    final hub = _hub()..reply('POST', _tokens, _created);
    await _save(tester, hub, events: events);
    expect(_canSave(tester), isTrue);
    events.emit({
      'type': 'instance.updated',
      'instance': instance('h-a', 'alpha', 'web1', status: 'Stopped'),
    });
    await _pump(tester);
    expect(_canSave(tester), isFalse);
    expect(find.textContaining('Instance is not running'), findsOneWidget);
  });
}
