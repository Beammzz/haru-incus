import 'dart:async';
import 'dart:convert';
import 'dart:typed_data';

import 'package:dio/dio.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import 'file_paths.dart';

/// Told how much of a transfer is done. The total is 0 when it isn't known.
typedef OnProgress = void Function(int done, int total);

/// Sends or gets a file. Throws when it can't, or when it is cancelled.
typedef Transfer = Future<void> Function(OnProgress onProgress, CancelToken);

/// The files of one [owner] on the hub.
class HubFiles {
  HubFiles(this._dio, this.owner);

  final Dio _dio;
  final FileOwner owner;

  /// Where a file's content is.
  String get contentEndpoint => '${filesEndpoint(owner)}/content';

  /// [query] with the owner's project.
  Map<String, T> query<T extends Object>(Map<String, T> query) => {
    if (owner.project case final T project) 'project': project,
    ...query,
  };

  Future<Folder> list(String path) async {
    // Not the generated client: it can't wait longer than for other requests.
    final response = await _dio.get<Map<String, dynamic>>(
      filesEndpoint(owner),
      queryParameters: query({'path': path}),
      options: Options(receiveTimeout: listTimeout),
    );
    return Folder.fromJson(response.data!);
  }

  Future<void> createFolder(String path) => _dio.post<dynamic>(
    '${filesEndpoint(owner)}/folder',
    queryParameters: query({}),
    data: FolderRequest(path: path).toJson(),
    options: Options(receiveTimeout: listTimeout),
  );

  Future<void> move(String path, String to) => _dio.post<dynamic>(
    '${filesEndpoint(owner)}/move',
    queryParameters: query({}),
    data: MoveRequest(path: path, to: to).toJson(),
    options: Options(receiveTimeout: listTimeout),
  );

  Future<void> delete(String path, {bool recursive = false}) =>
      _dio.delete<dynamic>(
        filesEndpoint(owner),
        queryParameters: query({'path': path, 'recursive': recursive}),
        options: Options(receiveTimeout: deleteTimeout),
      );

  /// The content of a file, or null if it is larger than [limit].
  Future<Uint8List?> read(String path, {required int limit}) async {
    final cancel = CancelToken();
    var tooLarge = false;
    try {
      final response = await _dio.get<dynamic>(
        contentEndpoint,
        queryParameters: query({'path': path}),
        options: Options(
          responseType: ResponseType.bytes,
          receiveTimeout: listTimeout,
        ),
        cancelToken: cancel,
        onReceiveProgress: (done, total) {
          if (done <= limit && total <= limit) return;
          tooLarge = true;
          cancel.cancel();
        },
      );
      final bytes = Uint8List.fromList(
        (response.data as List<dynamic>? ?? const []).cast<int>(),
      );
      return bytes.length > limit ? null : bytes;
    } on DioException catch (error) {
      if (tooLarge) return null;
      throw await withReadableBody(error);
    }
  }

  /// Puts [bytes] in the place of the file, or makes it.
  Future<void> write(String path, Uint8List bytes) => _dio.put<dynamic>(
    contentEndpoint,
    queryParameters: query({'path': path, 'overwrite': true}),
    data: bytes,
    options: Options(
      contentType: 'application/octet-stream',
      receiveTimeout: writeTimeout,
    ),
  );

  /// Longer than the hub waits for the agent, so that its answer is seen.
  static const listTimeout = Duration(minutes: 1);
  static const deleteTimeout = Duration(minutes: 6);

  /// How long the hub may take after the last byte: the agent still has to put
  /// all of it on the disk.
  static const writeTimeout = Duration(minutes: 2);

  /// The same for an ISO: Incus writes gigabytes, and the hub waits for that.
  static const isoTimeout = Duration(minutes: 5);

  /// Longer than the hub waits for an export's next bytes: Incus may have to
  /// convert a disk first.
  static const exportTimeout = Duration(minutes: 11);
}

/// [error] with the hub's JSON in it, which a request for bytes gets as those.
Future<DioException> withReadableBody(DioException error) async {
  final response = error.response;
  if (response == null) return error;
  try {
    final List<int> bytes;
    switch (response.data) {
      case final ResponseBody body:
        bytes = [await for (final piece in body.stream) ...piece];
      case final List<int> body:
        bytes = body;
      default:
        return error;
    }
    response.data = jsonDecode(utf8.decode(bytes));
  } on Object {
    // Not the hub's: the status has to do.
  }
  return error;
}

/// Whether [error] is that of a cancelled transfer.
bool isCancelled(Object error) =>
    error is DioException && error.type == DioExceptionType.cancel;

/// Why something with a file failed.
String fileError(Object error) => switch (errorCode(error)) {
  'file_exists' => 'There is already something with this name.',
  'not_found' => 'It no longer exists.',
  _ => errorMessage(error),
};
