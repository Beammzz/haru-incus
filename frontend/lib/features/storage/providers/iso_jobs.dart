import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../core/session.dart';
import '../../instances/data/instance_view.dart';

/// The ISO jobs seen running, until they end well or are dismissed: what
/// failed stays when the tab or the page is left. The list that shows them
/// fills it. It must not watch the tasks: that would keep them, and what it
/// read, past the session.
final seenIsoJobsProvider = Provider<Set<String>>((ref) {
  ref.watch(sessionEpochProvider);
  return <String>{};
});

/// An ISO in an instance, as [EjectingIsos] knows it.
typedef IsoIn = ({InstanceRef instance, String pool, String iso});

/// The ISOs that are being taken out right now.
class EjectingIsos extends Notifier<Set<IsoIn>> {
  @override
  Set<IsoIn> build() {
    ref.watch(sessionEpochProvider);
    return const {};
  }

  void started(IsoIn iso) => state = {...state, iso};

  void ended(IsoIn iso) => state = {...state}..remove(iso);
}

final ejectingIsosProvider = NotifierProvider<EjectingIsos, Set<IsoIn>>(
  EjectingIsos.new,
);
