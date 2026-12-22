import 'package:flutter/foundation.dart';

/// Where a shell runs: in an instance, on its console, or on a host itself.
@immutable
class ShellTarget {
  /// A shell in the instance, or with [console] its own text console, which
  /// [force] takes over from whoever has it open.
  const ShellTarget.instance(
    this.hostId,
    String this.name, {
    this.console = false,
    this.force = false,
  });

  const ShellTarget.host(this.hostId)
    : name = null,
      console = false,
      force = false;

  final String hostId;

  /// The instance; null for the host itself.
  final String? name;
  final bool console;
  final bool force;

  /// The hub's endpoint for it, with the first size of the terminal.
  Uri uri(int cols, int rows) {
    final host = '/api/v1/hosts/${Uri.encodeComponent(hostId)}';
    final name = this.name;
    return Uri(
      path: name == null
          ? '$host/shell'
          : '$host/instances/${Uri.encodeComponent(name)}/shell',
      queryParameters: {
        if (name != null) ...{
          'kind': console ? 'console' : 'exec',
          'force': '$force',
        },
        'cols': '$cols',
        'rows': '$rows',
      },
    );
  }

  @override
  bool operator ==(Object other) =>
      other is ShellTarget &&
      other.hostId == hostId &&
      other.name == name &&
      other.console == console &&
      other.force == force;

  @override
  int get hashCode => Object.hash(hostId, name, console, force);
}
