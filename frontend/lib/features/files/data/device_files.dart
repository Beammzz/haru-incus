import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../core/api.dart';
import 'device_files_io.dart'
    if (dart.library.js_interop) 'device_files_web.dart'
    as platform;
import 'hub_files.dart';

/// A file picked on this device.
abstract interface class DeviceFile {
  String get name;

  /// In bytes.
  int get size;
}

/// This device's own files: the browser's, or Android's documents.
abstract interface class DeviceFiles {
  /// Asks which files to upload. Empty when none was picked.
  Future<List<DeviceFile>> pick();

  /// Sends [file] to [path] of [to].
  Transfer upload(
    DeviceFile file,
    HubFiles to,
    String path, {
    required bool overwrite,
  });

  /// Sends [file] as the body of a `PUT` to [endpoint], a path of the hub,
  /// which may be large and take long.
  Transfer send(DeviceFile file, String endpoint);

  /// Sends [files] joined, in their order, as the body of one `PUT` to
  /// [endpoint], as [send] does one. [onAnswer] gets what the hub answered one
  /// that went through with.
  Transfer sendParts(
    List<DeviceFile> files,
    String endpoint, {
    void Function(Object? answer)? onAnswer,
  });

  /// Saves what a `GET` of [endpoint], a path of the hub, gives as [name],
  /// after asking where if that is for the app to do. Throws if the hub
  /// refuses it before there is anything to wait for. Null when there is
  /// nothing left to wait for: the browser does it, or nowhere was chosen.
  /// [answer] is how long the hub may be silent, where the app reads it.
  Future<Transfer?> save(String endpoint, String name, {Duration? answer});

  /// Saves [path] of [from] as [name], after asking where if that is for the
  /// app to do. Null when there is nothing left to wait for: the browser does
  /// it, or nowhere was chosen.
  Future<Transfer?> download(HubFiles from, String path, String name);
}

final deviceFilesProvider = Provider<DeviceFiles>(
  (ref) => platform.createDeviceFiles(
    ref.watch(dioProvider),
    onUnauthorized: () => ref.read(unauthorizedProvider.notifier).report(),
  ),
);
