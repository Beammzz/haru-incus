import 'package:web_socket_channel/web_socket_channel.dart';

import 'hub_socket.dart';

/// Web: the browser sends the session cookie and the page's `Origin` itself.
Future<HubSocket> connectHubSocket(Uri uri, {String? bearer}) async {
  final channel = WebSocketChannel.connect(uri);
  await channel.ready;
  return HubSocket(
    channel.stream,
    send: channel.sink.add,
    close: () => channel.sink.close(),
  );
}
