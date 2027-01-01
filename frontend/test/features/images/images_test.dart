import 'dart:async';

import 'package:dio/dio.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:incusui/api/incus_ui_api.dart';
import 'package:incusui/features/images/data/image_view.dart';
import 'package:incusui/features/shell_layout/data/destinations.dart';
import 'package:incusui/features/tasks/data/task_view.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_device.dart';
import '../../support/fake_events.dart';
import '../../support/fake_hub.dart';
import '../../support/harness.dart';

const _list = '/api/v1/hosts/h-a/local-images';
const _web1 = '/api/v1/hosts/h-a/instances/web1';
const _db1 = '/api/v1/hosts/h-a/instances/db1';
const _create = '/api/v1/hosts/h-a/instances';
const _me = '/api/v1/auth/me';
const _reauth = '/api/v1/auth/reauth';

const _accepted = FakeReply(202, {'job_id': 'j1'});

final _web = 'a' * 64;
final _cached = 'c' * 64;
final _oci = 'd' * 64;
final _split = 'e' * 64;
final _arm = 'b' * 64;

Map<String, Object?> _image(
  String fingerprint, {
  List<String> aliases = const [],
  String description = '',
  String project = 'default',
  String kind = 'container',
  String architecture = 'aarch64',
  bool oci = false,
  bool cached = false,
  bool cloudInit = false,
  int size = 300 << 20,
}) => {
  'fingerprint': fingerprint,
  'project': project,
  'aliases': aliases,
  'description': description,
  'kind': kind,
  'oci': oci,
  'architecture': architecture,
  'size': size,
  'created_at': 1797742800,
  'cached': cached,
  'cloud_init': cloudInit,
};

List<Map<String, Object?>> _images() => [
  _image(_web, aliases: ['golden'], description: 'Web base'),
  _image(_cached, cached: true),
  _image(_oci, aliases: ['nginx'], oci: true),
  _image(_split, aliases: ['split-vm'], kind: 'vm', cloudInit: true),
  _image(_arm, aliases: ['pc-only'], architecture: 'x86_64'),
];

String _item(String fingerprint) => '$_list/$fingerprint';

FakeReply _reauthNeeded() =>
    FakeReply.error(403, 'reauth_required', 'Enter a new code.');

FakeReply _meReply(bool fresh) => FakeReply(200, {
  'user': {'id': 1, 'username': 'owner'},
  'fresh': fresh,
});

FakeHub _hub({List<Map<String, Object?>>? images}) => signedInHub()
  ..reply('GET', _list, FakeReply(200, images ?? _images()))
  ..reply('GET', _me, _meReply(true))
  ..reply('POST', _reauth, const FakeReply(204))
  ..reply('GET', '/api/v1/tasks', const FakeReply(200, {'tasks': <Object>[]}))
  ..reply('DELETE', _item(_web), _accepted)
  ..reply('PATCH', _item(_web), _accepted)
  ..reply(
    'GET',
    '${_item(_split)}/files',
    const FakeReply(200, {
      'files': [
        {'part': 'metadata', 'name': 'meta.tar.xz'},
        {'part': 'rootfs.img', 'name': 'disk.qcow2'},
      ],
    }),
  );

Future<FakeEvents> _open(
  WidgetTester tester,
  FakeHub hub, {
  String path = '/images',
  Size size = wide,
  FakeDevice? device,
  List<bool>? unload,
}) async {
  final events = FakeEvents();
  await pumpApp(
    tester,
    hub: hub,
    events: events,
    size: size,
    device: device,
    unload: unload,
  );
  GoRouter.of(tester.element(find.byType(Scaffold).first)).go(path);
  await tester.pumpAndSettle();
  return events;
}

Finder _key(String key) => find.byKey(ValueKey(key));

/// A running transfer or job never settles.
Future<void> _press(WidgetTester tester, Finder finder) async {
  await tester.ensureVisible(finder);
  await tester.pump();
  await tester.tap(finder);
  for (var i = 0; i < 4; i++) {
    await tester.pump(const Duration(milliseconds: 150));
  }
}

Future<void> _tap(WidgetTester tester, Finder finder) async {
  await tester.ensureVisible(finder);
  await tester.pumpAndSettle();
  await tester.tap(finder);
  await tester.pumpAndSettle();
}

Future<void> _type(WidgetTester tester, String key, String text) async {
  await tester.enterText(_key(key), text);
  await tester.pump();
}

