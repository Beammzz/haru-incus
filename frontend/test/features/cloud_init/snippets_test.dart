import 'dart:async';

import 'package:incusui/features/shell_layout/widgets/sidebar.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/core/api.dart';
import 'package:incusui/core/session.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_hub.dart';
import '../../support/harness.dart';
import '../auth/login_test.dart' show signIn;
import '../create/create_page_test.dart' hide main;
import '../create/linux_page_test.dart' show mode, pickImage;

const snippets = '/api/v1/cloud-init/snippets';
const typedText = '#cloud-config\n# mine\npackages: [git]\n';
const webText = '#cloud-config\npackages: [htop]\n';
const dbText = '#!/bin/sh\necho db\n';
const taken = 'there is already a snippet with this name';

/// The hub's snippets: `web` and, if [two], the script `db`.
class Snippets {
  Snippets({this.two = true}) {
    _add('web', webText);
    if (two) _add('db', dbText);
    hub
      ..on('GET', snippets, (_) {
        final list = [
          for (final row in rows.values) {...row}..remove('text'),
        ];
        list.sort((a, b) => '${a['name']}'.compareTo('${b['name']}'));
        return FakeReply(200, list);
      })
      ..on('POST', snippets, (request) {
        final body = request.json! as Map<String, Object?>;
        final name = (body['name']! as String).trim();
        if (_taken(name, null)) return FakeReply.error(409, 'conflict', taken);
        return FakeReply(201, rows[_add(name, body['text']! as String)]);
      });
  }

  final bool two;
  final hub = signedInHub();
  final rows = <int, Map<String, Object?>>{};
  var _next = 1;

  bool _taken(String name, int? but) =>
      rows.values.any((r) => r['name'] == name && r['id'] != but);

  int _add(String name, String text) {
    final id = _next++;
    rows[id] = {
      'id': id,
      'name': name,
      'text': text,
      'updated_at': fiveMinutesAgo(),
    };
    final path = '$snippets/$id';
    final gone = FakeReply.error(404, 'not_found', 'no such snippet');
    hub
      ..on('GET', path, (_) {
        final row = rows[id];
        return row == null ? gone : FakeReply(200, row);
      })
      ..on('PUT', path, (request) {
        final row = rows[id];
        if (row == null) return gone;
        final body = request.json! as Map<String, Object?>;
        final name = (body['name']! as String).trim();
        if (_taken(name, id)) return FakeReply.error(409, 'conflict', taken);
        row
          ..['name'] = name
          ..['text'] = body['text'];
        return FakeReply(200, row);
      })
      ..on('DELETE', path, (_) {
        return rows.remove(id) == null ? gone : const FakeReply(204);
      });
    return id;
  }

  Map<String, String> get saved => {
    for (final row in rows.values) '${row['name']}': '${row['text']}',
  };
}

/// The create page with Cloud-init on for a Debian container.
Future<void> openCloudInit(
  WidgetTester tester,
  FakeHub hub, {
  Size size = wide,
}) async {
  await openCreate(tester, hub, size: size);
  await mode(tester, 'Linux container');
  await tap(tester, 'step-source');
  await pickImage(tester, 'Debian 13 (trixie)');
  await tap(tester, 'step-setup');
  await tap(tester, 'cloud-init');
  await tester.pumpAndSettle();
}

Future<void> press(WidgetTester tester, String key) async {
  await tap(tester, key);
  await tester.pumpAndSettle();
}

/// Load the snippet [name] from the menu.
Future<void> load(WidgetTester tester, String name) async {
  await press(tester, 'snippet-load');
  await tester.tap(find.widgetWithText(ListTile, name));
  await tester.pumpAndSettle();
}

Future<void> saveAs(WidgetTester tester, String name) async {
  await press(tester, 'snippet-save-as');
  await type(tester, 'snippet-name', name);
  await press(tester, 'snippet-save');
}

