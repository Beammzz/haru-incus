import 'dart:async';
import 'dart:convert';

import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../api/incus_ui_api.dart'
    show AppEventInstanceRemoved, HostSummary, InstanceSummary;
import '../../../core/device_store.dart';
import '../../../core/events.dart';
import '../../../core/session.dart';
import '../../hosts/data/host_view.dart';
import '../../hosts/providers/hosts_provider.dart';
import '../data/instance_view.dart';
import 'instances_provider.dart';

/// The instances pinned to the sidebar, in the order they were pinned. Kept on
/// the device for each server; [pinnedInstancesProvider] is what shows.
class PinsController extends Notifier<List<InstanceRef>> {
  late String _key;
  late Future<void> _loaded;

  /// Pins of renames under way, which are not dropped meanwhile.
  final _held = <InstanceRef>{};

  /// Pins of renamed instances that have not been listed yet.
  final _awaited = <InstanceRef>{};

  @override
  List<InstanceRef> build() {
    final server = ref.watch(sessionProvider.select((s) => s.serverUrl));
    _key = 'pins:$server';
    ref
      ..listen(instancesProvider, (_, _) => _dropGone())
      ..listen(hostsProvider, (_, _) => _dropGone());
    final events = ref.watch(appEventsProvider).listen((event) {
      if (event is AppEventInstanceRemoved) _dropRemoved(event.ref);
    });
    ref.onDispose(events.cancel);
    _loaded = _load();
    return const [];
  }

  Future<void> _load() async {
    final key = _key;
    try {
      final text = await ref.read(deviceStoreProvider).read(key);
      if (!ref.mounted || key != _key || text == null) return;
      state = [
        for (final pin in jsonDecode(text) as List<Object?>)
          if (pin case {'host': final String host, 'name': final String name})
            (
              hostId: host,
              // Not there for `default`, nor from before projects.
              project: pin['project'] as String? ?? defaultProject,
              name: name,
            ),
      ];
      _dropGone();
    } on Object {
      // No pins, then.
    }
  }

  Future<void> toggle(InstanceRef instance) async {
    await _loaded;
    if (!ref.mounted) return;
    _keep(
      state.contains(instance)
          ? [
              for (final pin in state)
                if (pin != instance) pin,
            ]
          : [...state, instance],
    );
  }

  /// Has the pins of [from], and of its kept version, follow its rename to
  /// [to]: call what is returned with whether it was done. The job doesn't say
  /// the new name.
  void Function(bool done) renaming(InstanceRef from, String to) {
    final alive = ref.keepAlive();
    InstanceRef named(String name) =>
        (hostId: from.hostId, project: from.project, name: name);
    final pairs = {
      from: named(to),
      named('${from.name}-old'): named('$to-old'),
    };
    _held.addAll(pairs.keys);
    Future<void> end(bool done) async {
      await _loaded;
      if (!ref.mounted) return;
      _held.removeAll(pairs.keys);
      if (done) {
        _awaited.addAll(pairs.values);
        _keep([for (final pin in state) pairs[pin] ?? pin]);
      } else {
        _dropGone();
      }
      alive.close();
    }

    return (done) => unawaited(end(done));
  }

  void _keep(List<InstanceRef> pins) {
    state = pins;
    final text = jsonEncode([
      for (final pin in pins)
        {'host': pin.hostId, 'project': ?pin.queryProject, 'name': pin.name},
    ]);
    ref.read(deviceStoreProvider).write(_key, text).ignore();
  }

  void _dropRemoved(InstanceRef gone) {
    final others = ref.read(instancesProvider).value ?? const [];
    if (!state.contains(gone) ||
        _held.contains(gone) ||
        _awaited.contains(gone) ||
        others.any((i) => _standsIn(i, gone))) {
      return;
    }
    _keep([
      for (final pin in state)
        if (pin != gone) pin,
    ]);
  }

  /// Whether an update or roll back has [pin] under the name of [i].
  static bool _standsIn(InstanceSummary i, InstanceRef pin) =>
      i.hostId == pin.hostId &&
      i.inProject == pin.project &&
      (i.previousOf == pin.name || i.newFor == pin.name);

  /// Forget the pins of what is not in the hub's lists any more.
  void _dropGone() {
    final hosts = ref.read(hostsProvider);
    final instances = ref.read(instancesProvider);
    if (hosts is! AsyncData<List<HostSummary>> ||
        instances is! AsyncData<List<InstanceSummary>> ||
        hosts.isLoading ||
        instances.isLoading) {
      return;
    }
    final asRead = ref.read(instancesProvider.notifier).isAsRead;
    final online = {for (final h in hosts.value) h.id: h.isOnline};
    _awaited.removeWhere((pin) => instances.value.any((i) => i.ref == pin));
    bool gone(InstanceRef pin) {
      if (!online.containsKey(pin.hostId)) return true;
      if (_held.contains(pin) || _awaited.contains(pin)) return false;
      final there = instances.value.where((i) => i.hostId == pin.hostId);
      // No instances at all: the hub may not have read them yet.
      return asRead &&
          online[pin.hostId]! &&
          there.isNotEmpty &&
          !there.any((i) => i.stale || i.ref == pin || _standsIn(i, pin));
    }

    final left = [
      for (final pin in state)
        if (!gone(pin)) pin,
    ];
    if (left.length != state.length) _keep(left);
  }
}

final pinsProvider =
    NotifierProvider.autoDispose<PinsController, List<InstanceRef>>(
      PinsController.new,
    );

/// The pinned instances that exist.
final pinnedInstancesProvider = Provider.autoDispose<List<InstanceSummary>>((
  ref,
) {
  final all = ref.watch(instancesProvider).value ?? const <InstanceSummary>[];
  final instances = {for (final i in all) i.ref: i};
  return [for (final pin in ref.watch(pinsProvider)) ?instances[pin]];
});
