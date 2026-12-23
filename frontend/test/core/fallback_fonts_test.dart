import 'dart:io';

import 'package:flutter_test/flutter_test.dart';

import '../../tool/fallback_fonts.dart';

void main() {
  test('the_web_build_has_the_fonts_this_flutter_asks_for', () {
    final wanted = fallbackFontPaths(Platform.environment['FLUTTER_ROOT']!);
    expect(
      wanted.where((path) => path.startsWith('notosansthai/')),
      isNotEmpty,
    );
    expect(wanted.where((path) => path.startsWith('notosansjp/')), isNotEmpty);
    expect(
      shippedFontPaths(),
      wanted,
      reason: 'After a Flutter update: dart run tool/fallback_fonts.dart',
    );
  });

  test('the_engine_gets_them_from_the_hub', () {
    final bootstrap = File('web/flutter_bootstrap.js').readAsStringSync();
    expect(bootstrap, contains("fontFallbackBaseUrl: 'fonts/'"));
    expect(fontsDir, 'web/fonts');
  });
}
