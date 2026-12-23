import 'dart:async';
import 'dart:math';

import 'package:flutter/foundation.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/session.dart';
import '../widgets/cloud_init_editor.dart';

/// How long the names have to stay the same before the hub is asked.
const _pause = Duration(milliseconds: 800);

/// The most that one request may ask for.
const _most = 50;

/// What the hub takes as a name. It refuses a request with any other.
final _packageName = RegExp(r'^[A-Za-z0-9][A-Za-z0-9+._-]{0,99}$');

/// Of [names], those that can be asked for.
Set<String> askable(Iterable<String> names) =>
    names.where(_packageName.hasMatch).toSet();

/// What is known about the packages of one image, by name. A name that hasn't
/// been answered yet isn't there.
class PackageChecker extends Notifier<Map<String, PackageCheck>> {
  PackageChecker(this.target);

  final CloudTarget target;

  var _wanted = <String>{};
  final _asking = <String>{};
  Timer? _timer;

  @override
  Map<String, PackageCheck> build() {
    ref.watch(sessionEpochProvider);
    ref.onDispose(() => _timer?.cancel());
    _wanted = {};
    return const {};
  }

  /// These are the names in the text now.
  void want(Iterable<String> names) {
    final wanted = askable(names);
    if (setEquals(wanted, _wanted)) return;
    _wanted = wanted;
    _timer?.cancel();
    _timer = Timer(_pause, _ask);
  }

  /// Asks for all that aren't known: an unknown one is tried again.
  void _ask() {
    final names = [
      for (final name in _wanted)
        if ((state[name]?.state ?? PackageState.unknown) ==
                PackageState.unknown &&
            !_asking.contains(name))
          name,
    ];
    for (var at = 0; at < names.length; at += _most) {
      _check(names.sublist(at, min(at + _most, names.length)));
    }
  }

  Future<void> _check(List<String> names) async {
    _asking.addAll(names);
    List<PackageCheck> checks;
    try {
      checks = await ref
          .read(apiProvider)
          .packages
          .checkPackages(
            os: target.os,
            release: target.release,
            arch: target.arch,
            name: names,
          );
    } catch (_) {
      // It only informs: whatever went wrong, it couldn't be checked.
      checks = [
        for (final name in names)
          PackageCheck(name: name, state: PackageState.unknown),
      ];
    }
    // Another image has its own.
    if (!ref.mounted) return;
    _asking.removeAll(names);
    state = {...state, for (final check in checks) check.name: check};
  }
}

/// By image, so an answer is never shown for another one. It needs the
/// architecture.
final packageCheckProvider = NotifierProvider.autoDispose
    .family<PackageChecker, Map<String, PackageCheck>, CloudTarget>(
      PackageChecker.new,
    );
