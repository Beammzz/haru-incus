import 'package:dio/dio.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../api/incus_ui_api.dart';
import 'session.dart';

/// Path of the sign-in call: its `401` means bad credentials, not "expired".
const loginPath = '/api/v1/auth/login';

/// Counts `401` answers that mean the session is over: not sign-in's, and not a
/// wrong TOTP code (`bad_credentials`). Auth listens and signs out.
class Unauthorized extends Notifier<int> {
  @override
  int build() => 0;

  void report() => state++;
}

final unauthorizedProvider = NotifierProvider<Unauthorized, int>(
  Unauthorized.new,
);

/// Points every request at the hub and adds what the hub's auth expects.
class HubInterceptor extends Interceptor {
  HubInterceptor(this._ref);

  final Ref _ref;

  static const _safeMethods = {'GET', 'HEAD', 'OPTIONS'};

  @override
  void onRequest(RequestOptions options, RequestInterceptorHandler handler) {
    final session = _ref.read(sessionProvider);
    options.baseUrl = session.serverUrl ?? '';
    // The hub's CSRF check for cookie writes; harmless with a bearer token.
    if (!_safeMethods.contains(options.method.toUpperCase())) {
      options.headers['X-Incus-UI'] = '1';
    }
    if (_ref.read(authModeProvider) == AuthMode.bearer &&
        session.token != null) {
      options.headers['Authorization'] = 'Bearer ${session.token}';
    }
    handler.next(options);
  }

  @override
  void onError(DioException err, ErrorInterceptorHandler handler) {
    if (err.response?.statusCode == 401 &&
        err.requestOptions.path != loginPath &&
        errorCode(err) != 'bad_credentials') {
      _ref.read(unauthorizedProvider.notifier).report();
    }
    handler.next(err);
  }
}

Dio createDio(Ref ref) {
  final dio = Dio(
    BaseOptions(
      connectTimeout: const Duration(seconds: 15),
      receiveTimeout: const Duration(seconds: 30),
    ),
  );
  dio.interceptors.add(HubInterceptor(ref));
  return dio;
}

final dioProvider = Provider<Dio>(createDio);

/// The generated client (lib/api/, from docs/reference/openapi.json).
final apiProvider = Provider<IncusUiApi>(
  (ref) => IncusUiApi(ref.watch(dioProvider)),
);

/// What the hub (or the agent behind it) refused or ended with, when it came as
/// a message on a socket and not as an HTTP answer.
class HubError implements Exception {
  const HubError(this.code, this.message);

  final String code;
  final String message;

  @override
  String toString() => message;
}

/// The hub's error `code` (`{"error": {"code", "message"}}`), if there is one.
String? errorCode(Object error) =>
    error is HubError ? error.code : _errorBody(error)?.code;

/// Something to show the user for a failed call.
String errorMessage(Object error) {
  if (error is HubError) return error.message;
  final body = _errorBody(error);
  if (body != null) return body.message;
  if (error is DioException) {
    switch (error.type) {
      case DioExceptionType.connectionError:
      case DioExceptionType.connectionTimeout:
      case DioExceptionType.receiveTimeout:
      case DioExceptionType.sendTimeout:
        return "Can't reach the server.";
      default:
        return error.message ?? 'Request failed.';
    }
  }
  return error.toString();
}

ErrorBody? _errorBody(Object error) {
  if (error is! DioException) return null;
  final data = error.response?.data;
  if (data is! Map<String, Object?>) return null;
  try {
    return ErrorResponse.fromJson(data).error;
  } on Object {
    return null;
  }
}
