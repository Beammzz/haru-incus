import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/session.dart';
import '../data/instance_op.dart';
import '../data/instance_view.dart';
import 'instance_actions.dart';

/// Whether an OCI container's tag has a newer image. The registry limits how
/// often it can be asked, so this never follows events: it reads when first
/// watched, on [refresh], and after an update or rollback here.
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
      const swaps = {InstanceOp.update, InstanceOp.rollback};
      if (now == null && swaps.contains(before)) refresh();
    });
    return ref
        .read(apiProvider)
        .instances
        .checkUpdate(host: instance.hostId, name: instance.name);
  }

  void refresh() => ref.invalidateSelf();
}

final updateCheckProvider = AsyncNotifierProvider.autoDispose
    .family<UpdateCheckController, UpdateCheck, InstanceRef>(
      UpdateCheckController.new,
    );
