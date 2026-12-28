import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/session.dart';
import '../../instances/data/instance_view.dart';

/// What the instance has of its own, as a copy would find it. It can hold
/// passwords, so it is in memory only, while the form is open.
final copySourceProvider = FutureProvider.autoDispose
    .family<Editable, InstanceRef>((ref, instance) {
      ref.watch(sessionEpochProvider);
      return ref
          .read(apiProvider)
          .instances
          .getEditableInstance(
            host: instance.hostId,
            project: instance.queryProject,
            name: instance.name,
          );
    });
