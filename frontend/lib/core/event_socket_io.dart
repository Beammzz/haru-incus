import 'package:web_socket_channel/io.dart';

import 'event_socket.dart';

/// Android (and tests on the VM): a bearer token goes in the upgrade request.
Future<EventSocket> connectEventSocket(Uri uri, {String? bearer}) async {
  final channel = IOWebSocketChannel.connect(
    uri,
    headers: {if (bearer != null) 'Authorization': 'Bearer $bearer'},
  );
  await channel.ready;
  return EventSocket(channel.stream, close: () => channel.sink.close());
}
