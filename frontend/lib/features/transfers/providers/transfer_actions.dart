import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/session.dart';
import '../../instances/data/instance_view.dart';

/// What the instance or snapshot has of its own, as a copy would find it. It
/// can hold passwords, so it is in memory only, while the form is open.
final copySourceProvider = FutureProvider.autoDispose
    .family<Editable, ({InstanceRef instance, String? snapshot})>((ref, args) {
      ref.watch(sessionEpochProvider);
      return ref
          .read(apiProvider)
          .instances
          .getEditableInstance(
            host: args.instance.hostId,
            project: args.instance.queryProject,
            name: args.instance.name,
            snapshot: args.snapshot,
          );
    });
