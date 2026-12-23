import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

/// Adds the licences of the fonts, which have to go with them, to the app's
/// licences. They are only read when they are shown.
///
/// The Noto fonts are only in the [web] build (`web/fonts/`).
void addFontLicenses({bool web = kIsWeb}) =>
    LicenseRegistry.addLicense(() async* {
      for (final (font, file) in [
        ('JetBrains Mono', 'OFL.txt'),
        if (web) ...[
          ('Noto Sans JP', 'OFL-NotoSansJP.txt'),
          ('Noto Sans Thai', 'OFL-NotoSansThai.txt'),
        ],
      ]) {
        yield LicenseEntryWithLineBreaks([
          font,
        ], await rootBundle.loadString('assets/fonts/$file'));
      }
    });
