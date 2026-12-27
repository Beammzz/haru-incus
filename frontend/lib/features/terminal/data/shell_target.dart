import 'package:flutter/foundation.dart';

/// Where a shell runs: in an instance, on its console or screen, or on a host
/// itself.
@immutable
class ShellTarget {
  /// A shell in the instance, or with [console] its own text console or with
  /// [screen] the picture of a VM, which [force] takes over from whoever has it
  /// open.
  const ShellTarget.instance(
    this.hostId,
    String this.name, {
    this.project,
    this.console = false,
    this.screen = false,
    this.force = false,
  });

  const ShellTarget.host(this.hostId)
    : name = null,
      project = null,
      console = false,
      screen = false,
      force = false;

  final String hostId;

  /// The instance; null for the host itself.
  final String? name;

  /// The instance's project; null for `default`.
  final String? project;
  final bool console;
  final bool screen;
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
          'kind': screen
              ? 'screen'
              : console
              ? 'console'
              : 'exec',
          'force': '$force',
          'project': ?project,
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
      other.project == project &&
      other.console == console &&
      other.screen == screen &&
      other.force == force;

  @override
  int get hashCode =>
      Object.hash(hostId, name, project, console, screen, force);
}
