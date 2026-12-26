import 'dart:async';
import 'dart:convert';

import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:incusui/core/api.dart';
import 'package:incusui/features/files/providers/files_providers.dart';
import 'package:incusui/features/terminal/providers/open_shells.dart';
import 'package:incusui/router.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_device.dart';
import '../../support/fake_hub.dart';
import '../../support/fake_shells.dart';
import '../../support/harness.dart';

const _web = '/api/v1/hosts/h-a/instances/web1';
const _files = '$_web/files';
const _content = '$_files/content';
const _host = '/api/v1/hosts/h-a/files';

Map<String, Object?> _entry(
  String name, {
  String kind = 'file',
  int size = 5,
  String? target,
  String? targetKind,
}) => {
  'name': name,
  'kind': kind,
  'size': size,
  'mode': 420,
  'uid': 0,
  'gid': 0,
  'modified': 1797742800,
  'target': target,
  'target_kind': targetKind,
};

FakeReply _folder(List<Map<String, Object?>> entries, {bool more = false}) =>
    FakeReply(200, {'entries': entries, 'truncated': more});

const _done = FakeReply(204);

/// `/` has a folder, two files and a link; the folder `etc` one file, `hosts`.
FakeHub _hub() => signedInHub()
  ..reply(
    'GET',
    _web,
    FakeReply(200, instanceDetail(instance('h-a', 'alpha', 'web1'))),
  )
  ..on(
    'GET',
    _files,
    (request) => switch (request.query['path']) {
      '/' => _folder([
        _entry('notes.txt'),
        _entry('big.iso', size: 3 * 1024 * 1024),
        _entry('etc', kind: 'folder'),
        _entry('conf', kind: 'link', target: '/etc', targetKind: 'folder'),
      ]),
      '/etc' => _folder([_entry('hosts')]),
      _ => FakeReply.error(404, 'not_found', 'no such file or folder'),
    },
  )
  ..reply('GET', _content, FakeReply(200, utf8.encode('one\ntwo\n')));

Finder _key(String value) => find.byKey(ValueKey(value));

ProviderContainer _container(WidgetTester tester) =>
    ProviderScope.containerOf(tester.element(find.byType(MaterialApp)));

GoRouter _router(WidgetTester tester) =>
    _container(tester).read(routerProvider);

Uri _at(WidgetTester tester) =>
    _router(tester).routerDelegate.currentConfiguration.uri;

Future<void> _open(
  WidgetTester tester,
  FakeHub hub, {
  FakeDevice? device,
  FakeShells? shells,
  List<bool>? unload,
  Size size = wide,
  String at = '/hosts/h-a/instances/web1?tab=files',
}) async {
  await pumpApp(
    tester,
    hub: hub,
    device: device,
    shells: shells,
    unload: unload,
    size: size,
  );
  _router(tester).go(at);
  await tester.pumpAndSettle();
}

Future<void> _tap(WidgetTester tester, Finder what) async {
  await tester.tap(what);
  await tester.pumpAndSettle();
}

/// Picks [action] in the menu of [name].
Future<void> _menu(WidgetTester tester, String name, String action) async {
  await _tap(tester, _key('menu:$name'));
  await _tap(tester, find.text(action).last);
}

const _editNotes =
    '/hosts/h-a/instances/web1/edit?tab=files&path=%2F&file=notes.txt';

