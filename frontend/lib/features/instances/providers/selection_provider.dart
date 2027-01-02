import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../api/incus_ui_api.dart';
import '../../hosts/providers/hosts_provider.dart';
import '../data/instance_availability.dart';
import '../data/instance_view.dart';
import 'instance_actions.dart';
import 'instances_provider.dart';

/// Those that the filters show and that can take an action now: their host is
/// online and nothing runs on them.
final selectableProvider = Provider.autoDispose<List<InstanceSummary>>((ref) {
  final filter = ref.watch(instanceFilterProvider);
  final hosts = ref.watch(hostsByIdProvider);
  final busy = ref.watch(instanceActionsProvider);
  return [
    for (final i
        in ref.watch(instancesProvider).value ?? const <InstanceSummary>[])
      if (filter.matches(i) &&
          !busy.containsKey(i.key) &&
          availabilityOf(i, hosts).online)
        i,
  ];
});

/// The instances that are ticked in the list, as long as it is open. One that
/// can't be selected any more is dropped for good.
class SelectionController extends Notifier<Set<InstanceRef>> {
  @override
  Set<InstanceRef> build() {
    ref.listen(selectableProvider, (_, now) {
      final left = state.intersection({for (final i in now) i.ref});
      if (left.length < state.length) state = left;
    });
    return const {};
  }

  void toggle(InstanceRef instance) => state = state.contains(instance)
      ? ({...state}..remove(instance))
      : {...state, instance};

  void setAll(Iterable<InstanceRef> instances) => state = {...instances};

  void clear() => state = const {};
}

final selectionProvider =
    NotifierProvider.autoDispose<SelectionController, Set<InstanceRef>>(
      SelectionController.new,
    );

/// What is selected, as it is now.
final selectedProvider = Provider.autoDispose<List<InstanceSummary>>((ref) {
  final selection = ref.watch(selectionProvider);
  return [
    for (final i in ref.watch(selectableProvider))
      if (selection.contains(i.ref)) i,
  ];
});
