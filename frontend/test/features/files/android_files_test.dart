import 'dart:async';
import 'dart:convert';

import 'package:dio/dio.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/features/files/data/device_files_io.dart';
import 'package:incusui/features/files/data/hub_files.dart';

class _Answer implements HttpClientAdapter {
  _Answer(this.status, this.body);

  final int status;
  final Uint8List body;

  @override
  Future<ResponseBody> fetch(
    RequestOptions options,
    Stream<Uint8List>? requestStream,
    Future<void>? cancelFuture,
  ) async => ResponseBody.fromBytes(body, status);

  @override
  void close({bool force = false}) {}
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  final calls = <String>[];
  var writes = true;

  setUp(() {
    calls.clear();
    writes = true;
    const channel = MethodChannel('dev.harumi.haruincus/documents');
    final messenger =
        TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    messenger.setMockMethodCallHandler(channel, (call) async {
      calls.add(call.method);
      return switch (call.method) {
        'create' => 'content://picked',
        'openWrite' => 1,
        'write' when !writes => throw PlatformException(code: 'documents'),
        _ => null,
      };
    });
    addTearDown(() => messenger.setMockMethodCallHandler(channel, null));
  });

  Future<void> download(int status, String body) async {
    final dio = Dio(BaseOptions(baseUrl: 'http://hub'))
      ..httpClientAdapter = _Answer(status, utf8.encode(body));
    final from = HubFiles(dio, (hostId: 'h-a', project: null, instance: null));
    final transfer = await AndroidFiles(dio).download(from, '/a', 'a');
    await transfer!((_, _) {}, CancelToken());
  }

  test('a_download_is_written', () async {
    await download(200, 'content');
    expect(calls, ['create', 'openWrite', 'write', 'close']);
  });

  // The place that was picked may have an older file.
  test('a_refused_download_deletes_no_file_with_content', () async {
    await expectLater(download(502, '{}'), throwsA(isA<DioException>()));
    expect(calls, ['create', 'deleteEmpty']);
  });

  test('half_a_file_is_deleted', () async {
    writes = false;
    await expectLater(
      download(200, 'content'),
      throwsA(isA<PlatformException>()),
    );
    expect(calls, ['create', 'openWrite', 'write', 'close', 'delete']);
  });

  // An ISO is several GB: its length is said whole, and it is read only as fast
  // as it goes out.
  test('a_large_file_is_sent_piece_by_piece', () async {
    var reads = 0;
    const channel = MethodChannel('dev.harumi.haruincus/documents');
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(channel, (call) async {
          calls.add(call.method);
          return switch (call.method) {
            'pick' => [
              {'uri': 'content://a', 'name': 'a.iso', 'size': 6442450944},
            ],
            'openRead' => 1,
            'read' when ++reads < 1000 => Uint8List(256 * 1024),
            _ => null,
          };
        });
    final slow = _Slow();
    final dio = Dio(BaseOptions(baseUrl: 'http://hub'))
      ..httpClientAdapter = slow;
    final device = AndroidFiles(dio);
    final file = (await device.pick()).single;
    final cancel = CancelToken();
    final done = device.send(file, '/api/v1/iso')((_, _) {}, cancel);
    unawaited(done.then((_) {}, onError: (_) {}));
    await slow.gotOne.future;
    await Future<void>.delayed(const Duration(milliseconds: 50));

    expect(slow.options.method, 'PUT');
    expect(slow.options.path, '/api/v1/iso');
    expect(slow.options.headers['content-length'], 6442450944);
    expect(slow.options.sendTimeout, isNull);
    expect(slow.options.receiveTimeout, const Duration(minutes: 5));
    expect(reads, lessThan(5));
    cancel.cancel();
  });
}

/// Takes one piece of the body and no more.
class _Slow implements HttpClientAdapter {
  final gotOne = Completer<void>();
  late RequestOptions options;

  @override
  Future<ResponseBody> fetch(
    RequestOptions options,
    Stream<Uint8List>? requestStream,
    Future<void>? cancelFuture,
  ) async {
    this.options = options;
    late final StreamSubscription<Uint8List> body;
    body = requestStream!.listen((_) {
      body.pause();
      if (!gotOne.isCompleted) gotOne.complete();
    });
    await cancelFuture;
    throw DioException.requestCancelled(requestOptions: options, reason: null);
  }

  @override
  void close({bool force = false}) {}
}