void main() {
  for (final size in [wide, narrow]) {
    testWidgets('folders_come_first_at_${size.width}', (tester) async {
      await _open(tester, _hub(), size: size);
      final tops = [
        for (final name in ['conf', 'etc', 'big.iso', 'notes.txt'])
          tester.getTopLeft(_key('entry:$name')).dy,
      ];
      expect(tops, [...tops]..sort());
      expect(find.textContaining('3.0 MiB'), findsOne);
      expect(find.textContaining('→ /etc'), findsOne);
    });
  }

  testWidgets('a_folder_opens_and_is_in_the_url', (tester) async {
    await _open(tester, _hub());
    await _tap(tester, _key('entry:etc'));
    expect(_at(tester).queryParameters, {'tab': 'files', 'path': '/etc'});
    expect(_key('entry:hosts'), findsOne);
    await _tap(tester, _key('crumb:/'));
    expect(_key('entry:etc'), findsOne);
  });

  testWidgets('back_goes_up_one_folder_then_to_the_list', (tester) async {
    await _open(
      tester,
      _hub(),
      at: '/hosts/h-a/instances/web1?tab=files&path=%2Fetc',
    );
    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    expect(_at(tester).queryParameters['path'], '/');
    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    expect(_at(tester).path, '/instances');
  });

  testWidgets('a_missing_folder_says_so', (tester) async {
    await _open(
      tester,
      _hub(),
      at: '/hosts/h-a/instances/web1?tab=files&path=%2Fnope',
    );
    expect(find.text("There's no such folder."), findsOne);
  });

  testWidgets('a_cut_list_says_so', (tester) async {
    final hub = _hub()
      ..reply('GET', _files, _folder([_entry('a')], more: true));
    await _open(tester, hub);
    expect(find.textContaining('Only 1 entries are shown.'), findsOne);
  });

  testWidgets('a_name_that_is_not_utf8_has_no_actions', (tester) async {
    final hub = _hub()..reply('GET', _files, _folder([_entry('b\uFFFDd')]));
    await _open(tester, hub);
    final row = tester.widget<ListTile>(_key('entry:b\uFFFDd'));
    expect(row.onTap, null);
    await _tap(tester, _key('menu:b\uFFFDd'));
    expect(find.text('Delete'), findsNothing);
  });

  testWidgets('a_new_folder_is_made_here', (tester) async {
    final hub = _hub()..reply('POST', '$_files/folder', _done);
    await _open(tester, hub);
    await _tap(tester, _key('new-folder'));
    await tester.enterText(_key('file-name'), 'a/b');
    await _tap(tester, _key('confirm'));
    expect(find.text("A name can't have a / in it."), findsOne);
    await tester.enterText(_key('file-name'), 'new');
    await _tap(tester, _key('confirm'));
    expect(hub.sent('POST', '$_files/folder').single.json, {'path': '/new'});
    expect(hub.sent('GET', _files), hasLength(2));
  });

  testWidgets('a_file_is_renamed', (tester) async {
    final hub = _hub()
      ..reply(
        'POST',
        '$_files/move',
        FakeReply.error(409, 'file_exists', 'it exists'),
      );
    await _open(tester, hub);
    await _menu(tester, 'notes.txt', 'Rename');
    await tester.enterText(_key('file-name'), 'todo.txt');
    await _tap(tester, _key('confirm'));
    expect(hub.sent('POST', '$_files/move').single.json, {
      'path': '/notes.txt',
      'to': '/todo.txt',
    });
    expect(find.text('There is already something with this name.'), findsOne);
  });

  testWidgets('a_full_folder_asks_for_its_name', (tester) async {
    final hub = _hub()
      ..on(
        'DELETE',
        _files,
        (request) => request.query['recursive'] == true
            ? _done
            : FakeReply.error(409, 'not_empty', 'not empty'),
      );
    await _open(tester, hub);
    await _menu(tester, 'etc', 'Delete');
    await _tap(tester, _key('confirm'));
    expect(hub.sent('DELETE', _files), hasLength(1));
    // Not before the name is typed.
    await _tap(tester, _key('confirm'));
    expect(hub.sent('DELETE', _files), hasLength(1));
    await tester.enterText(find.byType(TextField), 'etc');
    await tester.pump();
    await _tap(tester, _key('confirm'));
    expect(hub.sent('DELETE', _files).last.query, {
      'path': '/etc',
      'recursive': true,
    });
    expect(find.text('Deleting etc…'), findsNothing);
  });

  group('transfers', () {
    testWidgets('an_upload_asks_before_it_replaces', (tester) async {
      final device = FakeDevice()
        ..picks = const [
          FakeFile('fresh.txt', 4),
          FakeFile('notes.txt', 4),
          FakeFile('etc', 4),
        ];
      await _open(tester, _hub(), device: device);
      await _tap(tester, _key('upload'));
      expect(device.uploads, ['/fresh.txt']);
      expect(find.text('Replace notes.txt?'), findsOne);
      await _tap(tester, _key('confirm'));
      // Never in the place of a folder.
      expect(device.uploads, ['/fresh.txt', '/notes.txt!']);
      expect(find.byType(AlertDialog), findsNothing);
    });

    testWidgets('a_cancelled_upload_ends', (tester) async {
      final device = FakeDevice()
        ..picks = const [FakeFile('a', 4), FakeFile('b', 4)]
        ..gate = Completer<void>().future;
      await _open(tester, _hub(), device: device);
      await tester.tap(_key('upload'));
      await tester.pump();
      await tester.pump(const Duration(seconds: 1));
      expect(find.text('2 B of 4 B'), findsOne);
      await _tap(tester, _key('cancel-transfer'));
      expect(find.byType(AlertDialog), findsNothing);
      expect(device.uploads, ['/a']);
      expect(find.textContaining('Uploaded'), findsNothing);
    });

    testWidgets('a_failed_upload_says_why', (tester) async {
      final device = FakeDevice()
        ..picks = const [FakeFile('a', 4)]
        ..failure = const HubError('files_failed', 'the disk is full');
      await _open(tester, _hub(), device: device);
      await _tap(tester, _key('upload'));
      expect(find.text('the disk is full'), findsOne);
      expect(find.byType(AlertDialog), findsNothing);
    });

    testWidgets('a_large_file_is_downloaded', (tester) async {
      final device = FakeDevice();
      await _open(tester, _hub(), device: device);
      await _tap(tester, _key('entry:big.iso'));
      await _tap(tester, _key('confirm'));
      expect(device.downloads, ['$_content?/big.iso as big.iso']);
      expect(find.text('Downloaded big.iso.'), findsOne);
    });
  });

  testWidgets('host_files_ask_for_a_code', (tester) async {
    var fresh = false;
    final hub = _hub()
      ..on(
        'GET',
        _host,
        (_) => fresh
            ? _folder([_entry('hostname')])
            : FakeReply.error(403, 'reauth_required', 'a new code is needed'),
      )
      ..on('POST', '/api/v1/auth/reauth', (_) {
        fresh = true;
        return _done;
      });
    await _open(tester, hub, at: '/hosts/h-a?tab=files');
    expect(find.textContaining('alpha itself need a new code'), findsOne);
    await _tap(tester, _key('retry-files'));
    await tester.enterText(_key('code'), '123456');
    await _tap(tester, _key('confirm-code'));
    expect(_key('entry:hostname'), findsOne);
  });

  // Looking at the disk of a stopped instance mounts it first.
  testWidgets('the_app_waits_longer_than_the_hub', (tester) async {
    final hub = _hub()
      ..reply('POST', '$_files/folder', _done)
      ..reply('POST', '$_files/move', _done);
    await _open(tester, hub);
    final files = _container(
      tester,
    ).read(hubFilesProvider((hostId: 'h-a', project: null, instance: 'web1')));
    await tester.runAsync(() async {
      await files.createFolder('/new');
      await files.move('/new', '/old');
      await files.read('/notes.txt', limit: 100);
    });
    for (final (method, path) in [
      ('POST', '$_files/folder'),
      ('POST', '$_files/move'),
      ('GET', _content),
    ]) {
      final wait = hub.sent(method, path).single.options.receiveTimeout!;
      expect(wait, greaterThan(const Duration(seconds: 45)), reason: path);
    }
  });

  group('editor', () {
    testWidgets('a_file_is_changed_and_saved', (tester) async {
      final unload = <bool>[];
      final hub = _hub()..reply('PUT', _content, _done);
      await _open(tester, hub, unload: unload);
      await _tap(tester, _key('entry:notes.txt'));
      expect(_at(tester).toString(), _editNotes);
      expect(find.text('one\ntwo\n'), findsOne);
      expect(tester.widget<FilledButton>(_key('save')).onPressed, null);
      await tester.enterText(_key('file-text'), 'three\n');
      await tester.pump();
      expect(unload, [true]);
      await _tap(tester, _key('save'));
      final sent = hub.sent('PUT', _content).single;
      expect(sent.query, {'path': '/notes.txt', 'overwrite': true});
      expect(utf8.decode(sent.options.data as Uint8List), 'three\n');
      expect(unload, [true, false]);
      await _tap(tester, _key('back'));
      expect(_key('entry:notes.txt'), findsOne);
    });

    testWidgets('a_file_changed_elsewhere_is_not_overwritten_unasked', (
      tester,
    ) async {
      final hub = _hub()..reply('PUT', _content, _done);
      await _open(tester, hub, at: _editNotes);
      await tester.enterText(_key('file-text'), 'mine');
      await tester.pump();
      hub.reply('GET', _content, FakeReply(200, utf8.encode('theirs')));
      await _tap(tester, _key('save'));
      expect(find.text('Overwrite notes.txt?'), findsOne);
      await _tap(tester, find.text('Cancel'));
      expect(hub.sent('PUT', _content), isEmpty);
      expect(find.text('mine'), findsOne);
      await _tap(tester, _key('save'));
      await _tap(tester, _key('confirm'));
      expect(hub.sent('PUT', _content), hasLength(1));
    });

    testWidgets('what_was_saved_already_is_saved_again_unasked', (
      tester,
    ) async {
      final hub = _hub()..reply('PUT', _content, _done);
      await _open(tester, hub, at: _editNotes);
      await tester.enterText(_key('file-text'), 'mine');
      await tester.pump();
      hub.reply('GET', _content, FakeReply(200, utf8.encode('mine')));
      await _tap(tester, _key('save'));
      expect(find.text('Overwrite notes.txt?'), findsNothing);
      expect(hub.sent('PUT', _content), hasLength(1));
    });

    testWidgets('leaving_with_changes_asks', (tester) async {
      await _open(tester, _hub(), at: _editNotes);
      await tester.enterText(_key('file-text'), 'mine');
      await tester.pump();
      await _tap(tester, _key('back'));
      expect(find.text('Leave without saving?'), findsOne);
      await _tap(tester, find.text('Cancel'));
      expect(find.text('mine'), findsOne);
      await _tap(tester, _key('back'));
      await _tap(tester, _key('confirm'));
      expect(_key('entry:notes.txt'), findsOne);
    });

    // The browser's Back goes from one file to the other without a question.
    testWidgets('changes_wait_while_another_file_is_open', (tester) async {
      final unload = <bool>[];
      await _open(tester, _hub(), at: _editNotes, unload: unload);
      await tester.enterText(_key('file-text'), 'mine');
      await tester.pump();
      _router(tester).go(_editNotes.replaceFirst('notes.txt', 'other.txt'));
      await tester.pumpAndSettle();
      expect(tester.takeException(), isNull);
      if (_key('confirm').evaluate().isNotEmpty) {
        fail('it asks: then this test has to say Leave');
      }
      expect(find.text('one\ntwo\n'), findsOne);
      expect(unload, [true, false]);
      _router(tester).go(_editNotes);
      await tester.pumpAndSettle();
      expect(tester.takeException(), isNull);
      expect(find.text('mine'), findsOne);
      expect(tester.widget<FilledButton>(_key('save')).onPressed, isNotNull);
      expect(unload, [true, false, true]);
    });

    testWidgets('changes_that_were_given_up_are_gone', (tester) async {
      await _open(tester, _hub(), at: _editNotes);
      await tester.enterText(_key('file-text'), 'mine');
      await tester.pump();
      await _tap(tester, _key('back'));
      await _tap(tester, _key('confirm'));
      await _tap(tester, _key('entry:notes.txt'));
      expect(find.text('one\ntwo\n'), findsOne);
    });

    testWidgets('given_up_for_a_file_of_another_instance_too', (tester) async {
      final other = _editNotes.replaceFirst('web1', 'web2');
      final hub = _hub()
        ..reply(
          'GET',
          _content.replaceFirst('web1', 'web2'),
          FakeReply(200, utf8.encode('other')),
        );
      await _open(tester, hub, at: _editNotes);
      await tester.enterText(_key('file-text'), 'mine');
      await tester.pump();
      _router(tester).go(other);
      await tester.pumpAndSettle();
      await _tap(tester, _key('confirm'));
      expect(_at(tester).toString(), other);
      expect(find.text('other'), findsOne);
      _router(tester).go(_editNotes);
      await tester.pumpAndSettle();
      expect(find.text('one\ntwo\n'), findsOne);
    });

    testWidgets('a_failed_save_keeps_the_text', (tester) async {
      final hub = _hub()
        ..reply(
          'PUT',
          _content,
          FakeReply.error(403, 'file_denied', 'permission denied'),
        );
      await _open(tester, hub, at: _editNotes);
      await tester.enterText(_key('file-text'), 'mine');
      await tester.pump();
      await _tap(tester, _key('save'));
      expect(find.text("Couldn't save: permission denied"), findsOne);
      expect(find.text('mine'), findsOne);
    });

    testWidgets('the_text_outlives_the_session', (tester) async {
      final hub = _hub()
        ..reply('PUT', _content, _done)
        ..reply(
          'POST',
          '/api/v1/auth/login',
          const FakeReply(200, {
            'token': 't',
            'user': {'id': 1, 'username': 'owner'},
          }),
        );
      await _open(tester, hub, at: _editNotes);
      await tester.enterText(_key('file-text'), 'mine');
      await tester.pump();
      _container(tester).read(unauthorizedProvider.notifier).report();
      await tester.pumpAndSettle();
      expect(_at(tester).path, '/login');
      final fields = find.byType(TextField);
      for (final (i, text) in ['owner', 'password', '123456'].indexed) {
        await tester.enterText(fields.at(i), text);
      }
      await _tap(tester, find.byType(FilledButton));
      expect(_at(tester).toString(), _editNotes);
      expect(find.text('mine'), findsOne);
      expect(tester.widget<FilledButton>(_key('save')).onPressed, isNotNull);
    });

    testWidgets('what_is_not_text_can_be_downloaded', (tester) async {
      final device = FakeDevice();
      final hub = _hub()..reply('GET', _content, const FakeReply(200, [0, 1]));
      await _open(tester, hub, device: device, at: _editNotes);
      expect(find.textContaining("isn't a text file"), findsOne);
      await _tap(tester, _key('download'));
      expect(device.downloads, ['$_content?/notes.txt as notes.txt']);
    });

    testWidgets('a_shell_stays_open_below_it', (tester) async {
      final shells = FakeShells();
      await _open(
        tester,
        _hub(),
        shells: shells,
        at: '/hosts/h-a/instances/web1?tab=terminal',
      );
      _router(tester).go(_editNotes);
      await tester.pumpAndSettle();
      await _tap(tester, _key('back'));
      expect(_container(tester).read(openShellsProvider), 1);
      expect(shells.last.closed, false);
    });
  });
}
