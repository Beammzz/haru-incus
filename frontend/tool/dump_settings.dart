/// Prints the list of settings, its examples and what its fields write, for
/// tool/check_cloud_init.py.
library;

import 'dart:convert';
import 'dart:io';

import 'package:incusui/features/cloud_init/data/cloud_config.dart';
import 'package:incusui/features/cloud_init/data/settings.dart';

void main() {
  final empty = CloudConfig.parse(emptyCloudConfig);
  String write(List<String> path, Object value) =>
      empty.write(path, value).text;
  const files = [
    {'path': '/etc/motd'},
    {'path': '/a', 'content': '#!/bin/sh\necho hi\n', 'permissions': '0755'},
  ];
  final texts = {
    'user': [
      write(['user', 'name'], 'alice'),
    ],
    'ssh_authorized_keys': [
      write(['ssh_authorized_keys'], ['ssh-ed25519 AAAA alice@example.com']),
    ],
    'packages': [
      write(['packages'], ['git', 'htop']),
    ],
    for (final setting in settings)
      setting.key: switch (setting.kind) {
        SettingKind.example => [empty.insert(setting.example!).config.text],
        // Those that YAML would read as something else too.
        final kind => [
          for (final value in switch (kind) {
            SettingKind.onOff => const [true, false],
            SettingKind.choice => setting.choices.map(Setting.valueOf),
            SettingKind.text => [
              'web1',
              'yes',
              '012',
              if (setting.isLong) 'a\nb\n',
            ],
            SettingKind.list => const [
              ['gh:alice', '1:30', 'no'],
            ],
            SettingKind.commands => const [
              ['ls -l', 'true', 'if a; then\n  b\nfi'],
            ],
            _ => const [files],
          })
            write([setting.key], value),
        ],
      },
  };
  stdout.writeln(
    jsonEncode({
      'known': [...knownKeys],
      'texts': texts,
      'image_systems': imageSystems,
      'systems': {
        for (final setting in settings)
          setting.key: imageSystems.where(setting.fits).toList(),
      },
    }),
  );
}
