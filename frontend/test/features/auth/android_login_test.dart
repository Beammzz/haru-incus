import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/core/session.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_events.dart';
import '../../support/fake_hub.dart';
import '../../support/harness.dart';

void main() {
  testWidgets('android asks for the server and uses a bearer token', (
    tester,
  ) async {
    final hub = signedInHub()
      ..reply(
        'POST',
        '/api/v1/auth/login',
        const FakeReply(200, {
          'token': 'tok-1',
          'user': {'id': 1, 'username': 'owner'},
        }),
      );
    final store = MemorySessionStore();
    final events = FakeEvents();
    await pumpApp(
      tester,
      hub: hub,
      events: events,
      mode: AuthMode.bearer,
      store: store,
    );

    // First run: no server stored, so the form asks, with the default filled in.
    final server = find.widgetWithText(TextField, 'Server URL');
    expect(server, findsOneWidget);
    expect(find.text('https://incus.example.com'), findsOneWidget);
    expect(hub.requests, isEmpty);

    await tester.enterText(server, 'https://other.example.com/');
    await tester.enterText(find.widgetWithText(TextField, 'Username'), 'owner');
    await tester.enterText(
      find.widgetWithText(TextField, 'Password'),
      'correct horse battery',
    );
    await tester.enterText(
      find.widgetWithText(TextField, '6-digit code'),
      '123456',
    );
    await tester.tap(find.widgetWithText(FilledButton, 'Sign in'));
    await tester.pumpAndSettle();

    final login = hub.sent('POST', '/api/v1/auth/login').single;
    expect(
      login.options.uri.toString(),
      'https://other.example.com/api/v1/auth/login',
    );
    // Android asks for the token in the body.
    expect(login.json, containsPair('bearer', true));
    expect(await store.readServerUrl(), 'https://other.example.com');
    expect(await store.readToken(), 'tok-1');

    final list = hub.sent('GET', '/api/v1/instances').last;
    expect(list.header('Authorization'), 'Bearer tok-1');
    expect(find.text('web1'), findsOneWidget);
    expect(
      events.uris.last.toString(),
      'wss://other.example.com/api/v1/events?all_projects=true',
    );
    expect(events.bearers.last, 'tok-1');
  });

  testWidgets('android does not sign in when the reply has no token', (
    tester,
  ) async {
    final hub = signedOutHub()
      ..reply(
        'POST',
        '/api/v1/auth/login',
        const FakeReply(200, {
          'user': {'id': 1, 'username': 'owner'},
        }),
      );
    final store = MemorySessionStore();
    await pumpApp(tester, hub: hub, mode: AuthMode.bearer, store: store);

    await tester.enterText(
      find.widgetWithText(TextField, 'Server URL'),
      'https://other.example.com',
    );
    await tester.enterText(find.widgetWithText(TextField, 'Username'), 'owner');
    await tester.enterText(
      find.widgetWithText(TextField, 'Password'),
      'correct horse battery',
    );
    await tester.enterText(
      find.widgetWithText(TextField, '6-digit code'),
      '123456',
    );
    await tester.tap(find.widgetWithText(FilledButton, 'Sign in'));
    await tester.pumpAndSettle();

    expect(find.text('The server sent no session token.'), findsOneWidget);
    expect(await store.readToken(), isNull);
    expect(find.widgetWithText(FilledButton, 'Sign in'), findsOneWidget);
  });

  testWidgets('android keeps its token while the hub does not answer', (
    tester,
  ) async {
    final hub = signedInHub()
      ..reply(
        'GET',
        '/api/v1/auth/me',
        FakeReply.error(502, 'bad_gateway', 'the hub is down'),
      )
      ..reply(
        'POST',
        '/api/v1/auth/login',
        FakeReply.error(401, 'bad_credentials', 'bad credentials'),
      );
    final store = MemorySessionStore(
      serverUrl: 'https://one.example.com',
      token: 'tok-1',
    );
    await pumpApp(tester, hub: hub, mode: AuthMode.bearer, store: store);
    expect(find.text('the hub is down'), findsOneWidget);
    expect(await store.readToken(), 'tok-1');

    // The way to another server, which doesn't get this one's token.
    await tester.tap(find.byKey(const ValueKey('to-sign-in')));
    await tester.pumpAndSettle();
    expect(find.text('https://one.example.com'), findsOneWidget);
    await tester.enterText(
      find.widgetWithText(TextField, 'Server URL'),
      'https://two.example.com',
    );
    await tester.tap(find.widgetWithText(FilledButton, 'Sign in'));
    await tester.pumpAndSettle();
    final login = hub.sent('POST', '/api/v1/auth/login').single;
    expect(login.options.uri.host, 'two.example.com');
    expect(login.header('Authorization'), isNull);
  });

  testWidgets('android refuses an http server', (tester) async {
    final hub = signedInHub();
    await pumpApp(
      tester,
      hub: hub,
      mode: AuthMode.bearer,
      store: MemorySessionStore(),
    );

    await tester.enterText(
      find.widgetWithText(TextField, 'Server URL'),
      'http://incus.example.com',
    );
    await tester.tap(find.widgetWithText(FilledButton, 'Sign in'));
    await tester.pumpAndSettle();

    expect(find.text('Use an https:// address.'), findsOneWidget);
    expect(hub.requests, isEmpty);
  });
}
