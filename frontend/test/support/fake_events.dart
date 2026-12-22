import 'dart:async';
import 'dart:convert';

import 'package:incusui/core/events.dart';

/// Stands in for the hub's `/api/v1/events` socket. Every connect opens a
/// new fake socket; the test pushes messages into the newest one.
class FakeEvents {
  final _sockets = <StreamController<String>>[];
  final uris = <Uri>[];
  final bearers = <String?>[];

  /// While true, upgrades fail (as when the cookie has expired).
  bool refuse = false;
  int refused = 0;

  int get connects => _sockets.length;

  Future<HubSocket> connect(Uri uri, {String? bearer}) async {
    if (refuse) {
      refused++;
      throw StateError('upgrade refused');
    }
    uris.add(uri);
    bearers.add(bearer);
    final controller = StreamController<String>();
    _sockets.add(controller);
    return HubSocket(controller.stream, send: (_) {}, close: controller.close);
  }

  /// Send one hub message on the open socket.
  void emit(Map<String, Object?> message) {
    _sockets.last.add(jsonEncode(message));
  }

  /// The hub (or the network) closes the socket.
  Future<void> drop() => _sockets.last.close();
}