Future<void> _menu(
  WidgetTester tester,
  String fingerprint, [
  String? action,
]) async {
  await _tap(tester, _key('more-image:h-a/default/$fingerprint'));
  if (action != null) await _press(tester, _key(action));
}

Future<void> _job(
  WidgetTester tester,
  FakeEvents events,
  String kind, [
  String? failure,
]) async {
  events.emit({
    'type': 'job.updated',
    'job': {
      'id': 'j1',
      'kind': kind,
      'host_id': 'h-a',
      'target': 'x',
      'state': failure == null ? 'success' : 'failure',
      'message': ?failure,
    },
  });
  await deliver(tester);
  await tester.pumpAndSettle();
}

bool _enabled(WidgetTester tester, String key) =>
    tester.widget<ButtonStyleButton>(_key(key)).onPressed != null;

void main() {
  test('new_names', () {
    for (final ok in ['a', 'A.b', 'debian/13', 'a:1', 'x' * 63, '1_2-3']) {
      expect(aliasError(ok), isNull, reason: ok);
    }
    for (final bad in [
      '',
      '-a',
      'a-',
      'a b',
      'a//b',
      'a/./b',
      'a/../b',
      '/a',
      'a/',
      'x' * 64,
      'ü',
    ]) {
      expect(aliasError(bad), isNotNull, reason: bad);
    }
  });

  test('tasks_say_what_was_done_to_an_image', () {
    Task task(String kind, String target) => Task(
      id: 'j1',
      kind: kind,
      hostId: 'h-a',
      hostName: 'alpha',
      target: target,
      state: TaskState.success,
      startedAt: 0,
    );
    final delete = task('image.delete', _web);
    expect(delete.title, 'Delete image');
    // The start of a fingerprint says which.
    expect(delete.shownTarget, _web.substring(0, 12));
    expect(
      delete.path([HostSummary.fromJson(host('h-a', 'alpha'))], const []),
      '/images?host=h-a',
    );
    expect(task('image.update', _web).title, 'Edit image');
    final upload = task('image.upload', 'debian/13-with-a-long-name');
    expect(upload.title, 'Upload image');
    expect(upload.shownTarget, 'debian/13-with-a-long-name');
    expect(task('image.publish', 'web1').title, 'Publish image');
  });

  group('the list', () {
    testWidgets('is reached from the sidebar, under Profiles', (tester) async {
      await _open(tester, _hub(), path: '/instances');

      expect(
        tester.getTopLeft(sidebarPage('Images')).dy,
        greaterThan(tester.getTopLeft(sidebarPage('Profiles')).dy),
      );
      await _tap(tester, sidebarPage('Images'));
      expect(sidebarSelected(tester), Destination.images.index);
      expect(_key('upload-image'), findsOneWidget);
    });

    testWidgets('names a cached image by its short fingerprint', (
      tester,
    ) async {
      await _open(tester, _hub());

      expect(find.text('golden'), findsOneWidget);
      expect(find.text('Web base'), findsOneWidget);
      expect(find.text('c' * 12), findsOneWidget);
      expect(find.text('Container · cached'), findsOneWidget);
      expect(find.text('OCI'), findsOneWidget);
      expect(find.text('VM'), findsOneWidget);
      expect(find.text('300.0 MiB'), findsNWidgets(5));
    });

    testWidgets('offers no Create for an app image', (tester) async {
      await _open(tester, _hub());

      await _menu(tester, _oci);
      expect(_key('create-image'), findsNothing);
      for (final action in ['edit-image', 'download-image', 'delete-image']) {
        expect(_key(action), findsOneWidget);
      }
    });

    testWidgets('has every action for a cached image', (tester) async {
      await _open(tester, _hub());

      await _menu(tester, _cached);
      for (final action in [
        'create-image',
        'edit-image',
        'download-image',
        'delete-image',
      ]) {
        expect(_key(action), findsOneWidget);
      }
    });

    testWidgets('does not create from an image of another architecture', (
      tester,
    ) async {
      await _open(tester, _hub());

      await _menu(tester, _arm);
      expect(
        tester
            .widget<PopupMenuItem<VoidCallback>>(_key('create-image'))
            .enabled,
        isFalse,
      );
      expect(find.text('It is for x86_64, alpha is aarch64.'), findsOneWidget);
    });

    testWidgets('is reached from a host on a phone', (tester) async {
      await _open(tester, _hub(), path: '/hosts/h-a', size: narrow);

      await _tap(tester, _key('to-images'));
      expect(find.text('golden'), findsOneWidget);
    });

    testWidgets('of an old hub says to update it', (tester) async {
      final hub = _hub()
        ..reply('GET', _list, FakeReply.error(404, 'not_found', 'no route'));
      await _open(tester, hub);

      expect(
        find.textContaining('Update HaruIncus on the hub first'),
        findsOneWidget,
      );
      expect(_key('upload-image'), findsNothing);
    });

    testWidgets('is read again however an image job ends', (tester) async {
      final hub = _hub();
      final events = await _open(tester, hub);

      for (final (kind, failure) in [
        ('image.publish', 'Alias already exists'),
        ('image.delete', null),
        ('image.upload', 'no'),
        ('image.update', null),
      ]) {
        final before = hub.sent('GET', _list).length;
        await _job(tester, events, kind, failure);
        expect(hub.sent('GET', _list).length, before + 1, reason: kind);
      }
    });
  });

  group('delete', () {
    testWidgets('asks first', (tester) async {
      final hub = _hub();
      final events = await _open(tester, hub);

      await _menu(tester, _web, 'delete-image');
      expect(
        find.textContaining('Instances made from it are not touched'),
        findsOneWidget,
      );
      await _tap(tester, find.text('Cancel'));
      expect(hub.sent('DELETE', _item(_web)), isEmpty);

      await _menu(tester, _web, 'delete-image');
      await _press(tester, _key('confirm'));
      expect(hub.sent('DELETE', _item(_web)), hasLength(1));
      await _job(tester, events, 'image.delete');
    });

    testWidgets('says why it failed', (tester) async {
      final hub = _hub();
      final events = await _open(tester, hub);

      await _menu(tester, _web, 'delete-image');
      await _press(tester, _key('confirm'));
      await _job(tester, events, 'image.delete', 'in use');
      expect(find.text("Couldn't delete golden: in use"), findsOneWidget);
    });
  });

  testWidgets('edit says that a cached image is not kept', (tester) async {
    const note = 'Incus removes cached images after a while, named or not.';
    await _open(tester, _hub());

    await _menu(tester, _cached, 'edit-image');
    expect(find.text(note), findsOneWidget);
    await _tap(tester, find.text('Cancel'));

    await _menu(tester, _web, 'edit-image');
    expect(find.text('Edit golden'), findsOneWidget);
    expect(find.text(note), findsNothing);
  });

  testWidgets('edit changes the names and the description', (tester) async {
    final hub = _hub();
    final events = await _open(tester, hub);

    await _menu(tester, _web, 'edit-image');
    expect(_enabled(tester, 'confirm'), isFalse);
    await _type(tester, 'image-alias', 'a//b');
    expect(_enabled(tester, 'confirm'), isFalse);
    await _type(tester, 'image-alias', 'web/v2');
    await _type(tester, 'image-description', 'Better');
    await _tap(tester, _key('remove-alias:golden'));
    await _press(tester, _key('confirm'));
    expect(hub.sent('PATCH', _item(_web)).single.json, {
      'aliases': ['web/v2'],
      'description': 'Better',
    });
    await _job(tester, events, 'image.update');
    expect(find.byType(Dialog), findsNothing);
  });

  group('download', () {
    testWidgets('of a split image offers two files', (tester) async {
      final device = FakeDevice();
      await _open(tester, _hub(), device: device);

      await _menu(tester, _split, 'download-image');
      expect(find.text('meta.tar.xz'), findsOneWidget);
      expect(find.text('disk.qcow2'), findsOneWidget);
      await _press(tester, _key('download-part:metadata'));
      await _press(tester, _key('download-part:rootfs.img'));
      final base = '/api/v1/hosts/h-a/local-images/$_split/files';
      expect(device.saves, [
        '$base/metadata as meta.tar.xz',
        '$base/rootfs.img as disk.qcow2',
      ]);
    });

    testWidgets('names the project of the image', (tester) async {
      final device = FakeDevice();
      final hub = _hub(
        images: [
          _image(_split, aliases: ['split-vm'], project: 'media'),
        ],
      );
      await _open(tester, hub, device: device);

      await _tap(tester, _key('more-image:h-a/media/$_split'));
      await _press(tester, _key('download-image'));
      expect(hub.sent('GET', '${_item(_split)}/files').single.query, {
        'project': 'media',
      });
      await _press(tester, _key('download-part:metadata'));
      expect(device.saves.single, contains('/files/metadata?project=media '));
    });

    testWidgets('asks for a code first', (tester) async {
      var fresh = false;
      final hub = _hub();
      hub.on('GET', '${_item(_split)}/files', (_) {
        if (!fresh) return _reauthNeeded();
        return const FakeReply(200, {
          'files': [
            {'part': 'image', 'name': 'x.tar.gz'},
          ],
        });
      });
      hub.on('POST', _reauth, (_) {
        fresh = true;
        return const FakeReply(204);
      });
      await _open(tester, hub);

      await _menu(tester, _split, 'download-image');
      expect(find.text('x.tar.gz'), findsNothing);
      await _type(tester, 'code', '123456');
      await _press(tester, _key('confirm-code'));
      expect(find.text('x.tar.gz'), findsOneWidget);
    });

    testWidgets('that is refused is said', (tester) async {
      final device = FakeDevice()
        ..refusal = DioException(
          requestOptions: RequestOptions(path: '/'),
          response: Response(
            requestOptions: RequestOptions(path: '/'),
            statusCode: 503,
            data: <String, Object?>{
              'error': {'code': 'busy', 'message': 'too much is open'},
            },
          ),
        );
      await _open(tester, _hub(), device: device);

      await _menu(tester, _split, 'download-image');
      await _press(tester, _key('download-part:metadata'));
      expect(
        find.text("Couldn't download split-vm: too much is open"),
        findsOneWidget,
      );
    });

    testWidgets('whose list is refused is said', (tester) async {
      final hub = _hub()
        ..reply(
          'GET',
          '${_item(_split)}/files',
          FakeReply.error(409, 'host_offline', 'the host is not online'),
        );
      await _open(tester, hub);

      await _menu(tester, _split, 'download-image');
      expect(
        find.text("Couldn't download split-vm: the host is not online"),
        findsOneWidget,
      );
    });

    testWidgets('that the app has to write is shown, and a cut one said', (
      tester,
    ) async {
      final device = FakeDevice()
        ..streams = true
        ..failure = DioException.connectionError(
          requestOptions: RequestOptions(path: '/'),
          reason: 'cut',
        );
      await _open(tester, _hub(), device: device);

      await _menu(tester, _split, 'download-image');
      await _press(tester, _key('download-part:metadata'));
      await tester.pumpAndSettle();
      expect(
        find.text("Couldn't download split-vm: Can't reach the server."),
        findsOneWidget,
      );
    });
  });

  group('upload', () {
    const big = FakeFile('image.tar.xz', 6000000000);
    const meta = FakeFile('incus.tar.xz', 1000);
    const disk = FakeFile('disk.qcow2', 2900000 * 90);
    const uploads = '/api/v1/hosts/h-a/local-image-uploads';

    Future<FakeDevice> openUpload(
      WidgetTester tester,
      FakeHub hub, {
      FakeDevice? device,
      List<bool>? unload,
    }) async {
      final used = device ?? FakeDevice();
      await _open(tester, hub, device: used, unload: unload);
      await _tap(tester, _key('upload-image'));
      return used;
    }

    testWidgets('of one file says how long it takes', (tester) async {
      final device = FakeDevice()..picks = [big];
      final events = FakeEvents();
      final hub = _hub();
      await pumpApp(tester, hub: hub, events: events, device: device);
      GoRouter.of(tester.element(find.byType(Scaffold).first)).go('/images');
      await tester.pumpAndSettle();
      await _tap(tester, _key('upload-image'));

      await _tap(tester, _key('image-file'));
      // At 2.9 MB/s.
      expect(
        find.text('About 35 min for 6 GB from outside your network'),
        findsOneWidget,
      );
      expect(find.text('It has to stay open.'), findsOneWidget);
      await _type(tester, 'image-name', 'debian/13');
      await _type(tester, 'image-description', 'Mine & yours');
      await _press(tester, _key('confirm'));

      final sent = Uri.parse(device.sends.single);
      expect(sent.path, '$uploads/debian%2F13');
      expect(sent.queryParameters, {'description': 'Mine & yours'});
      expect(device.joined.single, ['image.tar.xz']);

      // The host is at work on it: the list is read again once it is done.
      expect(find.textContaining('The host is making'), findsOneWidget);
      final before = hub.sent('GET', _list).length;
      await _job(tester, events, 'image.upload');
      expect(find.byType(Dialog), findsNothing);
      expect(find.text('Uploaded debian/13.'), findsOneWidget);
      expect(hub.sent('GET', _list).length, greaterThan(before));
    });

    testWidgets('of two files sends the length of the first', (tester) async {
      final device = FakeDevice()..picks = [meta];
      await openUpload(tester, _hub(), device: device);

      await _tap(tester, find.text('Two files'));
      await _tap(tester, _key('image-metadata'));
      device.picks = [disk];
      await _tap(tester, _key('image-disk'));
      expect(
        find.text('About 2 min for 261 MB from outside your network'),
        findsOneWidget,
      );
      await _type(tester, 'image-name', 'win');
      await _press(tester, _key('confirm'));

      final sent = Uri.parse(device.sends.single);
      expect(sent.path, '$uploads/win');
      // A `.qcow2` is a VM's disk.
      expect(sent.queryParameters, {'vm': 'true', 'metadata_size': '1000'});
      expect(device.joined.single, ['incus.tar.xz', 'disk.qcow2']);
    });

    testWidgets('says that a name is taken before anything is sent', (
      tester,
    ) async {
      final device = FakeDevice()..picks = [big];
      await openUpload(tester, _hub(), device: device);

      await _tap(tester, _key('image-file'));
      await _type(tester, 'image-name', 'golden');
      await _tap(tester, _key('confirm'));
      expect(
        find.text('There is already an image with this name.'),
        findsOneWidget,
      );
      expect(device.sends, isEmpty);
    });

    testWidgets('asks for a code before sending', (tester) async {
      var fresh = false;
      final hub = _hub();
      hub.on('GET', _me, (_) => _meReply(fresh));
      hub.on('POST', _reauth, (_) {
        fresh = true;
        return const FakeReply(204);
      });
      final device = FakeDevice()..picks = [big];
      await openUpload(tester, hub, device: device);

      await _tap(tester, _key('image-file'));
      await _type(tester, 'image-name', 'mine');
      await _press(tester, _key('confirm'));
      expect(device.sends, isEmpty);
      await _type(tester, 'code', '123456');
      await _press(tester, _key('confirm-code'));
      expect(device.sends, hasLength(1));
    });

    testWidgets('asks before it is left while it runs', (tester) async {
      final gate = Completer<void>();
      final unload = <bool>[];
      final device = FakeDevice()
        ..picks = [big]
        ..gate = gate.future;
      await openUpload(tester, _hub(), device: device, unload: unload);

      await _tap(tester, _key('image-file'));
      await _type(tester, 'image-name', 'mine');
      await _press(tester, _key('confirm'));
      expect(unload, [true]);
      await _press(tester, _key('cancel-transfer'));
      expect(find.text('Stop the upload?'), findsOneWidget);
      await _press(tester, find.text('Keep uploading'));
      expect(find.text('Uploading mine'), findsOneWidget);

      await tester.binding.handlePopRoute();
      await tester.pump(const Duration(milliseconds: 400));
      expect(find.text('Stop the upload?'), findsOneWidget);
      await _press(tester, find.widgetWithText(FilledButton, 'Stop'));
      await tester.pumpAndSettle();
      expect(find.text('Uploading mine'), findsNothing);
      expect(unload, [true, false]);
    });

    testWidgets('shows what the host refused it for', (tester) async {
      final device = FakeDevice()..picks = [meta];
      final events = FakeEvents();
      await pumpApp(tester, hub: _hub(), events: events, device: device);
      GoRouter.of(tester.element(find.byType(Scaffold).first)).go('/images');
      await tester.pumpAndSettle();
      await _tap(tester, _key('upload-image'));
      await _tap(tester, _key('image-file'));
      await _type(tester, 'image-name', 'mine');
      await _press(tester, _key('confirm'));

      await _job(tester, events, 'image.upload', 'Metadata is not a tarball');
      expect(find.text('Metadata is not a tarball'), findsOneWidget);
      expect(find.byType(Dialog), findsOneWidget);
    });

    testWidgets('that is refused at once says why', (tester) async {
      final device = FakeDevice()
        ..picks = [big]
        ..failure = DioException(
          requestOptions: RequestOptions(path: '/'),
          response: Response(
            requestOptions: RequestOptions(path: '/'),
            statusCode: 400,
            data: <String, Object?>{
              'error': {'code': 'bad_request', 'message': 'no room'},
            },
          ),
        );
      await openUpload(tester, _hub(), device: device);

      await _tap(tester, _key('image-file'));
      await _type(tester, 'image-name', 'mine');
      await _press(tester, _key('confirm'));
      await tester.pumpAndSettle();
      expect(find.text('no room'), findsOneWidget);
    });

    /// A browser can lose the answer to a refusal while it is still sending.
    testWidgets('that broke names what may have refused it', (tester) async {
      final device = FakeDevice()
        ..picks = [big]
        ..failure = DioException(
          requestOptions: RequestOptions(path: '/'),
          type: DioExceptionType.connectionError,
        );
      await openUpload(tester, _hub(), device: device);

      await _tap(tester, _key('image-file'));
      await _type(tester, 'image-name', 'mine');
      await _press(tester, _key('confirm'));
      await tester.pumpAndSettle();
      expect(
        find.text(
          'The upload stopped. Nothing was kept. The host may have too '
          'little room for it, or its agent may be too old.',
        ),
        findsOneWidget,
      );
    });
  });

  group('publish', () {
    Map<String, Object?> detail(String name, {bool running = true}) =>
        instanceDetail(
          instance(
            'h-a',
            'alpha',
            name,
            status: running ? 'Running' : 'Stopped',
          ),
        );

    FakeHub hub() => _hub()
      ..reply('GET', _web1, FakeReply(200, detail('web1')))
      ..reply(
        'GET',
        '$_web1/snapshots',
        const FakeReply(200, [
          {
            'name': 'before',
            'created_at': 1796119200,
            'expires_at': null,
            'stateful': false,
            'size': 0,
          },
          {
            'name': 'after',
            'created_at': 1796205600,
            'expires_at': null,
            'stateful': false,
            'size': 0,
          },
        ]),
      )
      ..reply('GET', _db1, FakeReply(200, detail('db1', running: false)))
      ..reply('GET', '$_db1/snapshots', const FakeReply(200, <Object>[]))
      ..reply('POST', '$_web1/publish', _accepted)
      ..reply('POST', '$_db1/publish', _accepted);

    Future<FakeEvents> open(
      WidgetTester tester,
      FakeHub hub,
      String name, {
      String tab = 'overview',
    }) => _open(tester, hub, path: '/hosts/h-a/instances/$name?tab=$tab');

    Future<void> publishMenu(WidgetTester tester, String name) async {
      await _tap(tester, _key('more:h-a/$name'));
      await _tap(tester, _key('publish:h-a/$name'));
    }

    testWidgets('of a running instance offers only its snapshots', (
      tester,
    ) async {
      final h = hub();
      final events = await open(tester, h, 'web1');

      await publishMenu(tester, 'web1');
      expect(
        find.textContaining('all files of the disk, passwords too'),
        findsOneWidget,
      );
      await _tap(tester, _key('publish-from'));
      expect(find.text('As it is now'), findsNothing);
      await tester.tap(find.text('Snapshot after').last);
      await tester.pumpAndSettle();
      expect(_enabled(tester, 'confirm'), isFalse);
      await _type(tester, 'publish-name', 'web/1');
      await _type(tester, 'publish-description', 'Set up');
      await _press(tester, _key('confirm'));
      expect(h.sent('POST', '$_web1/publish').single.json, {
        'alias': 'web/1',
        'description': 'Set up',
        'snapshot': 'after',
      });
      await _job(tester, events, 'image.publish');
      expect(find.text('Published web/1.'), findsOneWidget);
    });

    testWidgets('of a stopped instance takes it as it is', (tester) async {
      final h = hub();
      final events = await open(tester, h, 'db1');

      await publishMenu(tester, 'db1');
      await _type(tester, 'publish-name', 'db');
      await _press(tester, _key('confirm'));
      expect(h.sent('POST', '$_db1/publish').single.json, {
        'alias': 'db',
        'description': '',
      });
      await _job(tester, events, 'image.publish');
    });

    testWidgets('of a running instance without snapshots says what to do', (
      tester,
    ) async {
      final h = hub()
        ..reply('GET', '$_web1/snapshots', const FakeReply(200, <Object>[]));
      await open(tester, h, 'web1');

      await publishMenu(tester, 'web1');
      expect(find.text('Stop it first, or create a snapshot.'), findsOneWidget);
      expect(_enabled(tester, 'confirm'), isFalse);
    });

    testWidgets('a snapshot is picked from its row', (tester) async {
      final h = hub();
      final events = await open(tester, h, 'web1', tab: 'snapshots');

      await _tap(tester, _key('publish-snapshot:before'));
      await _type(tester, 'publish-name', 'old');
      await _press(tester, _key('confirm'));
      expect(h.sent('POST', '$_web1/publish').single.json, {
        'alias': 'old',
        'description': '',
        'snapshot': 'before',
      });
      await _job(tester, events, 'image.publish');
    });

    testWidgets('an instance that starts is not traded for a snapshot', (
      tester,
    ) async {
      final h = hub()
        ..reply(
          'GET',
          '$_db1/snapshots',
          const FakeReply(200, [
            {
              'name': 'old',
              'created_at': 1796119200,
              'expires_at': null,
              'stateful': false,
              'size': 0,
            },
          ]),
        );
      final events = await open(tester, h, 'db1');
      Future<void> status(String status) async {
        events.emit({
          'type': 'instance.updated',
          'instance': instance('h-a', 'alpha', 'db1', status: status),
        });
        await deliver(tester);
        await tester.pumpAndSettle();
      }

      await publishMenu(tester, 'db1');
      await _type(tester, 'publish-name', 'db');
      expect(_enabled(tester, 'confirm'), isTrue);

      await status('Running');
      expect(_enabled(tester, 'confirm'), isFalse);
      // Nor taken up again by itself.
      await status('Stopped');
      expect(_enabled(tester, 'confirm'), isFalse);

      await _tap(tester, _key('publish-from'));
      await tester.tap(find.text('Snapshot old').last);
      await tester.pumpAndSettle();
      await _press(tester, _key('confirm'));
      expect(h.sent('POST', '$_db1/publish').single.json, {
        'alias': 'db',
        'description': '',
        'snapshot': 'old',
      });
      await _job(tester, events, 'image.publish');
    });

    testWidgets('a picked snapshot that goes is not traded for another', (
      tester,
    ) async {
      final h = hub();
      final events = await open(tester, h, 'web1', tab: 'snapshots');

      await _tap(tester, _key('publish-snapshot:before'));
      await _type(tester, 'publish-name', 'old');
      expect(_enabled(tester, 'confirm'), isTrue);

      h.reply(
        'GET',
        '$_web1/snapshots',
        const FakeReply(200, [
          {
            'name': 'after',
            'created_at': 1796205600,
            'expires_at': null,
            'stateful': false,
            'size': 0,
          },
        ]),
      );
      events.emit({
        'type': 'instance.changed',
        'host_id': 'h-a',
        'name': 'web1',
      });
      await deliver(tester);
      await tester.pumpAndSettle();
      expect(_enabled(tester, 'confirm'), isFalse);
      expect(h.sent('POST', '$_web1/publish'), isEmpty);
    });

    testWidgets('what the hub refuses meanwhile is said', (tester) async {
      const why = 'it is being published as an image; try again after that';
      final h = hub()
        ..reply('POST', '$_db1/actions', FakeReply.error(409, 'conflict', why));
      await open(tester, h, 'db1');

      await _press(tester, _key('start:h-a/db1'));
      expect(find.textContaining(why), findsOneWidget);
    });
  });

  group('create', () {
    FakeHub hub() =>
        _hub()..reply('POST', _create, const FakeReply(202, {'job_id': 'j1'}));

    SwitchListTile cloudInit(WidgetTester tester) =>
        tester.widget<SwitchListTile>(_key('cloud-init'));

    Future<FakeEvents> openLinux(WidgetTester tester, FakeHub hub) async {
      final events = await _open(tester, hub, path: '/create');
      await _tap(tester, find.text('Linux container'));
      return events;
    }

    testWidgets('lists the images on this host beside the image server', (
      tester,
    ) async {
      await openLinux(tester, hub());
      await _tap(tester, _key('step-source'));

      await _tap(tester, _key('linux-image'));
      expect(find.text('On this host'), findsOneWidget);
      expect(find.text('Image server'), findsOneWidget);
      expect(find.widgetWithText(ListTile, 'golden'), findsOneWidget);
      expect(find.widgetWithText(ListTile, 'c' * 12), findsOneWidget);
      expect(
        find.widgetWithText(ListTile, 'Debian 13 (trixie)'),
        findsOneWidget,
      );
      // App images, VM images and other architectures aren't offered.
      for (final name in ['nginx', 'split-vm', 'pc-only']) {
        expect(find.widgetWithText(ListTile, name), findsNothing);
      }
      await _type(tester, 'image-search', 'web base');
      expect(find.widgetWithText(ListTile, 'golden'), findsOneWidget);
      expect(find.text('Image server'), findsNothing);
    });

    testWidgets(
      'cached image uses description as title and picker filters work',
      (tester) async {
        final h = _hub(
          images: [
            _image(
              _cached,
              cached: true,
              cloudInit: true,
              description: 'Debian trixie amd64 (cloud) (20261230_05:24)',
            ),
            _image(_web, aliases: ['golden'], description: 'Web base'),
          ],
        );
        await openLinux(tester, h);
        await _tap(tester, _key('step-source'));
        await _tap(tester, _key('linux-image'));

        final cachedTile = tester.widget<ListTile>(
          find.widgetWithText(
            ListTile,
            'Debian trixie amd64 (cloud) (20261230_05:24)',
          ),
        );
        expect(
          (cachedTile.title! as Text).data,
          'Debian trixie amd64 (cloud) (20261230_05:24)',
        );
        expect(find.text('Cached'), findsOneWidget);
        expect(find.text('debian/trixie/default'), findsOneWidget);

        // Origin filter: Local only hides the image server section.
        await _tap(tester, find.text('Local').first);
        expect(find.text('On this host'), findsOneWidget);
        expect(find.text('Image server'), findsNothing);

        // Cloud-init filter keeps only cloud-init images.
        await _tap(tester, _key('image-filter-cloud-init'));
        expect(
          find.widgetWithText(
            ListTile,
            'Debian trixie amd64 (cloud) (20261230_05:24)',
          ),
          findsOneWidget,
        );
        expect(find.widgetWithText(ListTile, 'golden'), findsNothing);

        // Selecting the cached image shows its description in the field, not the hash.
        await _tap(
          tester,
          find.widgetWithText(
            ListTile,
            'Debian trixie amd64 (cloud) (20261230_05:24)',
          ),
        );
        expect(
          find.descendant(
            of: _key('linux-image'),
            matching: find.text('Debian trixie amd64 (cloud) (20261230_05:24)'),
          ),
          findsOneWidget,
        );
      },
    );

    testWidgets('keeps cloud-init off for an image without it, and warns', (
      tester,
    ) async {
      final h = hub();
      final events = await openLinux(tester, h);
      await _type(tester, 'name', 'web2');
      await _tap(tester, _key('step-source'));
      await _tap(tester, _key('linux-image'));
      await _tap(tester, find.widgetWithText(ListTile, 'golden'));
      await _tap(tester, _key('step-setup'));

      expect(cloudInit(tester).value, isFalse);
      expect(cloudInit(tester).onChanged, isNotNull);
      expect(find.textContaining("doesn't say that it has"), findsNothing);
      await _tap(tester, _key('cloud-init'));
      expect(find.textContaining("doesn't say that it has"), findsOneWidget);
      await _tap(tester, _key('cloud-init'));

      await _press(tester, _key('submit'));
      expect(h.sent('POST', _create).single.json, {
        'kind': 'image',
        'name': 'web2',
        'type': 'container',
        'alias': _web,
        'local': true,
        'profile': 'default',
      });
      await _job(tester, events, 'instance.create');
    });

    testWidgets('starts with the image picked from the list', (tester) async {
      final h = hub();
      final events = await _open(tester, h);

      await _menu(tester, _split, 'create-image');
      await tester.pumpAndSettle();
      expect(find.text('split-vm'), findsOneWidget);
      await _type(tester, 'name', 'vm2');
      await _tap(tester, _key('step-setup'));
      // It has cloud-init, which stays to be switched on.
      expect(cloudInit(tester).value, isFalse);
      await _press(tester, _key('submit'));
      expect(h.sent('POST', _create).single.json, {
        'kind': 'image',
        'name': 'vm2',
        'type': 'vm',
        'alias': _split,
        'local': true,
        'profile': 'default',
      });
      await _job(tester, events, 'instance.create');
    });

    testWidgets('does not need the image server for an image of the host', (
      tester,
    ) async {
      final h = hub()
        ..reply(
          'GET',
          '/api/v1/hosts/h-a/images',
          FakeReply.error(502, 'incus_error', 'no answer'),
        );
      final events = await openLinux(tester, h);
      await _type(tester, 'name', 'web2');
      await _tap(tester, _key('step-source'));
      await _tap(tester, _key('linux-image'));
      await _tap(tester, find.widgetWithText(ListTile, 'golden'));
      await _press(tester, _key('submit'));
      expect(h.sent('POST', _create), hasLength(1));
      await _job(tester, events, 'instance.create');
    });
  });
}
