import 'dart:async';
import 'dart:convert';
import 'dart:js_interop';

import 'package:dio/dio.dart';
import 'package:web/web.dart' as web;

import '../../../core/api.dart';
import 'device_files.dart';
import 'hub_files.dart';

DeviceFiles createDeviceFiles(
  Dio dio, {
  required void Function() onUnauthorized,
}) => BrowserFiles(onUnauthorized);

class _BrowserFile implements DeviceFile {
  _BrowserFile(this.file);

  final web.File file;
  @override
  String get name => file.name;
  @override
  int get size => file.size;
}

/// The browser's own upload and download, which don't keep a file in memory.
class BrowserFiles implements DeviceFiles {
  BrowserFiles(this._onUnauthorized);

  final void Function() _onUnauthorized;

  @override
  Future<List<DeviceFile>> pick() {
    final picked = Completer<List<DeviceFile>>();
    final input = web.HTMLInputElement()
      ..type = 'file'
      ..multiple = true;
    void done(web.Event _) {
      if (picked.isCompleted) return;
      final files = input.files;
      picked.complete([
        if (files != null)
          for (var i = 0; i < files.length; i++) _BrowserFile(files.item(i)!),
      ]);
      input.remove();
    }

    input
      ..onchange = done.toJS
      ..oncancel = done.toJS
      ..style.display = 'none';
    // Safari forgets one that isn't in the page.
    web.document.body!.append(input);
    input.click();
    return picked.future;
  }

  @override
  Transfer upload(
    DeviceFile file,
    HubFiles to,
    String path, {
    required bool overwrite,
  }) => _put(
    file,
    to.contentEndpoint,
    Uri(
      path: to.contentEndpoint,
      queryParameters: to.query({'path': path, 'overwrite': '$overwrite'}),
    ).toString(),
  );

  @override
  Transfer send(DeviceFile file, String endpoint) =>
      _put(file, endpoint, endpoint);

  /// The browser reads the file as it sends it, says its length itself and has
  /// no time limit.
  Transfer _put(
    DeviceFile file,
    String endpoint,
    String uri,
  ) => (OnProgress onProgress, CancelToken cancel) async {
    final options = RequestOptions(path: endpoint, method: 'PUT');
    final done = Completer<void>();
    final request = web.XMLHttpRequest()
      ..open('PUT', uri)
      ..setRequestHeader('Content-Type', 'application/octet-stream')
      // The hub's CSRF check, as in HubInterceptor.
      ..setRequestHeader('X-Incus-UI', '1');
    void fail(DioException error) {
      if (!done.isCompleted) done.completeError(error);
    }

    void cut(web.Event _) => fail(
      DioException.connectionError(
        requestOptions: options,
        reason: 'The upload was cut off.',
      ),
    );

    request.upload.onprogress = ((web.ProgressEvent event) => onProgress(
      event.loaded.toInt(),
      event.total.toInt(),
    )).toJS;
    request
      ..onload = ((web.Event _) {
        if (request.status >= 200 && request.status < 300) {
          if (!done.isCompleted) done.complete();
          return;
        }
        fail(_refused(options, request.status, request.responseText));
      }).toJS
      ..onerror = cut.toJS
      // The browser gave it up by itself, such as for a page in the background.
      ..onabort = cut.toJS;
    cancel.whenCancel.then((error) {
      // First: abort() fires `abort` at once, which would fail it as cut off.
      fail(error);
      request.abort();
    }).ignore();
    request.send((file as _BrowserFile).file);
    await done.future;
  };

  DioException _refused(RequestOptions options, int status, String body) {
    Object? data;
    try {
      data = jsonDecode(body);
    } on FormatException {
      data = body;
    }
    final error = DioException.badResponse(
      statusCode: status,
      requestOptions: options,
      response: Response(
        requestOptions: options,
        statusCode: status,
        data: data,
      ),
    );
    if (status == 401 && errorCode(error) != 'bad_credentials') {
      _onUnauthorized();
    }
    return error;
  }

  @override
  Future<Transfer?> download(HubFiles from, String path, String name) async {
    final link = web.HTMLAnchorElement()
      ..href = Uri(
        path: from.contentEndpoint,
        queryParameters: from.query({'path': path}),
      ).toString()
      ..download = name;
    web.document.body!.append(link);
    link
      ..click()
      ..remove();
    return null;
  }
}
