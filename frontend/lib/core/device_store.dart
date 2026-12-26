import 'dart:async';

import 'package:flutter_riverpod/flutter_riverpod.dart';

import 'device_store_io.dart'
    if (dart.library.js_interop) 'device_store_web.dart'
    as platform;

/// Small choices about how the app looks, kept on this device only. Never for
/// secrets. Reading and writing may fail (a browser can forbid it): the choice
/// then lasts until the app is closed.
abstract interface class DeviceStore {
  Future<String?> read(String key);
  Future<void> write(String key, String value);
}

/// Keeps everything in memory (tests).
class MemoryDeviceStore implements DeviceStore {
  MemoryDeviceStore([Map<String, String>? values]) : values = values ?? {};

  final Map<String, String> values;

  @override
  Future<String?> read(String key) async => values[key];

  @override
  Future<void> write(String key, String value) async => values[key] = value;
}

final deviceStoreProvider = Provider<DeviceStore>(
  (ref) => platform.deviceStore(),
);

/// Whether a part of the frame is open, by its name. All are at first.
class OpenParts extends Notifier<bool> {
  OpenParts(this.part);

  final String part;

  String get _key => 'open:$part';

  bool _chosen = false;

  @override
  bool build() {
    unawaited(_load());
    return true;
  }

  Future<void> _load() async {
    try {
      final value = await ref.read(deviceStoreProvider).read(_key);
      if (ref.mounted && !_chosen && value == 'no') state = false;
    } on Object {
      // As if nothing was chosen yet.
    }
  }

  void toggle() {
    _chosen = true;
    state = !state;
    ref.read(deviceStoreProvider).write(_key, state ? 'yes' : 'no').ignore();
  }
}

final openPartProvider = NotifierProvider.family<OpenParts, bool, String>(
  OpenParts.new,
);
