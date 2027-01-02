import 'dart:async';

import 'package:dio/dio.dart' show Options;
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/events.dart';
import '../../../core/session.dart';
import '../data/update_view.dart';

/// What a cleanup would delete on a host, and its last one. Read from the host
/// itself, so again when something there has ended. While one runs it is asked
/// again and again, as the host tells nobody about those it starts itself.
final cleanupProvider = FutureProvider.autoDispose.family<HostCleanup, String>((
  ref,
  hostId,
) async {
  ref.watch(sessionEpochProvider);
  Timer? again;
  final events = ref.watch(appEventsProvider).listen((event) {
    switch (event) {
      case AppEventJobUpdated(:final job)
          when job.hostId == hostId && job.kind == 'host.cleanup':
      case AppEventUpdateRun(:final run)
          when run.hostId == hostId && !run.isActive:
      case AppEventHostStatus(status: HostStatusOnline())
          when event.hostId == hostId:
      case AppEventResync():
        ref.invalidateSelf();
      default:
        break;
    }
  });
  ref.onDispose(() {
    events.cancel();
    again?.cancel();
  });
  final cleanup = await ref
      .read(apiProvider)
      .updates
      .getHostCleanup(
        host: hostId,
        // The hub itself waits up to 30 s for the host.
        options: Options(receiveTimeout: const Duration(seconds: 60)),
      );
  if (ref.mounted && cleanup.last?.state == CleanupState.running) {
    again = Timer(const Duration(seconds: 5), ref.invalidateSelf);
  }
  return cleanup;
});
