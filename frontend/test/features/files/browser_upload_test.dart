@TestOn('browser')
library;

import 'dart:js_interop';

import 'package:dio/dio.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/features/files/data/device_files.dart';
import 'package:incusui/features/files/data/device_files_web.dart';
import 'package:incusui/features/files/data/hub_files.dart';
import 'package:web/web.dart' as web;

/// A file as the browser's own picker gives it, without its dialog.
Future<DeviceFile> _picked(BrowserFiles device) async {
  final picked = device.pick();
  final input =
      web.document.querySelector('input[type=file]')! as web.HTMLInputElement;
  final chosen = web.DataTransfer()
    ..items.add(web.File(['x'.toJS].toJS, 'a.iso'));
  input
    ..files = chosen.files
    ..dispatchEvent(web.Event('change'));
  return (await picked).single;
}

void main() {
  final device = BrowserFiles(() {});
  final uploads = <String, Transfer Function(DeviceFile)>{
    'an ISO': (file) => device.send(file, '/api/v1/hosts/h/pools/p/isos/a'),
    'a file': (file) => device.upload(
      file,
      HubFiles(Dio(), (hostId: 'h', project: null, instance: null)),
      '/tmp/a.iso',
      overwrite: false,
    ),
    'an image of two files': (file) => device.sendParts([
      file,
      file,
    ], '/api/v1/hosts/h/local-image-uploads/a?metadata_size=1'),
  };

  // The test's own server has nothing there: what the browser would save.
  test('a refused download is said, not saved', () async {
    await expectLater(
      device.save('/api/v1/hosts/h/local-images/a/files/image', 'a'),
      throwsA(
        isA<DioException>().having(
          (error) => error.response?.statusCode,
          'status',
          404,
        ),
      ),
    );
    expect(web.document.querySelector('a[download]'), isNull);
  });

  for (final MapEntry(key: what, value: upload) in uploads.entries) {
    test('cancelling the upload of $what is a cancel, not an error', () async {
      final cancel = CancelToken();
      // Cancelled before any answer can be there: that takes another turn.
      final sent = upload(await _picked(device))((_, _) {}, cancel);
      cancel.cancel();
      await expectLater(sent, throwsA(predicate<Object>(isCancelled)));
    });
  }
}
