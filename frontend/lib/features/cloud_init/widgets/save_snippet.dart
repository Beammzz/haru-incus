import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/confirm.dart';

const snippetsReadable =
    "Snippets are stored readable on the hub. Don't put passwords in them.";

/// Saves [text] as [name]: as the snippet [id], or as a new one. If the hub
/// says that the name is taken, asks whether to replace that snippet, which
/// then stands in for [id]. Null if not.
Future<Snippet?> saveSnippet(
  BuildContext context,
  CloudInitClient client, {
  int? id,
  required String name,
  required String text,
}) async {
  // Trimmed as the hub does, so that a taken one is found in its list.
  final body = SnippetRequest(name: name.trim(), text: text);
  try {
    return id == null
        ? await client.createSnippet(body: body)
        : await client.updateSnippet(id: id, body: body);
  } on Object catch (error) {
    final code = errorCode(error);
    if (id != null && code == 'not_found') {
      throw const HubError(
        'gone',
        'This snippet was deleted elsewhere. Save again to keep it as a new '
            'one.',
      );
    }
    if (code != 'conflict') rethrow;
    final other = (await client.listSnippets())
        .where((snippet) => snippet.name == body.name)
        .firstOrNull;
    if (other == null || !context.mounted) rethrow;
    final replace = await confirm(
      context,
      title: 'Replace “${other.name}”?',
      text: id == null
          ? 'There is already a snippet with this name. Its text is '
                'overwritten.'
          : 'There is already a snippet with this name. It is overwritten, '
                'and the one you are editing takes its place.',
      action: 'Replace',
    );
    if (!replace) return null;
    final saved = await client.updateSnippet(id: other.id, body: body);
    // Only now: if this fails, both are still there.
    if (id != null) {
      try {
        await client.deleteSnippet(id: id);
      } on Object catch (error) {
        if (errorCode(error) != 'not_found') {
          throw HubError(
            'old_kept',
            "Saved, but the old snippet couldn't be deleted: "
                '${errorMessage(error)}',
          );
        }
      }
    }
    return saved;
  }
}