/// From anywhere to the snippets page, through Settings.
Future<void> openSnippets(
  WidgetTester tester,
  FakeHub hub, {
  Size size = wide,
}) async {
  await pumpApp(tester, hub: hub, size: size);
  await tester.tap(find.text('Settings'));
  await tester.pumpAndSettle();
  await press(tester, 'snippets');
}

Future<void> open(WidgetTester tester, String name) async {
  await tester.ensureVisible(find.widgetWithText(ListTile, name));
  await tester.pump();
  await tester.tap(find.widgetWithText(ListTile, name));
  await tester.pumpAndSettle();
}

const replaceTitle = 'Replace what you typed?';
const leaveTitle = 'Leave without saving?';
const goneNow =
    'This snippet was deleted elsewhere. Save again to keep it as a new one.';

/// The browser goes to [location], as on its Back button.
Future<void> browse(WidgetTester tester, String location) async {
  await tester.binding.defaultBinaryMessenger.handlePlatformMessage(
    'flutter/navigation',
    const JSONMethodCodec().encodeMethodCall(
      MethodCall('pushRouteInformation', {'location': location, 'state': null}),
    ),
    (_) {},
  );
  await tester.pumpAndSettle();
}

/// The session ends at the next save to [method] [path]. Signing in again
/// gives the user [name].
void expire(
  Snippets fake,
  String method,
  String path, {
  String name = 'owner',
}) {
  fake.hub
    ..reply(method, path, FakeReply.error(401, 'unauthorized', 'expired'))
    ..reply(
      'POST',
      '/api/v1/auth/login',
      FakeReply(200, {
        'token': 'tok-2',
        'user': {'id': name == 'owner' ? 1 : 2, 'username': name},
      }),
    );
}

