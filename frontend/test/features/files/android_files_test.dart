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
    final from = HubFiles(dio, (hostId: 'h-a', instance: null));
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
}
