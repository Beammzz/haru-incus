import 'package:flutter_riverpod/flutter_riverpod.dart';

import 'hub_socket_io.dart'
    if (dart.library.js_interop) 'hub_socket_web.dart'
    as platform;

/// An open WebSocket of the hub: `/api/v1/events` or a shell.
class HubSocket {
  HubSocket(this.messages, {required this.send, required this.close});

  /// Text messages as `String`, binary ones as `List<int>`.
  final Stream<Object?> messages;

  /// Sends a `String` as text, a `Uint8List` as binary.
  final void Function(Object message) send;
  final Future<void> Function() close;
}

/// Opens a socket. [bearer] is the Android token; the web sends its cookie.
typedef HubSocketConnector = Future<HubSocket> Function(
  Uri uri, {
  String? bearer,
});

final hubSocketConnectorProvider = Provider<HubSocketConnector>(
  (ref) => platform.connectHubSocket,
);

/// Where [endpoint] (a path and maybe a query) is on the hub: `wss://host/…`
/// for `https://host`, `ws` for `http`.
Uri hubSocketUri(String serverUrl, Uri endpoint) {
  final base = Uri.parse(serverUrl);
  return base.replace(
    scheme: base.scheme == 'http' ? 'ws' : 'wss',
    path: endpoint.path,
    query: endpoint.hasQuery ? endpoint.query : null,
  );
}
