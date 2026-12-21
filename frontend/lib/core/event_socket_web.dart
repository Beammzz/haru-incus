import 'package:web_socket_channel/web_socket_channel.dart';

import 'event_socket.dart';

/// Web: the browser sends the session cookie and the page's `Origin` itself.
Future<EventSocket> connectEventSocket(Uri uri, {String? bearer}) async {
  final channel = WebSocketChannel.connect(uri);
  await channel.ready;
  return EventSocket(channel.stream, close: () => channel.sink.close());
}
