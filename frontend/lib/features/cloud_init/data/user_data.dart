import 'dart:convert';

import 'cloud_config.dart';

/// Why the hub would refuse [text] as an instance's cloud-init. Never has any
/// of the text. The rules: backend/crates/server/src/cloud_init/mod.rs.
String? userDataError(String text) {
  if (utf8.encode(text).length > 64 * 1024) return 'At most 64 KiB.';
  var first = text.split('\n').first;
  if (first.endsWith('\r')) first = first.substring(0, first.length - 1);
  if (first.startsWith('#!') || first == '## template: jinja') return null;
  if (first != '#cloud-config') {
    return 'The first line must be #cloud-config, ## template: jinja or #!…';
  }
  return CloudConfig.parse(text).problem?.message;
}
