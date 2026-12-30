import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import 'app.dart';
import 'core/fallback_fonts.dart';
import 'core/font_license.dart';
import 'core/web_binding.dart';

void main() {
  ensureAppBindingInitialized();
  addFontLicenses();
  runApp(
    ProviderScope(
      // Lists refetch on reconnect and `resync`; no silent retry loops (a
      // retried 401 would hide the sign-out).
      retry: (_, _) => null,
      child: const IncusUiApp(),
    ),
  );
  loadFirstFallbackFont();
}
