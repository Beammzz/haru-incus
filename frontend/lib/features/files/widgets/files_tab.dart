import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart' show FileEntry, FileKind, Folder;
import '../../../core/api.dart';
import '../../../core/confirm.dart';
import '../../../core/confirm_name_dialog.dart';
import '../../../core/format.dart';
import '../../../core/reauth.dart';
import '../../../core/tokens.dart';
import '../../shell_layout/widgets/shell_layout.dart' show isWide;
import '../data/device_files.dart';
import '../data/file_paths.dart';
import '../data/hub_files.dart';
import '../data/text_file.dart';
import '../providers/files_providers.dart';
import 'name_dialog.dart';
import 'transfer_dialog.dart';

/// Android's Back in the Files tab: to the folder above, null when at the top.
VoidCallback? folderUp(BuildContext context, FileOwner owner, String? folder) =>
    switch (parentFolder(cleanFolder(folder))) {
      null => null,
      final up => () => context.go(folderPath(owner, up)),
    };

/// Why the files of a host need a code, for [withFreshCode].
String? codeReason(FileOwner owner, String ownerName) => owner.instance == null
    ? 'The files of $ownerName itself need a new code.'
    : null;

/// The files of an instance or a host, one [folder] at a time.
class FilesTab extends ConsumerWidget {
  const FilesTab({
    super.key,
    required this.owner,
    required this.ownerName,
    required this.folder,
    required this.online,
  });

  final FileOwner owner;
  final String ownerName;
  final String folder;

  /// Whether the host is.
  final bool online;

