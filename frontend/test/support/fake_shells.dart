import 'dart:async';
import 'dart:convert';

import 'package:incusui/core/hub_socket.dart';

/// Stands in for the hub's shell sockets: every connect opens a [FakeShell].
class FakeShells {
  final all = <FakeShell>[];

  /// While true, upgrades fail (as when the cookie has expired).
  bool refuse = false;

  /// While false, a socket opens but the hub doesn't say `opened` by itself.
  bool autoOpen = true;

  /// Upgrades wait for this, when it is set.
  Future<void>? gate;

  FakeShell get last => all.last;

  Future<HubSocket> connect(Uri uri, {String? bearer}) async {
    if (gate case final gate?) await gate;
    if (refuse) throw StateError('upgrade refused');
    final shell = FakeShell(uri, bearer);
    all.add(shell);
    if (autoOpen) shell.opened();
    return HubSocket(
      shell._messages.stream,
      send: shell._sent,
      close: () async {
        shell.closed = true;
        await shell.drop();
      },
    );
  }
}

/// The hub's end of one shell socket.
class FakeShell {
  FakeShell(this.uri, this.bearer);

  final Uri uri;
  final String? bearer;
  final _messages = StreamController<Object?>();

  /// Binary messages from the app, in order.
  final frames = <List<int>>[];

  /// `[cols, rows]` of each resize from the app.
  final resizes = <List<Object?>>[];

  /// Whether the app closed it.
  bool closed = false;

  void _sent(Object message) {
    if (message is String) {
      final json = jsonDecode(message) as Map<String, Object?>;
      if (json['type'] != 'resize') throw StateError('unknown: $message');
      resizes.add([json['cols'], json['rows']]);
    } else {
      frames.add(message as List<int>);
    }
  }

  /// All that was typed so far.
  String get typed => utf8.decode([for (final frame in frames) ...frame]);

  void opened() => message({'type': 'opened'});

  void message(Map<String, Object?> json) => _messages.add(jsonEncode(json));

  void bytes(List<int> bytes) => _messages.add(bytes);

  void print(String text) => bytes(utf8.encode(text));

  /// The program ended: the message, then the hub closes.
  Future<void> exit(int? code) {
    message({'type': 'exit', 'code': code});
    return drop();
  }

  Future<void> error(String code, String text) {
    message({'type': 'error', 'code': code, 'message': text});
    return drop();
  }

  /// The hub (or the network) closes the socket.
  Future<void> drop() async => unawaited(_messages.close());
}
