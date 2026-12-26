import 'dart:async';

import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../api/incus_ui_api.dart';
import 'events.dart';
import 'session.dart';

/// Something of one host that a page lists, read again when an event says it
/// changed. One read runs at a time, and events during it make a single further
/// one. What was read stays meanwhile, and after a read that fails.
abstract class HostReadController<T> extends AsyncNotifier<T> {
  HostReadController(this.hostId);

  final String hostId;

  bool _reading = false;
  bool _again = false;

  /// Counts the builds; a read of an earlier one is dropped.
  int _turn = 0;

  Future<T> read();

  /// Whether [event], one about this host or about no host, changes it.
  bool changes(AppEvent event);

  @override
  Future<T> build() async {
    ref.watch(sessionEpochProvider);
    final events = ref.watch(appEventsProvider).listen((event) {
      if (_common(event) || changes(event)) unawaited(_refresh());
    });
    ref.onDispose(events.cancel);
    final turn = ++_turn;
    _reading = true;
    _again = false;
    try {
      return await read();
    } finally {
      if (turn == _turn) {
        _reading = false;
        if (_again) scheduleMicrotask(_refresh);
      }
    }
  }

  /// What every such list is read again for.
  bool _common(AppEvent event) => switch (event) {
    AppEventHostStatus(status: HostStatusOnline()) => event.hostId == hostId,
    // Who uses what. A new one, or one with other devices, is `changed`;
    // `updated` is its state and addresses.
    AppEventInstanceChanged() => event.hostId == hostId,
    AppEventInstanceRemoved() => event.hostId == hostId,
    AppEventResync() => true,
    _ => false,
  };

  Future<void> _refresh() async {
    if (!ref.mounted) return;
    if (_reading) {
      _again = true;
      return;
    }
    final turn = _turn;
    _reading = true;
    do {
      _again = false;
      AsyncValue<T> next;
      try {
        next = AsyncData(await read());
      } on Object catch (error, stack) {
        next = AsyncError(error, stack);
      }
      if (!ref.mounted || turn != _turn) return;
      state = next;
    } while (_again);
    _reading = false;
  }
}
