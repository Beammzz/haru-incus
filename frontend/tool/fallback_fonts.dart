// Fetches the fonts that the web build falls back to for Thai and Japanese.
//
//     cd frontend && dart run tool/fallback_fonts.dart
//
// Flutter's web engine asks for these files by itself, one small piece at a
// time, when a text has characters that no loaded font has. Which files, is
// fixed in the engine, so run this again after a Flutter update:
// `test/core/fallback_fonts_test.dart` fails when they no longer match.
import 'dart:io';

/// Where the files are, and what `web/flutter_bootstrap.js` points the engine
/// to. Outside `assets/`, so that they don't go into the Android app.
const fontsDir = 'web/fonts';

const _source = 'https://fonts.gstatic.com/s/';

/// The families the app ships, as the first part of their paths.
const _families = ['notosansjp', 'notosansthai'];

/// The paths that the engine of the Flutter in [flutterRoot] asks for, below
/// its base URL.
Set<String> fallbackFontPaths(String flutterRoot) {
  final data = File(
    '$flutterRoot/bin/cache/flutter_web_sdk/lib/_engine/engine/'
    'font_fallback_data.dart',
  ).readAsStringSync();
  return {
    for (final family in _families)
      for (final match in RegExp("'($family/[^']+)'").allMatches(data))
        match[1]!,
  };
}

/// The paths of the files in [fontsDir].
Set<String> shippedFontPaths() => {
  for (final file in Directory(fontsDir).listSync(recursive: true))
    if (file is File && file.path.endsWith('.woff2'))
      file.path.substring(fontsDir.length + 1),
};

Future<void> main() async {
  final wanted = fallbackFontPaths(Platform.environment['FLUTTER_ROOT']!);
  Directory(fontsDir).createSync(recursive: true);
  final shipped = shippedFontPaths();

  for (final path in shipped.difference(wanted)) {
    File('$fontsDir/$path').deleteSync();
    stdout.writeln('removed $path');
  }

  final client = HttpClient();
  for (final path in wanted.difference(shipped)) {
    final response = await (await client.getUrl(Uri.parse('$_source$path')))
        .close();
    if (response.statusCode != HttpStatus.ok) {
      throw HttpException('${response.statusCode} for $path');
    }
    final bytes = await response.expand((chunk) => chunk).toList();
    if (String.fromCharCodes(bytes.take(4)) != 'wOF2') {
      throw FormatException('not a WOFF2 font: $path');
    }
    File('$fontsDir/$path')
      ..createSync(recursive: true)
      ..writeAsBytesSync(bytes);
    stdout.writeln('fetched $path');
  }
  client.close();
}
