import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/session.dart';

/// Recent writes, shells and refusals of one API key (newest first).
final keyActivityProvider = FutureProvider.autoDispose
    .family<List<ActivityEntry>, int>((ref, id) {
      ref.watch(sessionEpochProvider);
      return ref.read(apiProvider).keys.keyActivity(id: id);
    });
