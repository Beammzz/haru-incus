import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/session.dart';

/// All API keys, read afresh for every session ([sessionEpochProvider]).
class KeysController extends AsyncNotifier<List<ApiKey>> {
  @override
  Future<List<ApiKey>> build() {
    ref.watch(sessionEpochProvider);
    return ref.read(apiProvider).keys.listKeys();
  }

  /// Create an API key; returns the key and its one-time token.
  ///
  /// Refetches the list even when the call fails (except `reauth_required`),
  /// so a create whose reply was lost still shows up in the list.
  Future<CreatedKey> create(CreateKey body) async {
    var reauth = false;
    try {
      return await ref.read(apiProvider).keys.createKey(body: body);
    } on Object catch (error) {
      reauth = errorCode(error) == 'reauth_required';
      rethrow;
    } finally {
      if (!reauth && ref.mounted) ref.invalidateSelf();
    }
  }

  /// Apply a partial change (`PATCH`) to key [id] and update the cached list.
  Future<ApiKey> change(int id, UpdateKey body) async {
    final updated = await ref
        .read(apiProvider)
        .keys
        .updateKey(id: id, body: body);
    if (ref.mounted) {
      final current = state.value;
      if (current != null) {
        state = AsyncData([
          for (final key in current) key.id == id ? updated : key,
        ]);
      } else {
        ref.invalidateSelf();
      }
    }
    return updated;
  }

  /// Delete key [id] and remove it from the cached list.
  Future<void> remove(int id) async {
    await ref.read(apiProvider).keys.deleteKey(id: id);
    if (ref.mounted) {
      final current = state.value;
      if (current != null) {
        state = AsyncData([
          for (final key in current)
            if (key.id != id) key,
        ]);
      } else {
        ref.invalidateSelf();
      }
    }
  }

  /// Replace key [id]'s secret and return the new one-time token.
  Future<String> newSecret(int id) async {
    final reply = await ref.read(apiProvider).keys.newKeySecret(id: id);
    return reply.token;
  }
}

final keysProvider =
    AsyncNotifierProvider.autoDispose<KeysController, List<ApiKey>>(
      KeysController.new,
    );

/// Clock used for key expiry and host-shell countdowns; overridden in tests.
final keysClockProvider = Provider<DateTime Function()>((_) => DateTime.now);
