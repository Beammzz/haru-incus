import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/features/cloud_init/data/cloud_config.dart';
import 'package:incusui/features/cloud_init/data/settings.dart';

void main() {
  final examples = [
    for (final setting in settings)
      if (setting.example case final example?) (setting.key, example),
  ];

  test('keys_are_unique_and_known', () {
    final keys = [for (final setting in settings) setting.key];
    expect(keys.toSet(), hasLength(keys.length));
    expect(knownKeys, containsAll(keys));
    // Those of the fields that are always there.
    expect(knownKeys, containsAll(['user', 'ssh_authorized_keys', 'packages']));
  });

  test('only_examples_have_one', () {
    for (final setting in settings) {
      final isExample = setting.kind == SettingKind.example;
      expect(setting.example != null, isExample, reason: setting.key);
      final isChoice = setting.kind == SettingKind.choice;
      expect(setting.choices.isNotEmpty, isChoice, reason: setting.key);
    }
  });

  test('an_example_has_only_its_own_key', () {
    for (final (key, example) in examples) {
      final config = CloudConfig.parse('#cloud-config\n$example');
      expect(config.problem?.message, isNull, reason: key);
      expect(config.keys, [key]);
    }
  });

  test('an_example_is_short_and_says_what_to_change', () {
    for (final (key, example) in examples) {
      expect(example, startsWith('# '), reason: key);
      expect(example, endsWith('\n'), reason: key);
      final lines = example.trimRight().split('\n');
      final most = key == 'wireguard' ? 13 : 12;
      expect(lines.length, lessThanOrEqualTo(most), reason: key);
    }
  });

  // Which ones is for tool/check_cloud_init.py.
  test('systems_have_images', () {
    for (final Setting(:key, :systems) in settings) {
      expect(imageSystems, containsAll(systems), reason: key);
    }
  });

  test('help_is_one_sentence', () {
    for (final Setting(:key, :label, :help) in settings) {
      expect(help, matches(RegExp(r'^[A-Z].*\.$')), reason: key);
      expect(help, isNot(contains('. ')), reason: key);
      expect(label, isNot(endsWith('.')), reason: key);
    }
  });
}