  FolderKey get _key => (owner: owner, path: folder);

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    if (!online) return const Center(child: Text('The host is offline.'));
    final listing = ref.watch(folderProvider(_key));
    final loaded = listing.hasValue && !listing.hasError;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        _toolbar(context, ref, loaded),
        SizedBox(
          height: 4,
          child: listing.isLoading ? const LinearProgressIndicator() : null,
        ),
        Expanded(
          child: switch (listing) {
            AsyncValue(:final error?) when !listing.isLoading => _failed(
              context,
              ref,
              error,
            ),
            AsyncValue(:final value?) => _list(context, ref, value),
            _ => const SizedBox.shrink(),
          },
        ),
      ],
    );
  }

  Widget _toolbar(BuildContext context, WidgetRef ref, bool loaded) {
    final wide = isWide(context);
    Widget button(String key, String label, IconData icon, VoidCallback onTap) {
      final onPressed = loaded ? onTap : null;
      return wide
          ? TextButton.icon(
              key: ValueKey(key),
              onPressed: onPressed,
              icon: Icon(icon),
              label: Text(label),
            )
          : IconButton(
              key: ValueKey(key),
              tooltip: label,
              onPressed: onPressed,
              icon: Icon(icon),
            );
    }

    return Padding(
      padding: EdgeInsets.fromLTRB(
        wide ? Space.lg : Space.sm,
        Space.sm,
        wide ? Space.lg : Space.xs,
        Space.xs,
      ),
      child: Row(
        children: [
          Expanded(child: _Breadcrumbs(owner, folder)),
          button(
            'upload',
            'Upload',
            Icons.upload_file,
            () => _upload(context, ref),
          ),
          button(
            'new-folder',
            'New folder',
            Icons.create_new_folder_outlined,
            () => _newFolder(context, ref),
          ),
          IconButton(
            key: const ValueKey('refresh-files'),
            tooltip: 'Refresh',
            icon: const Icon(Icons.refresh),
            onPressed: () => ref.invalidate(folderProvider(_key)),
          ),
        ],
      ),
    );
  }

  Widget _failed(BuildContext context, WidgetRef ref, Object error) {
    final needsCode = errorCode(error) == 'reauth_required';
    return Center(
      child: Padding(
        padding: const EdgeInsets.all(Space.xl),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          spacing: Space.md,
          children: [
            Text(
              needsCode
                  ? codeReason(owner, ownerName) ??
                        'These files need a new code.'
                  : errorCode(error) == 'not_found'
                  ? "There's no such folder."
                  : "Couldn't open the folder: ${errorMessage(error)}",
              textAlign: TextAlign.center,
            ),
            OutlinedButton(
              key: const ValueKey('retry-files'),
              onPressed: () => needsCode
                  ? _do(context, ref, () => _reload(ref))
                  : ref.invalidate(folderProvider(_key)),
              child: Text(needsCode ? 'Enter a code' : 'Try again'),
            ),
          ],
        ),
      ),
    );
  }

  Widget _list(BuildContext context, WidgetRef ref, Folder value) {
    final entries = sortedEntries(value.entries);
    if (entries.isEmpty) {
      return const Center(child: Text('This folder is empty.'));
    }
    return ListView.builder(
      key: PageStorageKey('files:$owner:$folder'),
      padding: const EdgeInsets.only(bottom: Space.xl),
      itemCount: entries.length + (value.truncated ? 1 : 0),
      itemBuilder: (context, index) {
        if (index == entries.length) {
          return Padding(
            padding: const EdgeInsets.all(Space.lg),
            child: Text(
              'Only ${entries.length} entries are shown. '
              'A shell can list the rest.',
            ),
          );
        }
        final entry = entries[index];
        return _EntryRow(
          entry,
          onOpen: _opens(entry) ? () => _open(context, ref, entry) : null,
          onDownload: entry.opensFile && entry.nameKnown
              ? () => _download(context, ref, entry)
              : null,
          onRename: entry.nameKnown ? () => _rename(context, ref, entry) : null,
          onDelete: entry.nameKnown ? () => _delete(context, ref, entry) : null,
        );
      },
    );
  }

  static bool _opens(FileEntry entry) =>
      entry.nameKnown && (entry.opensFolder || entry.opensFile);

  Future<void> _reload(WidgetRef ref) =>
      ref.refresh(folderProvider(_key).future);

  /// Runs [body], which may ask for a new code, and says why it failed.
  /// Whether it was done.
  Future<bool> _do(
    BuildContext context,
    WidgetRef ref,
    Future<void> Function() body,
  ) async {
    final messenger = ScaffoldMessenger.of(context);
    try {
      return await withFreshCode(
        context,
        ref,
        body,
        reason: codeReason(owner, ownerName),
      );
    } on Object catch (error) {
      messenger.showSnackBar(SnackBar(content: Text(fileError(error))));
      return false;
    }
  }

  void _say(BuildContext context, String text) =>
      ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(text)));

  Future<void> _open(
    BuildContext context,
    WidgetRef ref,
    FileEntry entry,
  ) async {
    if (entry.opensFolder) {
      return context.go(folderPath(owner, joinPath(folder, entry.name)));
    }
    // The size of a link is its own: the editor finds out.
    if (entry.kind == FileKind.link || entry.size <= maxTextBytes) {
      return context.go(editorPath(owner, folder, entry.name));
    }
    final sure = await confirm(
      context,
      title: 'Download ${entry.name}?',
      text:
          'It has ${formatBytes(entry.size)}. The editor opens files up to '
          '${formatBytes(maxTextBytes)}.',
      action: 'Download',
    );
    if (sure && context.mounted) await _download(context, ref, entry);
  }

  Future<void> _download(
    BuildContext context,
    WidgetRef ref,
    FileEntry entry,
  ) => downloadFile(
    context,
    ref,
    owner: owner,
    ownerName: ownerName,
    folder: folder,
    name: entry.name,
  );

  Future<void> _upload(BuildContext context, WidgetRef ref) async {
    final files = ref.read(hubFilesProvider(owner));
    final device = ref.read(deviceFilesProvider);
    var sent = 0;
    var last = '';
    await _do(context, ref, () async {
      // Also asks for the code before anything is picked.
      await files.list(folder);
    }).then((ready) async {
      if (!ready || !context.mounted) return;
      final List<DeviceFile> picked;
      try {
        picked = await device.pick();
      } on Object catch (error) {
        if (context.mounted) _say(context, fileError(error));
        return;
      }
      if (picked.isEmpty || !context.mounted) return;
      // Read again: the dialog may have been open for long.
      Folder? now;
      if (!await _do(
        context,
        ref,
        () async => now = await files.list(folder),
      )) {
        return;
      }
      final there = {for (final e in now!.entries) e.name: e};
      for (final file in picked) {
        if (!context.mounted) return;
        final old = there[file.name];
        if (nameProblem(file.name) case final problem?) {
          _say(context, '“${file.name}”: $problem');
          continue;
        }
        if (old != null && !old.opensFile) {
          _say(context, '${file.name} is already the name of something else.');
          continue;
        }
        if (old != null) {
          final replace = await confirm(
            context,
            title: 'Replace ${file.name}?',
            text: 'There is already a file with this name here.',
            action: 'Replace',
          );
          if (!replace) continue;
          if (!context.mounted) return;
        }
        var finished = false;
        final done = await _do(context, ref, () async {
          finished = await runTransfer(
            context,
            'Uploading ${file.name}',
            device.upload(
              file,
              files,
              joinPath(folder, file.name),
              overwrite: old != null,
            ),
          );
        });
        // Cancelled or failed: the rest is not sent either.
        if (!done || !finished) break;
        sent++;
        last = file.name;
      }
    });
    if (!context.mounted) return;
    if (sent > 0) {
      _say(context, sent == 1 ? 'Uploaded $last.' : 'Uploaded $sent files.');
    }
    ref.invalidate(folderProvider(_key));
  }

  Future<void> _newFolder(BuildContext context, WidgetRef ref) async {
    final name = await showDialog<String>(
      context: context,
      builder: (_) => const NameDialog(title: 'New folder', action: 'Create'),
    );
    if (name == null || !context.mounted) return;
    await _change(
      context,
      ref,
      (files) => files.createFolder(joinPath(folder, name)),
    );
  }

  Future<void> _rename(
    BuildContext context,
    WidgetRef ref,
    FileEntry entry,
  ) async {
    final name = await showDialog<String>(
      context: context,
      builder: (_) => NameDialog(
        title: 'Rename ${entry.name}',
        action: 'Rename',
        name: entry.name,
      ),
    );
    if (name == null || name == entry.name || !context.mounted) return;
    await _change(
      context,
      ref,
      (files) =>
          files.move(joinPath(folder, entry.name), joinPath(folder, name)),
    );
  }

  Future<void> _delete(
    BuildContext context,
    WidgetRef ref,
    FileEntry entry,
  ) async {
    final path = joinPath(folder, entry.name);
    final isFolder = entry.kind == FileKind.folder;
    final sure = await confirm(
      context,
      title: 'Delete ${entry.name}?',
      text: entry.kind == FileKind.link
          ? 'Only the link is deleted, not what it points to.'
          : "This can't be undone.",
      action: 'Delete',
    );
    if (!sure || !context.mounted) return;
    var full = false;
    await _change(context, ref, (files) async {
      try {
        await files.delete(path);
      } on Object catch (error) {
        if (!isFolder || errorCode(error) != 'not_empty') rethrow;
        full = true;
      }
    });
    if (!full || !context.mounted) return;
    final all = await showDialog<bool>(
      context: context,
      builder: (_) => ConfirmNameDialog(
        name: entry.name,
        action: 'Delete',
        text: const [
          "This folder isn't empty. Everything in it is deleted too, and this "
              "can't be undone.",
        ],
      ),
    );
    if (all != true || !context.mounted) return;
    // A large folder takes minutes.
    final working = ScaffoldMessenger.of(context).showSnackBar(
      SnackBar(
        content: Text('Deleting ${entry.name}…'),
        duration: HubFiles.deleteTimeout,
      ),
    );
    var shown = true;
    working.closed.then((_) => shown = false).ignore();
    await _change(context, ref, (files) async {
      try {
        await files.delete(path, recursive: true);
      } finally {
        if (shown) working.close();
      }
    });
  }

  /// Runs [body] and lists the folder again, also when it failed: then it was
  /// probably not as shown.
  Future<void> _change(
    BuildContext context,
    WidgetRef ref,
    Future<void> Function(HubFiles files) body,
  ) async {
    final files = ref.read(hubFilesProvider(owner));
    await _do(context, ref, () => body(files));
    if (context.mounted) ref.invalidate(folderProvider(_key));
  }
}

