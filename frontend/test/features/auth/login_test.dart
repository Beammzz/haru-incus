import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_hub.dart';
import '../../support/harness.dart';

Future<void> signIn(WidgetTester tester) async {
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
}

void main() {
  testWidgets('login_flow_navigates_to_instances', (tester) async {
    final hub = signedOutHub();
    hub.on('POST', '/api/v1/auth/login', (request) {
      // Once signed in, `me` works.
      hub.reply(
        'GET',
        '/api/v1/auth/me',
        const FakeReply(200, {
          'user': {'id': 1, 'username': 'owner'},
          'fresh': true,
        }),
      );
      // The web app never gets the token in the body, only the cookie.
      return const FakeReply(200, {
        'user': {'id': 1, 'username': 'owner'},
      });
    });
    await pumpApp(tester, hub: hub);

    expect(find.widgetWithText(FilledButton, 'Sign in'), findsOneWidget);
    // Signed out, so the instance list was never shown.
    expect(find.text('web1'), findsNothing);

    await signIn(tester);

    final login = hub.sent('POST', '/api/v1/auth/login').single;
    expect(login.json, {
      'username': 'owner',
      'password': 'correct horse battery',
      'totp': '123456',
      // No `bearer`: the web app does not ask for the token.
    });
    // Web: cookie session, so writes carry the CSRF header and no bearer.
    expect(login.header('X-Incus-UI'), '1');
    expect(login.header('Authorization'), isNull);
    expect(find.widgetWithText(FilledButton, 'Sign in'), findsNothing);
    expect(find.text('web1'), findsOneWidget);
    expect(find.text('Instances'), findsWidgets);
  });

  testWidgets('bad_credentials_shows_message', (tester) async {
    final hub = signedOutHub()
      ..reply(
        'POST',
        '/api/v1/auth/login',
        FakeReply.error(401, 'bad_credentials', 'bad credentials'),
      );
    await pumpApp(tester, hub: hub);

    await signIn(tester);

    expect(find.text('Wrong username, password or code.'), findsOneWidget);
    expect(find.widgetWithText(FilledButton, 'Sign in'), findsOneWidget);
    expect(find.text('web1'), findsNothing);
  });

  testWidgets('a 401 anywhere goes back to sign-in', (tester) async {
    final hub = signedInHub()
      ..reply(
        'GET',
        '/api/v1/instances',
        FakeReply.error(401, 'unauthorized', 'session expired'),
      );
    await pumpApp(tester, hub: hub);

    expect(find.widgetWithText(FilledButton, 'Sign in'), findsOneWidget);

    // Signing in again reads the lists afresh (nothing stale or failed kept).
    hub
      ..reply(
        'GET',
        '/api/v1/instances',
        FakeReply(200, [instance('h-a', 'alpha', 'web9')]),
      )
      ..reply(
        'POST',
        '/api/v1/auth/login',
        const FakeReply(200, {
          'token': 'abc',
          'user': {'id': 1, 'username': 'owner'},
        }),
      );
    await signIn(tester);
    expect(find.text('web9'), findsOneWidget);
  });

  testWidgets('sign out from settings goes back to sign-in', (tester) async {
    final hub = signedInHub()
      ..reply('POST', '/api/v1/auth/logout', const FakeReply(204));
    await pumpApp(tester, hub: hub);

    await tester.tap(
      find.descendant(
        of: find.byType(NavigationRail),
        matching: find.text('Settings'),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text('owner'), findsOneWidget);
    await tester.tap(find.text('Sign out'));
    await tester.pumpAndSettle();

    final logout = hub.sent('POST', '/api/v1/auth/logout').single;
    expect(logout.header('X-Incus-UI'), '1');
    expect(find.widgetWithText(FilledButton, 'Sign in'), findsOneWidget);
  });

  testWidgets('a sign-out the hub did not do is not shown as one', (
    tester,
  ) async {
    final hub = signedInHub()
      ..reply(
        'POST',
        '/api/v1/auth/logout',
        FakeReply.error(502, 'bad_gateway', 'the hub is down'),
      );
    await pumpApp(tester, hub: hub);
    await tester.tap(
      find.descendant(
        of: find.byType(NavigationRail),
        matching: find.text('Settings'),
      ),
    );
    await tester.pumpAndSettle();
    await tester.tap(find.text('Sign out'));
    await tester.pumpAndSettle();

    expect(find.text('Still signed in: the hub is down'), findsOneWidget);
    expect(find.text('owner'), findsOneWidget);
    expect(find.widgetWithText(FilledButton, 'Sign in'), findsNothing);
  });

  testWidgets('a hub that does not answer is no sign-out', (tester) async {
    final hub = signedInHub()
      ..reply(
        'GET',
        '/api/v1/auth/me',
        FakeReply.error(502, 'bad_gateway', 'the hub is down'),
      );
    await pumpApp(tester, hub: hub);

    expect(find.text('the hub is down'), findsOneWidget);
    expect(find.widgetWithText(FilledButton, 'Sign in'), findsNothing);
    // The server is the web app's own.
    expect(find.byKey(const ValueKey('to-sign-in')), findsNothing);

    hub.reply(
      'GET',
      '/api/v1/auth/me',
      const FakeReply(200, {
        'user': {'id': 1, 'username': 'owner'},
        'fresh': false,
      }),
    );
    await tester.tap(find.byKey(const ValueKey('retry')));
    await tester.pumpAndSettle();
    expect(find.text('web1'), findsOneWidget);
  });

  testWidgets('after a 401 and signing in again, offline rows are disabled', (
    tester,
  ) async {
    // The session expired: the first host list read is a 401.
    final hub = signedInHub()
      ..reply(
        'GET',
        '/api/v1/hosts',
        FakeReply.error(401, 'unauthorized', 'session expired'),
      );
    await pumpApp(tester, hub: hub);
    expect(find.widgetWithText(FilledButton, 'Sign in'), findsOneWidget);

    hub
      ..reply('GET', '/api/v1/hosts', FakeReply(200, defaultHosts()))
      ..reply(
        'POST',
        '/api/v1/auth/login',
        const FakeReply(200, {
          'token': 'abc',
          'user': {'id': 1, 'username': 'owner'},
        }),
      );
    await signIn(tester);

    expect(find.text('cache1'), findsOneWidget);
    expect(find.textContaining('last seen'), findsOneWidget);
    final stop = tester.widget<IconButton>(
      find.byKey(const ValueKey('stop:h-b/cache1')),
    );
    expect(stop.onPressed, isNull);
    final dimmed = tester.widget<Opacity>(
      find.ancestor(of: find.text('cache1'), matching: find.byType(Opacity)),
    );
    expect(dimmed.opacity, lessThan(1));
  });

  testWidgets('signing out and in again reads the lists afresh', (
    tester,
  ) async {
    final hub = signedInHub()
      ..reply('POST', '/api/v1/auth/logout', const FakeReply(204))
      ..reply(
        'POST',
        '/api/v1/auth/login',
        const FakeReply(200, {
          'token': 'abc',
          'user': {'id': 1, 'username': 'owner'},
        }),
      );
    await pumpApp(tester, hub: hub);
    await tester.tap(
      find.descendant(
        of: find.byType(NavigationRail),
        matching: find.text('Hosts'),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text('beta'), findsOneWidget);
    await tester.tap(
      find.descendant(
        of: find.byType(NavigationRail),
        matching: find.text('Settings'),
      ),
    );
    await tester.pumpAndSettle();
    await tester.tap(find.text('Sign out'));
    await tester.pumpAndSettle();

    // Another server, or the same one changed: the old list must not show.
    hub.reply('GET', '/api/v1/hosts', FakeReply(200, [host('h-z', 'zeta')]));
    await signIn(tester);
    await tester.tap(
      find.descendant(
        of: find.byType(NavigationRail),
        matching: find.text('Hosts'),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text('zeta'), findsOneWidget);
    expect(find.text('beta'), findsNothing);
  });
}