void main() {
  testWidgets('load_fills_the_form', (tester) async {
    final fake = Snippets();
    await openCloudInit(tester, fake.hub);
    await load(tester, 'web');
    // Nothing was typed, so nothing is asked.
    expect(find.text(replaceTitle), findsNothing);
    expect(typed(tester, 'ci-yaml'), webText);
    expect(find.text('htop'), findsOneWidget);
    // Nor over the snippet as it was loaded.
    await load(tester, 'db');
    expect(find.text(replaceTitle), findsNothing);
    expect(typed(tester, 'ci-yaml'), dbText);
  });

  testWidgets('load_asks_before_replacing', (tester) async {
    final fake = Snippets();
    await openCloudInit(tester, fake.hub);
    await type(tester, 'ci-yaml', typedText);
    await load(tester, 'web');
    expect(find.text(replaceTitle), findsOneWidget);
    await tester.tap(find.text('Cancel').last);
    await tester.pumpAndSettle();
    expect(typed(tester, 'ci-yaml'), typedText);

    await load(tester, 'web');
    await press(tester, 'confirm');
    expect(typed(tester, 'ci-yaml'), webText);
    // A change of the loaded one is typed text again.
    await type(tester, 'ci-yaml', '$webText# more\n');
    await load(tester, 'db');
    expect(find.text(replaceTitle), findsOneWidget);
  });

  testWidgets('what is typed while a snippet loads is asked about', (
    tester,
  ) async {
    final fake = Snippets();
    final reply = Completer<void>();
    fake.hub.hold('GET', '$snippets/1', reply.future);
    await openCloudInit(tester, fake.hub);
    await load(tester, 'web');
    await type(tester, 'ci-yaml', typedText);
    reply.complete();
    await tester.pumpAndSettle();
    expect(find.text(replaceTitle), findsOneWidget);
    expect(typed(tester, 'ci-yaml'), typedText);
  });

  testWidgets('a failed load keeps the text and says why', (tester) async {
    final fake = Snippets();
    fake.hub.reply(
      'GET',
      '$snippets/1',
      FakeReply.error(404, 'not_found', 'no such snippet'),
    );
    await openCloudInit(tester, fake.hub);
    await type(tester, 'ci-yaml', typedText);
    await load(tester, 'web');
    expect(find.textContaining('no such snippet'), findsOneWidget);
    expect(typed(tester, 'ci-yaml'), typedText);
  });

  testWidgets('save_then_load', (tester) async {
    final fake = Snippets();
    await openCloudInit(tester, fake.hub);
    await type(tester, 'ci-yaml', typedText);
    await saveAs(tester, 'mine');
    expect(fake.hub.sent('POST', snippets).single.json, {
      'name': 'mine',
      'text': typedText,
    });
    expect(find.text('Saved snippet “mine”.'), findsOneWidget);
    expect(typed(tester, 'ci-yaml'), typedText);
    // The saved text counts as the one loaded last.
    await load(tester, 'web');
    expect(find.text(replaceTitle), findsNothing);
    await load(tester, 'mine');
    expect(typed(tester, 'ci-yaml'), typedText);
  });

  testWidgets('a failed save keeps the name and says why', (tester) async {
    final fake = Snippets();
    const why = 'text: line 2: this is not valid YAML';
    fake.hub.reply('POST', snippets, FakeReply.error(400, 'bad_request', why));
    await openCloudInit(tester, fake.hub);
    await type(tester, 'ci-yaml', '#cloud-config\n[\n');
    await saveAs(tester, 'mine');
    expect(find.text(why), findsOneWidget);
    expect(typed(tester, 'snippet-name'), 'mine');
    await tester.tap(find.text('Cancel').last);
    await tester.pumpAndSettle();
    expect(typed(tester, 'ci-yaml'), '#cloud-config\n[\n');
  });

  testWidgets('a_taken_name_offers_to_replace', (tester) async {
    final fake = Snippets();
    await openCloudInit(tester, fake.hub);
    await type(tester, 'ci-yaml', typedText);
    await saveAs(tester, ' web ');
    expect(find.text('Replace “web”?'), findsOneWidget);
    await tester.tap(find.text('Cancel').last);
    await tester.pumpAndSettle();
    expect(fake.saved['web'], webText);
    expect(typed(tester, 'snippet-name'), ' web ');

    await press(tester, 'snippet-save');
    await press(tester, 'confirm');
    expect(fake.saved, {'web': typedText, 'db': dbText});
    expect(find.text('Saved snippet “web”.'), findsOneWidget);
    expect(find.byType(Dialog), findsNothing);
  });

  testWidgets('two taps save once', (tester) async {
    final fake = Snippets();
    final reply = Completer<void>();
    fake.hub.hold('POST', snippets, reply.future);
    await openCloudInit(tester, fake.hub);
    await press(tester, 'snippet-save-as');
    await type(tester, 'snippet-name', 'mine');
    await tester.tap(field('snippet-save'));
    await tester.tap(field('snippet-save'));
    await tester.pump();
    reply.complete();
    await tester.pumpAndSettle();
    expect(fake.hub.sent('POST', snippets), hasLength(1));

    // The same on the snippet's own page.
    final put = Completer<void>();
    fake.hub.hold('PUT', '$snippets/1', put.future);
    await tester.tap(find.text('Settings'));
    await tester.pumpAndSettle();
    await press(tester, 'snippets');
    await open(tester, 'web');
    await type(tester, 'ci-yaml', typedText);
    await tester.tap(field('save'));
    await tester.tap(field('save'));
    await tester.pump();
    put.complete();
    await tester.pumpAndSettle();
    expect(fake.hub.sent('PUT', '$snippets/1'), hasLength(1));
  });

  testWidgets('edit_rename_delete', (tester) async {
    final fake = Snippets(two: false);
    await openSnippets(tester, fake.hub);
    expect(find.textContaining('stored readable'), findsOneWidget);

    // New.
    await press(tester, 'snippet-new');
    expect(find.textContaining('stored readable'), findsOneWidget);
    await type(tester, 'snippet-name', 'db');
    await type(tester, 'ci-yaml', dbText);
    await press(tester, 'save');
    expect(fake.saved, {'web': webText, 'db': dbText});
    expect(find.widgetWithText(ListTile, 'db'), findsOneWidget);

    // Edit and rename.
    await open(tester, 'web');
    expect(typed(tester, 'snippet-name'), 'web');
    expect(typed(tester, 'ci-yaml'), webText);
    await type(tester, 'snippet-name', 'base');
    await type(tester, 'ci-yaml', typedText);
    await press(tester, 'save');
    expect(find.text(leaveTitle), findsNothing);
    expect(fake.saved, {'base': typedText, 'db': dbText});
    expect(find.widgetWithText(ListTile, 'base'), findsOneWidget);
    expect(find.widgetWithText(ListTile, 'web'), findsNothing);

    // Delete, asked first.
    await open(tester, 'base');
    await press(tester, 'delete');
    expect(find.text('Delete “base”?'), findsOneWidget);
    await tester.tap(find.text('Cancel').last);
    await tester.pumpAndSettle();
    expect(fake.saved, hasLength(2));
    await press(tester, 'delete');
    await press(tester, 'confirm');
    expect(fake.saved, {'db': dbText});
    expect(find.widgetWithText(ListTile, 'base'), findsNothing);
  });

  testWidgets('renaming to a taken name replaces that snippet', (tester) async {
    final fake = Snippets();
    await openSnippets(tester, fake.hub);
    await open(tester, 'web');
    await type(tester, 'snippet-name', 'db');
    await press(tester, 'save');
    expect(find.text('Replace “db”?'), findsOneWidget);
    await tester.tap(find.text('Cancel').last);
    await tester.pumpAndSettle();
    expect(fake.saved, {'web': webText, 'db': dbText});
    expect(typed(tester, 'snippet-name'), 'db');

    await press(tester, 'save');
    await press(tester, 'confirm');
    expect(fake.saved, {'db': webText});
    expect(find.widgetWithText(ListTile, 'db'), findsOneWidget);
    expect(find.widgetWithText(ListTile, 'web'), findsNothing);
  });

  testWidgets('a failed save or delete on the page keeps the text', (
    tester,
  ) async {
    final fake = Snippets();
    fake.hub
      ..reply(
        'PUT',
        '$snippets/1',
        FakeReply.error(400, 'bad_request', 'text: not saved'),
      )
      ..reply(
        'DELETE',
        '$snippets/1',
        FakeReply.error(500, 'internal', 'not deleted'),
      );
    await openSnippets(tester, fake.hub);
    await open(tester, 'web');
    await type(tester, 'ci-yaml', typedText);
    await press(tester, 'save');
    expect(find.text('text: not saved'), findsOneWidget);
    expect(typed(tester, 'ci-yaml'), typedText);
    await press(tester, 'delete');
    await press(tester, 'confirm');
    expect(find.text('not deleted'), findsOneWidget);
    expect(typed(tester, 'ci-yaml'), typedText);
  });

  testWidgets('leaving_unsaved_changes_asks', (tester) async {
    final fake = Snippets();
    final unload = <bool>[];
    await pumpApp(tester, hub: fake.hub, unload: unload);
    await tester.tap(find.text('Settings'));
    await tester.pumpAndSettle();
    await press(tester, 'snippets');

    // Unchanged: no question.
    await open(tester, 'web');
    await press(tester, 'back');
    expect(find.text(leaveTitle), findsNothing);
    await open(tester, 'web');

    await type(tester, 'ci-yaml', typedText);
    expect(unload, [true]);
    for (final leave in <Future<void> Function()>[
      () => press(tester, 'back'),
      () async {
        await tester.tap(find.text('Instances'));
        await tester.pumpAndSettle();
      },
      // Android's Back.
      () async {
        await tester.binding.handlePopRoute();
        await tester.pumpAndSettle();
      },
    ]) {
      await leave();
      expect(find.text(leaveTitle), findsOneWidget);
      await tester.tap(find.text('Cancel'));
      await tester.pumpAndSettle();
      expect(typed(tester, 'ci-yaml'), typedText);
    }
    await press(tester, 'back');
    await press(tester, 'confirm');
    expect(find.widgetWithText(ListTile, 'web'), findsOneWidget);
    expect(unload, [true, false]);

    // A new one with only a name counts too.
    await press(tester, 'snippet-new');
    await type(tester, 'snippet-name', 'x');
    await press(tester, 'back');
    expect(find.text(leaveTitle), findsOneWidget);
  });

  testWidgets('a_failed_list_offers_retry', (tester) async {
    final fake = Snippets();
    var down = true;
    fake.hub.on(
      'GET',
      snippets,
      (_) => down
          ? FakeReply.error(500, 'internal', 'database is locked')
          : const FakeReply(200, <Object>[]),
    );
    await openSnippets(tester, fake.hub);
    expect(find.textContaining('database is locked'), findsOneWidget);
    down = false;
    await press(tester, 'retry-snippets');
    expect(find.textContaining('No snippets yet'), findsOneWidget);
  });

  testWidgets('the menu offers a retry for a failed list', (tester) async {
    final fake = Snippets();
    var down = true;
    fake.hub.on(
      'GET',
      snippets,
      (_) => down
          ? FakeReply.error(500, 'internal', 'database is locked')
          : const FakeReply(200, <Object>[]),
    );
    await openCloudInit(tester, fake.hub);
    await press(tester, 'snippet-load');
    expect(find.textContaining('database is locked'), findsOneWidget);
    down = false;
    await press(tester, 'retry-snippets');
    expect(find.text('No snippets yet.'), findsOneWidget);
  });

  testWidgets('a failed snippet page offers a retry', (tester) async {
    final fake = Snippets();
    var down = true;
    fake.hub.on(
      'GET',
      '$snippets/1',
      (_) => down
          ? FakeReply.error(500, 'internal', 'database is locked')
          : FakeReply(200, fake.rows[1]),
    );
    await openSnippets(tester, fake.hub);
    await open(tester, 'web');
    expect(find.textContaining('database is locked'), findsOneWidget);
    expect(field('save'), findsNothing);
    down = false;
    await press(tester, 'retry-snippet');
    expect(typed(tester, 'ci-yaml'), webText);
  });

  testWidgets('the snippet pages fit a phone at double text size', (
    tester,
  ) async {
    tester.platformDispatcher.textScaleFactorTestValue = 2;
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    final fake = Snippets();
    await openSnippets(tester, fake.hub, size: const Size(375, 800));
    // The instances page on the way here overflows at this size on its own.
    tester.takeException();
    expect(find.text('Snippets'), findsOneWidget);
    await open(tester, 'web');
    expect(tester.takeException(), isNull);
    await press(tester, 'back');
    expect(tester.takeException(), isNull);
    await press(tester, 'snippet-new');
    expect(tester.takeException(), isNull);
  });

  testWidgets('the menu fits a phone at double text size', (tester) async {
    final fake = Snippets();
    await openCloudInit(tester, fake.hub, size: const Size(375, 800));
    tester.platformDispatcher.textScaleFactorTestValue = 2;
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    await tester.pumpAndSettle();
    expect(tester.takeException(), isNull);
    await press(tester, 'snippet-load');
    expect(tester.takeException(), isNull);
    await tester.tap(find.text('Cancel').last);
    await tester.pumpAndSettle();
    await press(tester, 'snippet-save-as');
    expect(tester.takeException(), isNull);
  });

  testWidgets('a 401 at save keeps the text for after sign-in', (tester) async {
    final fake = Snippets();
    final unload = <bool>[];
    await pumpApp(tester, hub: fake.hub, unload: unload);
    await browse(tester, '/settings/snippets/1');
    await type(tester, 'snippet-name', 'mine');
    await type(tester, 'ci-yaml', typedText);
    expire(fake, 'PUT', '$snippets/1');
    await press(tester, 'save');
    expect(field('ci-yaml'), findsNothing);
    expect(find.text(leaveTitle), findsNothing);

    // Also if the snippet can't be read any more.
    fake.hub.reply(
      'GET',
      '$snippets/1',
      FakeReply.error(404, 'not_found', 'no such snippet'),
    );
    await signIn(tester);
    expect(typed(tester, 'snippet-name'), 'mine');
    expect(typed(tester, 'ci-yaml'), typedText);
    expect(unload.last, isTrue);
    await press(tester, 'back');
    expect(find.text(leaveTitle), findsOneWidget);

    // Left on purpose: it is gone.
    await press(tester, 'confirm');
    fake.hub.reply('GET', '$snippets/1', FakeReply(200, fake.rows[1]));
    await open(tester, 'web');
    expect(typed(tester, 'ci-yaml'), webText);
    expect(unload.last, isFalse);
  });

  testWidgets('a new snippet survives a 401 until it is saved', (tester) async {
    final fake = Snippets();
    await openSnippets(tester, fake.hub);
    await press(tester, 'snippet-new');
    await type(tester, 'snippet-name', 'mine');
    await type(tester, 'ci-yaml', typedText);
    expire(fake, 'POST', snippets);
    await press(tester, 'save');
    fake.hub.on('POST', snippets, (request) {
      final body = request.json! as Map<String, Object?>;
      fake.rows[9] = {...body, 'id': 9, 'updated_at': fiveMinutesAgo()};
      return FakeReply(201, fake.rows[9]);
    });
    await signIn(tester);
    expect(typed(tester, 'snippet-name'), 'mine');
    expect(typed(tester, 'ci-yaml'), typedText);
    await press(tester, 'save');
    expect(fake.saved['mine'], typedText);
    await press(tester, 'snippet-new');
    expect(typed(tester, 'snippet-name'), '');
    expect(typed(tester, 'ci-yaml'), '#cloud-config\n');
  });

  testWidgets('another user gets nothing of the text', (tester) async {
    final fake = Snippets();
    await openSnippets(tester, fake.hub);
    await open(tester, 'web');
    await type(tester, 'ci-yaml', typedText);
    expire(fake, 'PUT', '$snippets/1', name: 'other');
    await press(tester, 'save');
    await signIn(tester);
    expect(typed(tester, 'ci-yaml'), webText);
    await press(tester, 'back');
    expect(find.text(leaveTitle), findsNothing);
  });

  testWidgets('another server gets nothing of the text', (tester) async {
    final fake = Snippets();
    final store = MemorySessionStore(
      serverUrl: 'https://one.example.com',
      token: 'tok-1',
    );
    await pumpApp(tester, hub: fake.hub, mode: AuthMode.bearer, store: store);
    await browse(tester, '/settings/snippets/1');
    await type(tester, 'ci-yaml', typedText);
    expire(fake, 'PUT', '$snippets/1');
    await press(tester, 'save');
    await tester.enterText(
      find.widgetWithText(TextField, 'Server URL'),
      'https://two.example.com',
    );
    await signIn(tester);
    expect(typed(tester, 'ci-yaml'), webText);
  });

  testWidgets('a rename whose old snippet stays says that it was saved', (
    tester,
  ) async {
    final fake = Snippets();
    fake.hub.reply(
      'DELETE',
      '$snippets/1',
      FakeReply.error(500, 'internal', 'database is locked'),
    );
    await openSnippets(tester, fake.hub);
    await open(tester, 'web');
    await type(tester, 'snippet-name', 'db');
    await press(tester, 'save');
    await press(tester, 'confirm');
    expect(
      find.text(
        "Saved, but the old snippet couldn't be deleted: database is locked",
      ),
      findsOneWidget,
    );
    expect(fake.saved, {'web': webText, 'db': webText});
    expect(typed(tester, 'snippet-name'), 'db');
  });

  testWidgets('a rename whose old snippet is gone already succeeds', (
    tester,
  ) async {
    final fake = Snippets();
    fake.hub.on('DELETE', '$snippets/1', (_) {
      fake.rows.remove(1);
      return FakeReply.error(404, 'not_found', 'no such snippet');
    });
    await openSnippets(tester, fake.hub);
    await open(tester, 'web');
    await type(tester, 'snippet-name', 'db');
    await press(tester, 'save');
    await press(tester, 'confirm');
    expect(fake.saved, {'db': webText});
    expect(find.text('Saved snippet “db”.'), findsOneWidget);
    expect(find.widgetWithText(ListTile, 'db'), findsOneWidget);
  });

  testWidgets('a snippet deleted elsewhere can be saved as a new one', (
    tester,
  ) async {
    final fake = Snippets();
    await openSnippets(tester, fake.hub);
    await open(tester, 'web');
    fake.rows.remove(1);
    await press(tester, 'save');
    expect(find.text(goneNow), findsOneWidget);
    expect(find.text('New snippet'), findsOneWidget);
    expect(field('delete'), findsNothing);
    // It is only here now, so leaving asks.
    await press(tester, 'back');
    expect(find.text(leaveTitle), findsOneWidget);
    await tester.tap(find.text('Cancel'));
    await tester.pumpAndSettle();
    await press(tester, 'save');
    expect(fake.saved, {'db': dbText, 'web': webText});
    expect(find.widgetWithText(ListTile, 'web'), findsOneWidget);
  });

  testWidgets('deleting a snippet that is gone counts as done', (tester) async {
    final fake = Snippets();
    await openSnippets(tester, fake.hub);
    await open(tester, 'web');
    fake.rows.remove(1);
    await press(tester, 'delete');
    await press(tester, 'confirm');
    expect(find.text('Snippets'), findsOneWidget);
    expect(find.widgetWithText(ListTile, 'web'), findsNothing);
  });

  testWidgets('a save that ends closes the leave question', (tester) async {
    final fake = Snippets();
    await openSnippets(tester, fake.hub);
    await open(tester, 'web');
    await type(tester, 'ci-yaml', typedText);
    final put = Completer<void>();
    fake.hub.hold('PUT', '$snippets/1', put.future);
    await tap(tester, 'save');
    // To another place than the save goes to by itself.
    await tester.tap(sidebarPage('Hosts'));
    await tester.pumpAndSettle();
    expect(find.text(leaveTitle), findsOneWidget);
    put.complete();
    await tester.pumpAndSettle();
    expect(find.text(leaveTitle), findsNothing);
    expect(find.text('Add host'), findsOneWidget);
  });

  testWidgets('what is typed during a save stays and is unsaved', (
    tester,
  ) async {
    final fake = Snippets();
    await openSnippets(tester, fake.hub);
    await press(tester, 'snippet-new');
    await type(tester, 'snippet-name', 'mine');
    final post = Completer<void>();
    fake.hub.hold('POST', snippets, post.future);
    await tap(tester, 'save');
    await type(tester, 'ci-yaml', typedText);
    post.complete();
    await tester.pumpAndSettle();
    expect(find.text(leaveTitle), findsOneWidget);
    await tester.tap(find.text('Cancel'));
    await tester.pumpAndSettle();
    expect(typed(tester, 'ci-yaml'), typedText);
    // It exists now.
    expect(find.text('Snippet'), findsOneWidget);
    expect(field('delete'), findsOneWidget);
  });

  testWidgets('browser Back asks, and Settings stays highlighted', (
    tester,
  ) async {
    final fake = Snippets();
    int highlighted() => sidebarSelected(tester);
    await openSnippets(tester, fake.hub);
    expect(highlighted(), 9);
    await open(tester, 'web');
    expect(highlighted(), 9);
    await type(tester, 'ci-yaml', typedText);
    await browse(tester, '/settings/snippets');
    expect(find.text(leaveTitle), findsOneWidget);
    await tester.tap(find.text('Cancel'));
    await tester.pumpAndSettle();
    expect(typed(tester, 'ci-yaml'), typedText);
  });

  testWidgets('an unknown id says so', (tester) async {
    final fake = Snippets();
    fake.hub.reply(
      'GET',
      '$snippets/0',
      FakeReply.error(404, 'not_found', 'no such snippet'),
    );
    await pumpApp(tester, hub: fake.hub);
    await browse(tester, '/settings/snippets/nope');
    expect(find.textContaining('no such snippet'), findsOneWidget);
    expect(field('save'), findsNothing);
  });

  testWidgets('a question with a long name fits a small phone', (tester) async {
    final fake = Snippets();
    final name = 'Web server with nginx and backups ' * 3;
    fake.rows[1]!['name'] = name;
    await openSnippets(tester, fake.hub, size: const Size(375, 640));
    await open(tester, name);
    tester.platformDispatcher.textScaleFactorTestValue = 2;
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    await tester.pumpAndSettle();
    expect(tester.takeException(), isNull);
    await press(tester, 'delete');
    expect(tester.takeException(), isNull);
  });

  testWidgets('an old save that ends leaves a restored draft', (tester) async {
    final fake = Snippets();
    await openSnippets(tester, fake.hub);
    await open(tester, 'web');
    await type(tester, 'ci-yaml', typedText);
    final put = Completer<void>();
    fake.hub.hold('PUT', '$snippets/1', put.future);
    await tap(tester, 'save');
    // Another request finds the session gone.
    expire(fake, 'DELETE', '$snippets/2');
    final api = ProviderScope.containerOf(tester.element(find.byType(Sidebar)))
        .read(apiProvider);
    unawaited(api.cloudInit.deleteSnippet(id: 2).catchError((Object _) {}));
    await tester.pumpAndSettle();
    await signIn(tester);
    put.complete();
    await tester.pumpAndSettle();
    await type(tester, 'ci-yaml', '$typedText# more\n');
    tester.view.physicalSize = narrow;
    await tester.pumpAndSettle();
    tester.view.physicalSize = wide;
    await tester.pumpAndSettle();
    expect(typed(tester, 'ci-yaml'), '$typedText# more\n');
  });

  testWidgets('a delete that ends closes the leave question', (tester) async {
    final fake = Snippets();
    await openSnippets(tester, fake.hub);
    await open(tester, 'web');
    await type(tester, 'ci-yaml', typedText);
    final gone = Completer<void>();
    fake.hub.hold('DELETE', '$snippets/1', gone.future);
    await press(tester, 'delete');
    await tap(tester, 'confirm');
    await tester.pumpAndSettle();
    await tester.tap(sidebarPage('Hosts'));
    await tester.pumpAndSettle();
    expect(find.text(leaveTitle), findsOneWidget);
    gone.complete();
    await tester.pumpAndSettle();
    expect(find.text(leaveTitle), findsNothing);
    expect(find.text('Add host'), findsOneWidget);
  });

  testWidgets('Leave after a save goes where the user wanted', (tester) async {
    final fake = Snippets();
    await openSnippets(tester, fake.hub);
    await open(tester, 'web');
    await type(tester, 'ci-yaml', typedText);
    final put = Completer<void>();
    fake.hub.hold('PUT', '$snippets/1', put.future);
    await tap(tester, 'save');
    await type(tester, 'ci-yaml', '$typedText# more\n');
    await tester.tap(sidebarPage('Hosts'));
    await tester.pumpAndSettle();
    put.complete();
    await tester.pumpAndSettle();
    // Still unsaved, so still asked.
    await press(tester, 'confirm');
    expect(find.text('Add host'), findsOneWidget);
  });
}
