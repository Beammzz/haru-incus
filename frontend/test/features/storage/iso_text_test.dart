// Run with `--platform chrome` too: there ints are doubles.
import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/features/storage/data/storage_view.dart';

void main() {
  test('the_time_text_follows_the_size', () {
    String of(int? bytes) => uploadTime(bytes);
    expect(of(null), 'About 35 min for 6 GB from outside your network');
    expect(of(6000000000), 'About 35 min for 6 GB from outside your network');
    // Over 2^32: a 32 bit cut would say far less.
    expect(of(6442450944), 'About 38 min for 6.4 GB from outside your network');
    expect(
      of(12000000000),
      'About 1 h 9 min for 12 GB from outside your network',
    );
    expect(of(650000000), 'About 4 min for 650 MB from outside your network');
    expect(of(20000000), 'Under a minute for 20 MB from outside your network');
  });

  test('a_file_name_becomes_a_volume_name', () {
    for (final (file, name) in [
      ('debian-13.1.0-amd64-netinst.iso', 'debian-13.1.0-amd64-netinst'),
      ('Win11_25H2 (x64).ISO', 'Win11_25H2-x64'),
      ('--über  linux--.iso', 'ber-linux'),
      ('.iso', ''),
      ('${'a' * 70}.iso', 'a' * 63),
      ('${'a' * 62}-b.iso', 'a' * 62),
      ('image.img', 'image.img'),
    ]) {
      expect(isoName(file), name, reason: file);
      if (name.isNotEmpty) expect(volumeNameError(name), isNull, reason: name);
    }
  });
}
