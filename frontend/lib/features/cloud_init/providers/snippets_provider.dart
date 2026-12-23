import 'dart:async';

import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/confirm.dart';
import '../../../core/session.dart';
import '../../auth/providers/auth_controller.dart';

/// The snippets by name, without their texts.
final snippetsProvider = FutureProvider.autoDispose<List<SnippetSummary>>((
  ref,
) {
  ref.watch(sessionEpochProvider);
  return ref.read(apiProvider).cloudInit.listSnippets();
});

final snippetProvider = FutureProvider.autoDispose.family<Snippet, int>((
  ref,
  id,
) {
  ref.watch(sessionEpochProvider);
  return ref.read(apiProvider).cloudInit.getSnippet(id: id);
});

/// The text of the snippet that was loaded or saved last from the menu.
final lastSnippetProvider = Provider<ValueNotifier<String?>>((ref) {
  ref.watch(sessionEpochProvider);
  return ValueNotifier(null);
});

/// Whether the open snippet page has changes that aren't saved.
class UnsavedSnippet {
  bool changed = false;

  /// The question of [mayExitSnippetPage], while it is on screen.
  Future<bool>? question;
}

final unsavedSnippetProvider = Provider((ref) => UnsavedSnippet());

/// The `onExit` of the snippet page: covers Back and the menu. Nothing is
/// asked without changes, or once signed out.
FutureOr<bool> mayExitSnippetPage(BuildContext context, GoRouterState _) {
  final container = ProviderScope.containerOf(context, listen: false);
  final unsaved = container.read(unsavedSnippetProvider);
  if (!unsaved.changed || container.read(authProvider).value is! SignedIn) {
    return true;
  }
  // A second way out while the question is open waits for the same answer.
  return unsaved.question ??= confirm(
    context,
    title: 'Leave without saving?',
    text: 'Your changes to this snippet are lost.',
    action: 'Leave',
  ).whenComplete(() => unsaved.question = null);
}
