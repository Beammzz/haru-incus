import 'package:flutter/foundation.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/core/font_license.dart';

void main() {
  tearDown(LicenseRegistry.reset);

  Future<Map<String, String>> licenses(WidgetTester tester) async {
    final entries = await tester.runAsync(LicenseRegistry.licenses.toList);
    return {
      for (final entry in entries!)
        entry.packages.single: entry.paragraphs.map((p) => p.text).join('\n'),
    };
  }

  testWidgets('the_fonts_licences_are_in_the_web_app', (tester) async {
    addFontLicenses(web: true);
    final found = await licenses(tester);
    for (final (font, owner) in [
      ('JetBrains Mono', 'The JetBrains Mono Project Authors'),
      ('Noto Sans JP', 'Adobe'),
      ('Noto Sans Thai', 'The Noto Project Authors'),
    ]) {
      expect(found[font], contains('SIL Open Font License, Version 1.1'));
      expect(found[font], contains(owner));
    }
  });

  testWidgets('android_has_only_the_licence_of_the_font_in_it', (tester) async {
    addFontLicenses(web: false);
    expect((await licenses(tester)).keys, ['JetBrains Mono']);
  });
}
