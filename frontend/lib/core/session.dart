import 'package:flutter/foundation.dart' show kIsWeb;
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_secure_storage/flutter_secure_storage.dart';

/// How the app proves who it is to the hub.
enum AuthMode {
  /// Web: same-origin `__Host-session` cookie; writes send `X-Incus-UI: 1`.
  cookie,

  /// Android: `Authorization: Bearer <token>`, token in secure storage.
  bearer,
}

final authModeProvider = Provider<AuthMode>(
  (ref) => kIsWeb ? AuthMode.cookie : AuthMode.bearer,
);

/// Where the web build was loaded from; the hub serves it, so this is the hub.
final webOriginProvider = Provider<String>((ref) => Uri.base.origin);

/// What the server field shows on Android's first run.
const defaultServerUrl = 'https://incus.example.com';

/// Persists the Android server URL and session token.
abstract interface class SessionStore {
  Future<String?> readServerUrl();
  Future<void> writeServerUrl(String url);
  Future<String?> readToken();
  Future<void> writeToken(String? token);
}

class SecureSessionStore implements SessionStore {
  SecureSessionStore([FlutterSecureStorage? storage])
    : _storage = storage ?? const FlutterSecureStorage();

  final FlutterSecureStorage _storage;
  static const _serverKey = 'server_url';
  static const _tokenKey = 'session_token';

  @override
  Future<String?> readServerUrl() => _storage.read(key: _serverKey);

  @override
  Future<void> writeServerUrl(String url) =>
      _storage.write(key: _serverKey, value: url);

  @override
  Future<String?> readToken() => _storage.read(key: _tokenKey);

  @override
  Future<void> writeToken(String? token) => token == null
      ? _storage.delete(key: _tokenKey)
      : _storage.write(key: _tokenKey, value: token);
}

/// Keeps everything in memory (tests).
class MemorySessionStore implements SessionStore {
  MemorySessionStore({this.serverUrl, this.token});

  String? serverUrl;
  String? token;

  @override
  Future<String?> readServerUrl() async => serverUrl;

  @override
  Future<void> writeServerUrl(String url) async => serverUrl = url;

  @override
  Future<String?> readToken() async => token;

  @override
  Future<void> writeToken(String? token) async => this.token = token;
}

final sessionStoreProvider = Provider<SessionStore>(
  (ref) => SecureSessionStore(),
);

/// The hub's base URL (no trailing slash) and, on Android, the token.
class Session {
  const Session({this.serverUrl, this.token});

  final String? serverUrl;
  final String? token;
}

class SessionController extends Notifier<Session> {
  @override
  Session build() => ref.read(authModeProvider) == AuthMode.cookie
      ? Session(serverUrl: ref.read(webOriginProvider))
      : const Session();

  AuthMode get _mode => ref.read(authModeProvider);
  SessionStore get _store => ref.read(sessionStoreProvider);

  /// Read what Android stored. The web always talks to its own origin.
  Future<void> load() async {
    if (_mode == AuthMode.cookie) return;
    final serverUrl = await _store.readServerUrl();
    final token = await _store.readToken();
    state = Session(serverUrl: serverUrl, token: token);
  }

  /// Use [url] from now on (Android); stored once sign-in works. Another
  /// server never gets the token of this one.
  void useServer(String url) {
    if (_mode == AuthMode.bearer) {
      final token = url == state.serverUrl ? state.token : null;
      state = Session(serverUrl: url, token: token);
    }
  }

  /// Sign-in worked: keep the server and, on Android, the token.
  Future<void> signedIn(String token) async {
    if (_mode == AuthMode.cookie) return;
    state = Session(serverUrl: state.serverUrl, token: token);
    await _store.writeServerUrl(state.serverUrl!);
    await _store.writeToken(token);
  }

  /// Forget the token (signed out or expired).
  Future<void> clearToken() async {
    if (_mode == AuthMode.cookie) return;
    state = Session(serverUrl: state.serverUrl);
    await _store.writeToken(null);
  }
}

final sessionProvider = NotifierProvider<SessionController, Session>(
  SessionController.new,
);

/// Bumped on every sign-in and sign-out. Providers holding server data watch
/// it, so a new session (maybe on another server) never sees the old one's.
class SessionEpoch extends Notifier<int> {
  @override
  int build() => 0;

  void next() => state++;
}

final sessionEpochProvider = NotifierProvider<SessionEpoch, int>(
  SessionEpoch.new,
);

/// `https://host[:port]` from what was typed, or null if it isn't one.
/// Android only allows https (no cleartext traffic), so [allowHttp] is false there.
String? normaliseServerUrl(String input, {bool allowHttp = true}) {
  final uri = Uri.tryParse(input.trim());
  final schemes = allowHttp ? const {'https', 'http'} : const {'https'};
  if (uri == null || !schemes.contains(uri.scheme) || uri.host.isEmpty) {
    return null;
  }
  return uri.origin;
}
