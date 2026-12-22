import 'dart:async';

import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';

import '../../../core/confirm.dart';
import '../../auth/providers/auth_controller.dart';

/// How many shells are connected.
class OpenShells extends Notifier<int> {
  /// The question of [mayLeaveShell], while it is on screen.
  Future<bool>? _question;

  @override
  int build() => 0;

  void add() => _change(1);

  void remove() => _change(-1);

  void _change(int by) {
    if (ref.mounted) state += by;
  }

  /// Whether nothing would be lost, or nobody is there to be asked.
  bool get _free => state == 0 || ref.read(authProvider).value is! SignedIn;

  /// A second way out while the question is open waits for the same answer.
  Future<bool> _ask(BuildContext context) => _question ??= confirm(
    context,
    title: 'Close the shell?',
    text: 'What runs in it is stopped.',
    action: 'Close',
  ).whenComplete(() => _question = null);
}

final openShellsProvider = NotifierProvider<OpenShells, int>(OpenShells.new);

/// Asks before something that ends the open shell. True to go on, at once when
/// none is open or the app is signed out.
Future<bool> mayLeaveShell(BuildContext context, WidgetRef ref) async {
  final shells = ref.read(openShellsProvider.notifier);
  return shells._free || await shells._ask(context);
}

/// [mayLeaveShell] as the `onExit` of a route whose page has a shell: covers
/// Back and the menu. With nothing to ask, the page changes at once.
FutureOr<bool> mayExitShellPage(BuildContext context, GoRouterState _) {
  final shells = ProviderScope.containerOf(
    context,
    listen: false,
  ).read(openShellsProvider.notifier);
  return shells._free ? true : shells._ask(context);
}
