import 'package:web/web.dart' as web;

import 'device_store.dart';

class _BrowserStore implements DeviceStore {
  @override
  Future<String?> read(String key) async =>
      web.window.localStorage.getItem('incus-ui:$key');

  @override
  Future<void> write(String key, String value) async =>
      web.window.localStorage.setItem('incus-ui:$key', value);
}

DeviceStore deviceStore() => _BrowserStore();
