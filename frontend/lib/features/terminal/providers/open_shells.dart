import 'dart:async';

import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';

import '../../../core/confirm.dart';
import '../../../core/unload.dart';
import '../../auth/providers/auth_controller.dart';
import '../../editor/providers/editor_provider.dart';
import '../../files/providers/files_providers.dart';

/// How many shells are connected, consoles included.
class OpenShells extends Notifier<int> {
  /// Each one: whether it is a console (a screen counts as one), whether it is
  /// a screen, and its instance (null for a host).
  final _open = <({bool console, bool screen, String? name})>[];

  /// The question of [mayLeaveShell], while it is on screen.
  Future<bool>? _question;

  @override
  int build() => 0;

  void add({required bool console, bool screen = false, String? name}) {
    if (!ref.mounted) return;
    _open.add((console: console, screen: screen, name: name));
    state = _open.length;
  }

  void remove({required bool console, bool screen = false, String? name}) {
    if (!ref.mounted) return;
    _open.remove((console: console, screen: screen, name: name));
    state = _open.length;
  }

  /// What is open, in a few words; null when nothing is.
  String? get summary => switch (_open) {
    [] => null,
    [(screen: true, console: _, :final name)] => 'Screen open: $name',
    [(console: true, screen: _, :final name)] => 'Console open: $name',
    [(console: false, screen: _, name: final name?)] => 'Shell open: $name',
    [_] => 'Host shell open',
    _ => '${_open.length} shells open',
  };

  /// Whether nothing would be lost, or nobody is there to be asked.
  bool get _free => state == 0 || ref.read(authProvider).value is! SignedIn;

  /// A second way out while the question is open waits for the same answer.
  Future<bool> _ask(BuildContext context) {
    // A console is only looked at: closing it stops nothing.
    final onlyConsoles = _open.every((shell) => shell.console);
    return _question ??= confirm(
      context,
      title: !onlyConsoles
          ? 'Close the shell?'
          : _open.every((shell) => shell.screen)
          ? 'Close the screen?'
          : 'Close the console?',
      text: onlyConsoles
          ? 'What runs in the instance goes on.'
          : 'What runs in it is stopped.',
      action: 'Close',
    ).whenComplete(() => _question = null);
  }
}

final openShellsProvider = NotifierProvider<OpenShells, int>(OpenShells.new);

/// While a shell is connected or a file or YAML has unsaved changes, has the
/// browser ask before its page is closed or loaded again. Not when signed out: nothing may hold up the way to sign-in.
/// The app keeps it alive.
final unloadQuestionProvider = Provider<void>((ref) {
  final ask = ref.watch(askBeforeUnloadProvider);
  final unsavedFile = ref.watch(unsavedFileProvider);
  final unsavedYaml = ref.watch(unsavedYamlProvider);
  var asking = false;
  void set(bool on) {
    if (on != asking) ask(asking = on);
  }

  void update() => set(
    (ref.read(openShellsProvider) > 0 ||
            unsavedFile.value ||
            unsavedYaml.value) &&
        ref.read(authProvider).value is SignedIn,
  );
  // Listened to, not watched: that would wait for a frame, and a page in the
  // background has none.
  unsavedFile.addListener(update);
  unsavedYaml.addListener(update);
  ref
    ..onDispose(() => unsavedFile.removeListener(update))
    ..onDispose(() => unsavedYaml.removeListener(update))
    ..listen(openShellsProvider, (_, _) => update())
    ..listen(authProvider, (_, _) => update())
    ..onDispose(() => set(false));
  update();
});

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
