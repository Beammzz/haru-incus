import 'dart:async';
import 'dart:convert';

import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../api/incus_ui_api.dart' show HostSummary, InstanceSummary;
import '../../../core/device_store.dart';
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

  @override
  List<InstanceRef> build() {
    final server = ref.watch(sessionProvider.select((s) => s.serverUrl));
    _key = 'pins:$server';
    ref
      ..listen(instancesProvider, (_, _) => _dropGone())
      ..listen(hostsProvider, (_, _) => _dropGone());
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
            (hostId: host, name: name),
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

  void _keep(List<InstanceRef> pins) {
    state = pins;
    final text = jsonEncode([
      for (final pin in pins) {'host': pin.hostId, 'name': pin.name},
    ]);
    ref.read(deviceStoreProvider).write(_key, text).ignore();
  }

  /// Forget the pins of instances that are gone for good.
  void _dropGone() {
    final hosts = ref.read(hostsProvider);
    final instances = ref.read(instancesProvider);
    if (hosts is! AsyncData<List<HostSummary>> ||
        instances is! AsyncData<List<InstanceSummary>> ||
        hosts.isLoading ||
        instances.isLoading) {
      return;
    }
    final online = {for (final h in hosts.value) h.id: h.isOnline};
    bool gone(InstanceRef pin) {
      if (!online.containsKey(pin.hostId)) return true;
      final there = instances.value.where((i) => i.hostId == pin.hostId);
      // No instances at all: the hub may not have read them yet.
      return online[pin.hostId]! &&
          there.isNotEmpty &&
          !there.any(
            (i) =>
                i.stale ||
                i.name == pin.name ||
                // An update or roll back has it under another name.
                i.previousOf == pin.name ||
                i.newFor == pin.name,
          );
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
