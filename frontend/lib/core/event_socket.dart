import 'package:flutter_riverpod/flutter_riverpod.dart';

import 'event_socket_io.dart'
    if (dart.library.js_interop) 'event_socket_web.dart'
    as platform;

/// An open `/api/v1/events` socket: its text messages and a way to close it.
class EventSocket {
  EventSocket(this.messages, {required this.close});

  final Stream<Object?> messages;
  final Future<void> Function() close;
}

/// Opens the socket. [bearer] is the Android token; the web sends its cookie.
typedef EventSocketConnector = Future<EventSocket> Function(
  Uri uri, {
  String? bearer,
});

final eventSocketConnectorProvider = Provider<EventSocketConnector>(
  (ref) => platform.connectEventSocket,
);
