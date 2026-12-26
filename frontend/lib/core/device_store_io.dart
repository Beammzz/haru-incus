import 'package:flutter_secure_storage/flutter_secure_storage.dart';

import 'device_store.dart';

/// Android: the app's only storage. Nothing here is secret.
class _AppStore implements DeviceStore {
  static const _storage = FlutterSecureStorage();

  @override
  Future<String?> read(String key) => _storage.read(key: key);

  @override
  Future<void> write(String key, String value) =>
      _storage.write(key: key, value: value);
}

DeviceStore deviceStore() => _AppStore();
