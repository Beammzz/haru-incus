import 'dart:convert';

import 'package:dio/dio.dart';

/// A reply from [FakeHub]: an HTTP status and a JSON body.
class FakeReply {
  const FakeReply(this.status, [this.body]);

  /// `{"error": {"code", "message"}}`, as the hub sends it.
  FakeReply.error(this.status, String code, String message)
    : body = {
        'error': {'code': code, 'message': message},
      };

  final int status;
  final Object? body;
}

typedef FakeHandler = FakeReply Function(RecordedRequest request);

/// One request the app sent.
class RecordedRequest {
  RecordedRequest(this.options);

  final RequestOptions options;

  String get method => options.method;
  String get path => options.path;
  Map<String, dynamic> get query => options.queryParameters;

  /// A header by name, case-insensitive.
  String? header(String name) {
    for (final entry in options.headers.entries) {
      if (entry.key.toLowerCase() == name.toLowerCase()) {
        return entry.value?.toString();
      }
    }
    return null;
  }

  /// The JSON body (the generated client sends it as an encoded string).
  Object? get json {
    final data = options.data;
    return data is String ? jsonDecode(data) : data;
  }
}

/// A Dio interceptor that answers every request itself, like the hub would.
/// Add it last, so it sees the headers the app's own interceptors set.
class FakeHub extends Interceptor {
  final requests = <RecordedRequest>[];
  final _routes = <String, FakeHandler>{};

  /// Answer `method path` (path without the query) with [handler].
  void on(String method, String path, FakeHandler handler) {
    _routes['$method $path'] = handler;
  }

  /// Answer `method path` with a fixed reply.
  void reply(String method, String path, FakeReply reply) {
    on(method, path, (_) => reply);
  }

  final _hung = <String>{};

  /// Never answer `method path`, so it stays loading.
  void hang(String method, String path) => _hung.add('$method $path');

  final _held = <String, Future<void>>{};

  /// Answer the next `method path` only after [until].
  void hold(String method, String path, Future<void> until) =>
      _held['$method $path'] = until;

  /// The requests sent to `method path`.
  List<RecordedRequest> sent(String method, String path) => [
    for (final r in requests)
      if (r.method == method && r.path == path) r,
  ];

  @override
  void onRequest(RequestOptions options, RequestInterceptorHandler handler) {
    final request = RecordedRequest(options);
    requests.add(request);
    if (_hung.contains('${options.method} ${options.path}')) return;
    // Once: what is asked later is answered at once.
    final until = _held.remove('${options.method} ${options.path}');
    if (until == null) return _answer(request, handler);
    until.then((_) => _answer(request, handler));
  }

  void _answer(RecordedRequest request, RequestInterceptorHandler handler) {
    final options = request.options;
    final route = _routes['${options.method} ${options.path}'];
    final reply = route == null
        ? FakeReply.error(404, 'not_found', 'no fake route')
        : route(request);
    // Round-trip through JSON so the app decodes what a real hub would send.
    final body = reply.body == null ? null : jsonDecode(jsonEncode(reply.body));
    final response = Response<dynamic>(
      requestOptions: options,
      statusCode: reply.status,
      data: body,
    );
    if (reply.status >= 200 && reply.status < 300) {
      handler.resolve(response);
    } else {
      handler.reject(
        DioException.badResponse(
          statusCode: reply.status,
          requestOptions: options,
          response: response,
        ),
        true,
      );
    }
  }
}
