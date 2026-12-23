import 'dart:async';

import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_hub.dart';
import '../../support/harness.dart';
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
  await pickImage(tester, 'Debian 13 (trixie)');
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
    await tester.tap(find.text('Cancel'));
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
    await tester.tap(find.text('Cancel'));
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
    await tester.tap(find.text('Cancel'));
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
    await tester.tap(find.text('Cancel'));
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
    await tester.tap(find.text('Cancel'));
    await tester.pumpAndSettle();
    await press(tester, 'snippet-save-as');
    expect(tester.takeException(), isNull);
  });
}