/// Downloads a file, to where the browser or the user says.
Future<void> downloadFile(
  BuildContext context,
  WidgetRef ref, {
  required FileOwner owner,
  required String ownerName,
  required String folder,
  required String name,
}) async {
  final messenger = ScaffoldMessenger.of(context);
  final files = ref.read(hubFilesProvider(owner));
  final device = ref.read(deviceFilesProvider);
  try {
    // First what can be refused: a browser's download can't ask for a code.
    final ready = await withFreshCode(context, ref, () async {
      final there = await files.list(folder);
      if (!there.truncated && !there.entries.any((e) => e.name == name)) {
        throw const HubError('not_found', 'It no longer exists.');
      }
    }, reason: codeReason(owner, ownerName));
    if (!ready || !context.mounted) return;
    final transfer = await device.download(files, joinPath(folder, name), name);
    if (transfer == null || !context.mounted) return;
    if (await runTransfer(context, 'Downloading $name', transfer)) {
      messenger.showSnackBar(SnackBar(content: Text('Downloaded $name.')));
    }
  } on Object catch (error) {
    messenger.showSnackBar(SnackBar(content: Text(fileError(error))));
  }
}

class _Breadcrumbs extends StatelessWidget {
  const _Breadcrumbs(this.owner, this.folder);

