import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/session.dart';
import '../data/instance_view.dart';
import 'instance_actions.dart';
import 'instance_detail_provider.dart';

/// Whether an OCI container's tag has a newer image. The registry limits how
/// often it can be asked, so this doesn't follow events: it reads when first
/// watched, on [refresh], after an update or rollback here, and once when the
/// container was replaced from elsewhere.
class UpdateCheckController extends AsyncNotifier<UpdateCheck> {
  UpdateCheckController(this.instance);

  final InstanceRef instance;

  @override
  Future<UpdateCheck> build() {
    ref.watch(sessionEpochProvider);
    ref.listen(instanceActionsProvider.select((ops) => ops[instance.key]), (
      before,
      now,
    ) {
      if (now == null && (before?.isSwap ?? false)) refresh();
    });
    // Another container under the same name: updated on another device. The
    // detail can be missing for a moment in between.
    var known = ref.read(instanceDetailProvider(instance)).detail?.createdAt;
    ref.listen(
      instanceDetailProvider(instance).select((s) => s.detail?.createdAt),
      (_, now) {
        if (now == null || now == known) return;
        final replaced = known != null;
        known = now;
        final op = ref.read(instanceActionsProvider)[instance.key];
        // One from here is read at its end.
        if (replaced && !(op?.isSwap ?? false)) refresh();
      },
    );
    return ref
        .read(apiProvider)
        .instances
        .checkUpdate(
          host: instance.hostId,
          project: instance.queryProject,
          name: instance.name,
        );
  }

  void refresh() => ref.invalidateSelf();
}

final updateCheckProvider = AsyncNotifierProvider.autoDispose
    .family<UpdateCheckController, UpdateCheck, InstanceRef>(
      UpdateCheckController.new,
    );
