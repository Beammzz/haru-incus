import 'package:flutter_riverpod/flutter_riverpod.dart';

import 'unload_io.dart'
    if (dart.library.js_interop) 'unload_web.dart'
    as platform;

/// Has the browser ask before its page is closed or loaded again, or not any
/// more. Does nothing off the web.
final askBeforeUnloadProvider = Provider<void Function(bool on)>(
  (_) => platform.askBeforeUnload,
);

/// The same for a running upload, apart from the other: its end must not take
/// away what a shell or an editor asked for.
final askBeforeUploadLostProvider = Provider<void Function(bool on)>(
  (_) => platform.askBeforeUploadLost,
);
