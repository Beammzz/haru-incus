import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/session.dart';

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

/// What a snippet page had typed and not saved when the session ended.
typedef SnippetDraft = ({
  int? id,
  String name,
  String text,
  String savedName,
  String savedText,
});

/// Whose page it was, and which: [page] is the id in its route, null for a new
/// one.
typedef DraftKey = ({String? server, String user, int? page});

/// Kept in memory only, and past the session, so it doesn't watch it.
final snippetDraftsProvider = Provider((ref) => <DraftKey, SnippetDraft>{});
