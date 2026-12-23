import 'dart:convert';

import 'cloud_config.dart';

/// Why the hub would refuse [text] as an instance's cloud-init. Never has any
/// of the text. The rules: backend/crates/server/src/cloud_init/mod.rs.
String? userDataError(String text) {
  if (utf8.encode(text).length > 64 * 1024) return 'At most 64 KiB.';
  final first = text.split('\n').first.replaceFirst(RegExp(r'[ \t\r]+$'), '');
  if (first.startsWith('#!') || first == '## template: jinja') return null;
  if (first != '#cloud-config') {
    return 'The first line must be #cloud-config, ## template: jinja or #!…';
  }
  final problem = CloudConfig.parse(text).problem;
  return problem != null && problem.blocksCreate ? problem.message : null;
}
