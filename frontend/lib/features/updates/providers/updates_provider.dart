import 'package:dio/dio.dart' show Options;
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/events.dart';
import '../../../core/jobs.dart';
import '../../../core/session.dart';
import 'cleanup_provider.dart';

/// The updates of every host and the rollout, read again whenever an event says
/// that something about them changed. The signed-in layout keeps it alive.
class UpdatesController extends AsyncNotifier<UpdatesOverview> {
  @override
  Future<UpdatesOverview> build() {
    ref.watch(sessionEpochProvider);
    final events = ref.watch(appEventsProvider).listen(_onEvent);
    ref.onDispose(events.cancel);
    return _api.listUpdates();
  }

  UpdatesClient get _api => ref.read(apiProvider).updates;

  void _onEvent(AppEvent event) {
    switch (event) {
      case AppEventUpdateStatus() ||
          AppEventUpdateRun() ||
          AppEventUpdateRollout() ||
          AppEventHostStatus() ||
          AppEventHostRemoved() ||
          AppEventResync():
        refresh();
      default:
        break;
    }
  }

  void refresh() {
    if (ref.mounted) ref.invalidateSelf();
  }

  /// Looks for updates on the host, or on every one. Returns once the hub has
  /// begun; the results come as events.
  Future<void> check({String? hostId}) =>
      _api.checkUpdates(body: CheckUpdatesRequest(hostId: hostId));

  /// Returns once the update runs.
  Future<void> start(String hostId, UpdateScope scope) async {
    await _api.startHostUpdate(
      host: hostId,
      body: UpdateScopeRequest(scope: scope),
      // The hub itself waits up to 30 s for the host.
      options: Options(receiveTimeout: const Duration(seconds: 60)),
    );
    refresh();
  }

  /// Returns once the rollback runs.
  Future<void> rollback(String hostId, int generation) async {
    await _api.startHostRollback(
      host: hostId,
      body: HostRollbackRequest(generation: generation),
      options: Options(receiveTimeout: const Duration(seconds: 60)),
    );
    refresh();
  }

  /// Returns once the cleanup runs, which deletes [generations].
  Future<void> cleanUp(String hostId, List<int> generations) async {
    await _api.startHostCleanup(
      host: hostId,
      body: HostCleanupRequest(generations: generations),
      options: Options(receiveTimeout: const Duration(seconds: 60)),
    );
    if (ref.mounted) ref.invalidate(cleanupProvider(hostId));
  }

  /// "Update all", one host after the other.
  Future<void> startRollout(UpdateScope scope) async {
    await _api.startRollout(body: UpdateScopeRequest(scope: scope));
    refresh();
  }

  /// Returns the job, for [JobsController.follow].
  Future<String> reboot(String hostId) async {
    ref.read(jobsProvider.notifier); // alive, so that its end isn't missed
    return (await _api.rebootHost(host: hostId)).jobId;
  }

  /// Returns the job, for [JobsController.follow].
  Future<String> shutdown(String hostId) async {
    ref.read(jobsProvider.notifier); // alive, so that its end isn't missed
    return (await _api.shutdownHost(host: hostId)).jobId;
  }
}

final updatesProvider =
    AsyncNotifierProvider.autoDispose<UpdatesController, UpdatesOverview>(
      UpdatesController.new,
    );

/// How many hosts can be updated from here and have something new.
final updatesAvailableCountProvider = Provider.autoDispose<int>((ref) {
  final hosts = ref.watch(updatesProvider).value?.hosts ?? const [];
  return hosts.where((h) => h.configured && h.anyUpdate).length;
});

typedef PreviewKey = ({String hostId, UpdateScope scope});

class _Pending {
  late final Future<UpdatePreview> reply;

  /// False once something changed on the host: the reply isn't kept then.
  bool keep = true;
}

/// Dry-build previews, kept until something changes on their host: they can
/// take minutes on a phone.
class UpdatePreviewCache extends Notifier<Map<PreviewKey, UpdatePreview>> {
  /// The host refuses a second preview while one runs, so it is shared.
  final _pending = <PreviewKey, _Pending>{};

  @override
  Map<PreviewKey, UpdatePreview> build() {
    ref.watch(sessionEpochProvider);
    final events = ref.watch(appEventsProvider).listen(_onEvent);
    ref.onDispose(() {
      events.cancel();
      for (final pending in _pending.values) {
        pending.keep = false;
      }
      _pending.clear();
    });
    return const {};
  }

  void _onEvent(AppEvent event) {
    switch (event) {
      case AppEventUpdateStatus(:final hostId) ||
          AppEventHostRemoved(:final hostId):
        _drop((key) => key.hostId == hostId);
      case AppEventUpdateRun(:final run):
        _drop((key) => key.hostId == run.hostId);
      case AppEventResync():
        _drop((_) => true);
      default:
        break;
    }
  }

  void _drop(bool Function(PreviewKey) test) {
    for (final MapEntry(:key, :value) in _pending.entries) {
      if (test(key)) value.keep = false;
    }
    if (state.keys.any(test)) {
      state = {...state}..removeWhere((key, _) => test(key));
    }
  }

  /// The one kept or running, or else a new one.
  Future<UpdatePreview> load(PreviewKey key) async {
    if (state[key] case final known?) return known;
    if (_pending[key] case final pending?) return pending.reply;
    final pending = _pending[key] = _Pending();
    pending.reply = _ask(key, pending);
    return pending.reply;
  }

  Future<UpdatePreview> _ask(PreviewKey key, _Pending pending) async {
    try {
      final preview = await ref
          .read(apiProvider)
          .updates
          .previewHostUpdate(
            host: key.hostId,
            body: UpdateScopeRequest(scope: key.scope),
            // The hub gives the host 10 minutes.
            options: Options(receiveTimeout: const Duration(seconds: 620)),
          );
      if (pending.keep) state = {...state, key: preview};
      return preview;
    } finally {
      if (identical(_pending[key], pending)) _pending.remove(key);
    }
  }
}

final updatePreviewCacheProvider =
    NotifierProvider<UpdatePreviewCache, Map<PreviewKey, UpdatePreview>>(
      UpdatePreviewCache.new,
    );