  final FileOwner owner;
  final String folder;

  @override
  Widget build(BuildContext context) {
    final parts = pathParts(folder);
    Widget crumb(String label, String path, {required bool last}) => TextButton(
      key: ValueKey('crumb:$path'),
      style: TextButton.styleFrom(
        minimumSize: const Size(40, 40),
        padding: const EdgeInsets.symmetric(horizontal: Space.sm),
        foregroundColor: last ? Theme.of(context).colorScheme.onSurface : null,
      ),
      onPressed: last ? () {} : () => context.go(folderPath(owner, path)),
      child: Text(label),
    );
    return LayoutBuilder(
      builder: (context, box) => SingleChildScrollView(
        key: ValueKey(folder),
        scrollDirection: Axis.horizontal,
        // The end is where one is.
        reverse: true,
        child: ConstrainedBox(
          constraints: BoxConstraints(minWidth: box.maxWidth),
          child: Row(
            children: [
              crumb('/', '/', last: parts.isEmpty),
              for (final (i, part) in parts.indexed) ...[
                if (i > 0) const ExcludeSemantics(child: Text('/')),
                crumb(
                  part,
                  '/${parts.take(i + 1).join('/')}',
                  last: i == parts.length - 1,
                ),
              ],
            ],
          ),
        ),
      ),
    );
  }
}

enum _Action {
  download('Download', Icons.download),
  rename('Rename', Icons.drive_file_rename_outline),
  delete('Delete', Icons.delete_outline);

  const _Action(this.label, this.icon);

  final String label;
  final IconData icon;
}

class _EntryRow extends StatelessWidget {
  const _EntryRow(
    this.entry, {
    this.onOpen,
    this.onDownload,
    this.onRename,
    this.onDelete,
  });

  final FileEntry entry;
  final VoidCallback? onOpen;
  final VoidCallback? onDownload;
  final VoidCallback? onRename;
  final VoidCallback? onDelete;

  @override
  Widget build(BuildContext context) {
    final wide = isWide(context);
    final theme = Theme.of(context);
    final muted = TextStyle(color: theme.colorScheme.onSurfaceVariant);
    final size = entry.kind == FileKind.file ? formatBytes(entry.size) : '';
    final date = formatDate(entry.modified);
    final target = entry.target;
    final actions = {
      _Action.download: ?onDownload,
      _Action.rename: ?onRename,
      _Action.delete: ?onDelete,
    };
    return ListTile(
      key: ValueKey('entry:${entry.name}'),
      dense: wide,
      contentPadding: EdgeInsets.only(
        left: wide ? Space.xl : Space.lg,
        right: Space.sm,
      ),
      leading: Icon(
        entry.opensFolder
            ? Icons.folder
            : entry.opensFile
            ? Icons.insert_drive_file_outlined
            : Icons.help_outline,
        color: entry.opensFolder ? theme.colorScheme.primary : null,
        semanticLabel: entry.opensFolder ? 'Folder' : 'File',
      ),
      title: Text.rich(
        TextSpan(
          text: entry.name,
          children: [
            if (target != null) TextSpan(text: '  → $target', style: muted),
          ],
        ),
        maxLines: wide ? 1 : 2,
        overflow: TextOverflow.ellipsis,
      ),
      subtitle: wide
          ? null
          : Text([if (size.isNotEmpty) size, date].join(' · ')),
      trailing: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          if (wide) ...[
            SizedBox(
              width: 100,
              child: Text(size, style: muted, textAlign: TextAlign.end),
            ),
            SizedBox(
              width: 170,
              child: Text(date, style: muted, textAlign: TextAlign.end),
            ),
            const SizedBox(width: Space.sm),
          ],
          PopupMenuButton<_Action>(
            key: ValueKey('menu:${entry.name}'),
            tooltip: 'More for ${entry.name}',
            enabled: actions.isNotEmpty,
            onSelected: (action) => actions[action]!(),
            itemBuilder: (_) => [
              for (final action in actions.keys)
                PopupMenuItem(
                  value: action,
                  child: Row(
                    spacing: Space.md,
                    children: [Icon(action.icon), Text(action.label)],
                  ),
                ),
            ],
          ),
        ],
      ),
      onTap: onOpen,
    );
  }
}
