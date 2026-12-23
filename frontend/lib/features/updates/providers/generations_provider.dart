import 'package:dio/dio.dart' show Options;
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/events.dart';
import '../../../core/session.dart';
import '../data/update_view.dart';

/// A host's NixOS generations, newest first. Read from the host itself, so
/// again after a run on it, and when its agent connects, maybe another one.
final generationsProvider = FutureProvider.autoDispose
    .family<List<HostGeneration>, String>((ref, hostId) {
      ref.watch(sessionEpochProvider);
      final events = ref.watch(appEventsProvider).listen((event) {
        switch (event) {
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
      ref.onDispose(events.cancel);
      return ref
          .read(apiProvider)
          .updates
          .listHostGenerations(
            host: hostId,
            // The hub itself waits up to 30 s for the host.
            options: Options(receiveTimeout: const Duration(seconds: 60)),
          );
    });
