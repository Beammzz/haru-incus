import 'package:flutter/foundation.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/core/font_license.dart';

void main() {
  testWidgets('the_fonts_licence_is_in_the_app', (tester) async {
    addFontLicense();
    final entries = await tester.runAsync(
      () => LicenseRegistry.licenses
          .where((entry) => entry.packages.contains('JetBrains Mono'))
          .toList(),
    );
    expect(
      entries!.single.paragraphs.map((p) => p.text).join('\n'),
      contains('SIL Open Font License, Version 1.1'),
    );
  });
}
