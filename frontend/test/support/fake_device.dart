import 'dart:async';

import 'package:incusui/features/files/data/device_files.dart';
import 'package:incusui/features/files/data/hub_files.dart';

class FakeFile implements DeviceFile {
  const FakeFile(this.name, this.size);

  @override
  final String name;
  @override
  final int size;
}

/// Stands in for the device's file dialogs and transfers.
class FakeDevice implements DeviceFiles {
  /// What the next dialog picks.
  List<DeviceFile> picks = const [];

  /// `path` or, when it may replace one, `path!`.
  final uploads = <String>[];
  final downloads = <String>[];

  /// Where other files went.
  final sends = <String>[];

  /// Fail only after the last byte, instead of halfway.
  bool sentAll = false;

  /// Transfers wait for this, when it is set, and end when cancelled.
  Future<void>? gate;

  /// Once [sentAll] is, the hub's answer waits for this.
  Future<void>? answer;

  /// What the next transfer fails with.
  Object? failure;

  Transfer _transfer(int size) => (onProgress, cancel) async {
    onProgress(size ~/ 2, size);
    Future<void> wait(Future<void>? until) async {
      if (until == null) return;
      await Future.any([until, cancel.whenCancel.then((error) => throw error)]);
    }

    await wait(gate);
    if (sentAll) onProgress(size, size);
    await wait(answer);
    if (failure case final failure?) throw failure;
    onProgress(size, size);
  };

  @override
  Future<List<DeviceFile>> pick() async => picks;

  @override
  Transfer upload(
    DeviceFile file,
    HubFiles to,
    String path, {
    required bool overwrite,
  }) {
    uploads.add(overwrite ? '$path!' : path);
    return _transfer(file.size);
  }

  @override
  Transfer send(DeviceFile file, String endpoint) {
    sends.add(endpoint);
    return _transfer(file.size);
  }

  @override
  Future<Transfer?> download(HubFiles from, String path, String name) async {
    downloads.add('${from.contentEndpoint}?$path as $name');
    return _transfer(10);
  }
}
