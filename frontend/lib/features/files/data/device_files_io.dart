import 'dart:async';
import 'dart:convert';

import 'package:dio/dio.dart';
import 'package:flutter/services.dart';

import 'device_files.dart';
import 'hub_files.dart';

DeviceFiles createDeviceFiles(
  Dio dio, {
  required void Function() onUnauthorized,
}) => AndroidFiles(dio);

class _Document implements DeviceFile {
  _Document(Map<Object?, Object?> json)
    : uri = json['uri']! as String,
      name = json['name']! as String,
      size = json['size']! as int;

  final String uri;
  @override
  final String name;
  @override
  final int size;
}

/// Asks where to, and writes [content] there. False if no place was picked.
Future<bool> saveDocument(String name, String content) async {
  const channel = AndroidFiles._channel;
  final uri = await channel.invokeMethod<String>('create', name);
  if (uri == null) return false;
  final id = await channel.invokeMethod<int>('openWrite', uri);
  try {
    await channel.invokeMethod<void>('write', {
      'id': id,
      'bytes': utf8.encode(content),
    });
  } finally {
    await channel.invokeMethod<void>('close', id);
  }
  return true;
}

/// Android's documents. `DocumentsChannel.kt` has the other end. Files go
/// through in pieces, so that their size doesn't matter.
class AndroidFiles implements DeviceFiles {
  AndroidFiles(this._dio);

  final Dio _dio;
  static const _channel = MethodChannel('dev.harumi.haruincus/documents');
  static const _piece = 256 * 1024;

  @override
  Future<List<DeviceFile>> pick() async => [
    for (final Map<Object?, Object?> json
        in await _channel.invokeListMethod<Map<Object?, Object?>>('pick') ??
            const [])
      _Document(json),
  ];

  @override
  Transfer upload(
    DeviceFile file,
    HubFiles to,
    String path, {
    required bool overwrite,
  }) => _put(
    [file],
    to.contentEndpoint,
    to.query({'path': path, 'overwrite': overwrite}),
    HubFiles.writeTimeout,
  );

  @override
  Transfer send(DeviceFile file, String endpoint) =>
      _put([file], endpoint, null, HubFiles.isoTimeout);

  @override
  Transfer sendParts(
    List<DeviceFile> files,
    String endpoint, {
    void Function(Object? answer)? onAnswer,
  }) => _put(files, endpoint, null, HubFiles.isoTimeout, onAnswer);

  /// [answer] is how long the hub may take after the last byte. Sending itself
  /// has no limit.
  Transfer _put(
    List<DeviceFile> files,
    String endpoint,
    Map<String, Object>? query,
    Duration answer, [
    void Function(Object? answer)? onAnswer,
  ]) => (OnProgress onProgress, CancelToken cancel) async {
    final response = await _dio.put<dynamic>(
      endpoint,
      queryParameters: query,
      data: _readAll(files),
      options: Options(
        contentType: 'application/octet-stream',
        headers: {
          Headers.contentLengthHeader: files.fold<int>(
            0,
            (sum, file) => sum + file.size,
          ),
        },
        receiveTimeout: answer,
      ),
      onSendProgress: onProgress,
      cancelToken: cancel,
    );
    onAnswer?.call(response.data);
  };

  Stream<Uint8List> _readAll(List<DeviceFile> files) async* {
    for (final file in files) {
      yield* _read((file as _Document).uri);
    }
  }

  Stream<Uint8List> _read(String uri) async* {
    final id = await _channel.invokeMethod<int>('openRead', uri);
    try {
      while (true) {
        final piece = await _channel.invokeMethod<Uint8List>('read', {
          'id': id,
          'max': _piece,
        });
        if (piece == null) return;
        yield piece;
      }
    } finally {
      await _channel.invokeMethod<void>('close', id);
    }
  }

  @override
  Future<Transfer?> download(HubFiles from, String path, String name) =>
      _saveAs(
        name,
        (cancel) =>
            _get(from.contentEndpoint, from.query({'path': path}), cancel),
      );

  @override
  Future<Transfer?> save(String endpoint, String name, {Duration? answer}) =>
      _saveAs(name, (cancel) => _get(endpoint, null, cancel, answer));

  /// Asks where to, and gives what writes the answer of [get] there.
  Future<Transfer?> _saveAs(
    String name,
    Future<Response<ResponseBody>> Function(CancelToken cancel) get,
  ) async {
    final uri = await _channel.invokeMethod<String>('create', name);
    if (uri == null) return null;
    return (OnProgress onProgress, CancelToken cancel) async {
      final Response<ResponseBody> response;
      try {
        response = await get(cancel);
      } on Object {
        // The place may have a file from before, which is still whole.
        await _delete(uri, onlyEmpty: true);
        rethrow;
      }
      final int id;
      try {
        // From here on, what was there is gone.
        id = (await _channel.invokeMethod<int>('openWrite', uri))!;
      } on Object {
        await _delete(uri, onlyEmpty: true);
        rethrow;
      }
      try {
        await _save(response, id, onProgress);
      } on Object {
        // Half a file under the name that was chosen helps nobody.
        await _delete(uri);
        rethrow;
      }
    };
  }

  Future<void> _delete(String uri, {bool onlyEmpty = false}) async {
    try {
      await _channel.invokeMethod<void>(
        onlyEmpty ? 'deleteEmpty' : 'delete',
        uri,
      );
    } on PlatformException {
      // Not every place can. Why the download ended matters more.
    }
  }

  Future<Response<ResponseBody>> _get(
    String endpoint,
    Map<String, Object>? query,
    CancelToken cancel, [
    Duration? answer,
  ]) async {
    try {
      return await _dio.get<ResponseBody>(
        endpoint,
        queryParameters: query,
        options: Options(
          responseType: ResponseType.stream,
          receiveTimeout: answer ?? HubFiles.listTimeout,
        ),
        cancelToken: cancel,
      );
    } on DioException catch (error) {
      throw await withReadableBody(error);
    }
  }

  Future<void> _save(
    Response<ResponseBody> response,
    int id,
    OnProgress onProgress,
  ) async {
    final body = response.data!;
    final total = body.contentLength;
    var done = 0;
    try {
      // Each piece is on the disk before the next one is asked for.
      await for (final piece in body.stream) {
        await _channel.invokeMethod<void>('write', {'id': id, 'bytes': piece});
        done += piece.length;
        onProgress(done, total < 0 ? 0 : total);
      }
    } finally {
      await _channel.invokeMethod<void>('close', id);
    }
    if (total >= 0 && done != total) {
      throw DioException.connectionError(
        requestOptions: response.requestOptions,
        reason: 'The download was cut off.',
      );
    }
  }
}
