import 'dart:async';

import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/events.dart';
import '../../../core/session.dart';
import '../data/instance_view.dart';
import '../data/usage.dart';

/// What an instance's page knows. All parts can be there at once: a failed
/// read keeps the last [detail] and adds an [error].
class DetailState {
  const DetailState({
    this.detail,
    this.cpuPercent,
    this.error,
    this.gone = false,
  });

  final InstanceDetail? detail;

  /// Null until two samples can be compared.
  final double? cpuPercent;

  /// Why the last read failed.
  final Object? error;

  /// There is no instance of this name (any more).
  final bool gone;
}

/// One instance, read again whenever the hub says it changed.
class InstanceDetailController extends Notifier<DetailState> {
  InstanceDetailController(this.instance);

  final InstanceRef instance;

  /// Samples closer than this give a jumpy CPU load.
  static const _minSampleGapMs = 1000;

  bool _reading = false;
  bool _again = false;

  /// The hub said it was removed. It says so too if it comes back, so until
  /// then, or until events were missed, nothing is read. A read that found
  /// nothing may only have hit a swap, which the list needn't notice.
  bool _removed = false;

  /// The older of the two samples the CPU load is worked out from.
  RunState? _sample;

  @override
  DetailState build() {
    ref.watch(sessionEpochProvider);
    final events = ref.watch(appEventsProvider).listen(_onEvent);
    ref.onDispose(events.cancel);
    scheduleMicrotask(refresh);
    return const DetailState();
  }

  void _onEvent(AppEvent event) {
    final hostId = instance.hostId;
    switch (event) {
      case AppEventInstanceChanged() when event.ref == instance:
        refresh();
      case AppEventInstanceUpdated(instance: final updated)
          when updated.ref == instance:
        // Listed again under the same name, or just changed.
        _removed = false;
        if (state.gone) state = const DetailState();
        // Not worth asking a host that can't answer.
        if (!updated.stale) refresh();
      case AppEventInstanceRemoved() when event.ref == instance:
        _removed = true;
        state = const DetailState(gone: true);
      case AppEventHostStatus(status: HostStatusOnline())
          when event.hostId == hostId:
        refresh();
      case AppEventResync():
        // What says that it is back may be among the missed events.
        _removed = false;
        refresh();
      default:
        break;
    }
  }

  /// Read it again. One request at a time: calls during one make a single
  /// further one.
  Future<void> refresh() async {
    if (!ref.mounted || _removed) return;
    if (_reading) {
      _again = true;
      return;
    }
    _reading = true;
    try {
      do {
        _again = false;
        await _read();
      } while (_again && ref.mounted && !_removed);
    } finally {
      _reading = false;
    }
  }

  Future<void> _read() async {
    try {
      final detail = await ref
          .read(apiProvider)
          .instances
          .getInstance(
            host: instance.hostId,
            project: instance.queryProject,
            name: instance.name,
          );
      if (!ref.mounted || _removed) return;
      state = DetailState(detail: detail, cpuPercent: _load(detail.running));
    } on Object catch (error) {
      if (!ref.mounted || _removed) return;
      state = errorCode(error) == 'not_found'
          ? const DetailState(gone: true)
          : DetailState(
              detail: state.detail,
              cpuPercent: state.cpuPercent,
              error: error,
            );
    }
  }

  double? _load(RunState? now) {
    final before = _sample;
    if (now == null || before == null) {
      _sample = now;
      return null;
    }
    final gap = now.sampledAtMs - before.sampledAtMs;
    if (gap >= 0 &&
        gap < _minSampleGapMs &&
        now.startedAt == before.startedAt) {
      return state.cpuPercent;
    }
    _sample = now;
    return cpuPercent(before, now);
  }
}

final instanceDetailProvider = NotifierProvider.autoDispose
    .family<InstanceDetailController, DetailState, InstanceRef>(
      InstanceDetailController.new,
    );
