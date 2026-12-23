import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/features/cloud_init/data/user_data.dart';

void main() {
  test('user_data_is_checked_by_the_rules_of_the_hub', () {
    const header =
        'The first line must be #cloud-config, ## template: jinja or #!…';
    final longest = '#!/bin/sh\n${'#' * (64 * 1024 - 10)}';
    for (final text in [
      '#cloud-config',
      '#cloud-config\r\nuser:\r\n  name: harumi\r\n',
      '#!/bin/sh\necho "a: ["\n',
      '## template: jinja\n#cloud-config\n{% if a %}[{% endif %}\n',
      longest,
    ]) {
      expect(userDataError(text), isNull);
    }
    for (final (text, why) in [
      ('', header),
      ('packages: [git]\n', header),
      ('#cloud-config \n', header),
      ('##template: jinja\n', header),
      ('#cloud-config\n- git\n', 'Line 2: expected "key: value".'),
      ('#cloud-config\na: 1\na: 2\n', 'Line 3: this key is there twice.'),
      ('$longest#', 'At most 64 KiB.'),
      // Bytes, not letters.
      ('#!/bin/sh\n${'ก' * 22000}', 'At most 64 KiB.'),
    ]) {
      expect(userDataError(text), why);
    }
  });
}
