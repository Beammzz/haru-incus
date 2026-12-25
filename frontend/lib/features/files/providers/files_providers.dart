import 'package:flutter/foundation.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../api/incus_ui_api.dart' show Folder;
import '../../../core/api.dart';
import '../../../core/session.dart';
import '../data/file_paths.dart';
import '../data/hub_files.dart';
import '../data/text_file.dart';

final hubFilesProvider = Provider.family<HubFiles, FileOwner>(
  (ref, owner) => HubFiles(ref.watch(dioProvider), owner),
);

typedef FolderKey = ({FileOwner owner, String path});

/// What is in a folder, while it is looked at.
final folderProvider = FutureProvider.autoDispose.family<Folder, FolderKey>((
  ref,
  key,
) {
  ref.watch(sessionEpochProvider);
  return ref.watch(hubFilesProvider(key.owner)).list(key.path);
}, retry: (_, _) => null);

/// Whether the open editor has changes that aren't saved.
final unsavedFileProvider = Provider((ref) {
  final unsaved = ValueNotifier(false);
  ref.onDispose(unsaved.dispose);
  return unsaved;
});

typedef FileDraftKey = ({
  String? server,
  String user,
  FileOwner owner,
  String path,
});

/// What was typed when the session ended or another file was opened, for when
/// the file is open again.
typedef FileDraft = ({Uint8List saved, TextFile file, String text});

final fileDraftsProvider = Provider((_) => <FileDraftKey, FileDraft>{});
