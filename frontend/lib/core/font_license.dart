import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

/// Adds the terminal font's licence, which has to go with the font, to the
/// app's licences. It is only read when they are shown.
void addFontLicense() => LicenseRegistry.addLicense(() async* {
  yield LicenseEntryWithLineBreaks(const [
    'JetBrains Mono',
  ], await rootBundle.loadString('assets/fonts/OFL.txt'));
});
