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
      if (errorCode(error) == 'unauthorized') await session.clearToken();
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
    final reply = await ref
        .read(apiProvider)
        .auth
        .login(
          body: LoginRequest(
            username: username,
            password: password,
            totp: totp,
          ),
        );
    await session.signedIn(reply.token);
    ref.read(sessionEpochProvider.notifier).next();
    state = AsyncData(SignedIn(reply.user));
  }

  Future<void> logout() async {
    try {
      await ref.read(apiProvider).auth.logout();
    } on Object {
      // Signed out either way: the token is forgotten below.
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
