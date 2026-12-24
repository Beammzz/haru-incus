import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/session.dart';

sealed class AuthState {
  const AuthState();
}

class SignedOut extends AuthState {
  const SignedOut();
}

class SignedIn extends AuthState {
  const SignedIn(this.user);

  final User user;
}

/// The hub didn't say who is signed in: it can't be reached, or it failed.
class Unreachable extends AuthState {
  const Unreachable(this.error);

  final Object error;
}

/// The hub signed Android in but sent no token to use as a bearer.
class MissingTokenError implements Exception {
  const MissingTokenError();

  @override
  String toString() => 'The server sent no session token.';
}

/// Who is signed in. Starts by loading the stored session and asking `me`;
/// any later `401` signs out.
class AuthController extends AsyncNotifier<AuthState> {
  @override
  Future<AuthState> build() async {
    ref.listen(unauthorizedProvider, (_, _) => _expired());
    final session = ref.read(sessionProvider.notifier);
    await session.load();
    final mode = ref.read(authModeProvider);
    if (mode == AuthMode.bearer && ref.read(sessionProvider).token == null) {
      return const SignedOut();
    }
    try {
      final me = await ref.read(apiProvider).auth.getMe();
      return SignedIn(me.user);
    } on Object catch (error) {
      if (errorCode(error) != 'unauthorized') return Unreachable(error);
      await session.clearToken();
      return const SignedOut();
    }
  }

  /// Sign in. [serverUrl] is the normalised hub URL (Android only).
  /// Throws the call's error so the form can show it.
  Future<void> login({
    String? serverUrl,
    required String username,
    required String password,
    required String totp,
  }) async {
    final session = ref.read(sessionProvider.notifier);
    if (serverUrl != null) session.useServer(serverUrl);
    // Android keeps the token and sends it as a bearer; the web app is
    // signed in by the cookie alone and never asks for it.
    final bearer = ref.read(authModeProvider) == AuthMode.bearer;
    final reply = await ref
        .read(apiProvider)
        .auth
        .login(
          body: LoginRequest(
            username: username,
            password: password,
            totp: totp,
            bearer: bearer ? true : null,
          ),
        );
    if (bearer) {
      final token = reply.token;
      if (token == null) throw const MissingTokenError();
      await session.signedIn(token);
    }
    ref.read(sessionEpochProvider.notifier).next();
    state = AsyncData(SignedIn(reply.user));
  }

  /// To the sign-in form although the hub hasn't answered (Android), as that
  /// is where the server can be changed.
  void toSignIn() {
    if (state.value is Unreachable) state = const AsyncData(SignedOut());
  }

  /// Throws the call's error if that leaves the session signed in.
  Future<void> logout() async {
    try {
      await ref.read(apiProvider).auth.logout();
    } on Object catch (error) {
      // Android forgets its token below, so it is signed out either way. The
      // web's cookie is only the hub's to end: it would still sign in.
      if (ref.read(authModeProvider) == AuthMode.cookie &&
          errorCode(error) != 'unauthorized') {
        rethrow;
      }
    }
    await ref.read(sessionProvider.notifier).clearToken();
    ref.read(sessionEpochProvider.notifier).next();
    state = const AsyncData(SignedOut());
  }

  Future<void> _expired() async {
    if (state.value is! SignedIn) return;
    await ref.read(sessionProvider.notifier).clearToken();
    ref.read(sessionEpochProvider.notifier).next();
    state = const AsyncData(SignedOut());
  }
}

final authProvider = AsyncNotifierProvider<AuthController, AuthState>(
  AuthController.new,
);
