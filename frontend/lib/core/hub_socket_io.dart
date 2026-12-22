import 'package:web_socket_channel/io.dart';

import 'hub_socket.dart';

/// Android (and tests on the VM): a bearer token goes in the upgrade request.
Future<HubSocket> connectHubSocket(Uri uri, {String? bearer}) async {
  final channel = IOWebSocketChannel.connect(
    uri,
    headers: {if (bearer != null) 'Authorization': 'Bearer $bearer'},
  );
  await channel.ready;
  return HubSocket(
    channel.stream,
    send: channel.sink.add,
    close: () => channel.sink.close(),
  );
}
