import 'dart:async';
import 'dart:convert';
import 'dart:math';

import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../api/incus_ui_api.dart';
import 'api.dart';
import 'hub_socket.dart';
import 'session.dart';

export 'hub_socket.dart';

/// Every hub event, decoded. A local `resync` is added after a connect that
/// others failed or were lost before.
final eventBusProvider = Provider<StreamController<AppEvent>>((ref) {
  final bus = StreamController<AppEvent>.broadcast();
  ref.onDispose(bus.close);
  return bus;
});

/// What list providers listen to.
final appEventsProvider = Provider<Stream<AppEvent>>(
  (ref) => ref.watch(eventBusProvider).stream,
);

enum EventsStatus { connecting, connected, reconnecting }

/// The one `/api/v1/events` socket of this app session. Watched by the signed-in
/// layout, so it opens on sign-in and closes when that layout goes away.
class EventsController extends Notifier<EventsStatus> {
  @override
  EventsStatus build() {
    final session = ref.watch(sessionProvider);
    final connection = _Connection(
      connector: ref.watch(hubSocketConnectorProvider),
      uri: eventsUri(session.serverUrl ?? ''),
      bearer: ref.watch(authModeProvider) == AuthMode.bearer
          ? session.token
          : null,
      bus: ref.watch(eventBusProvider),
      onStatus: (status) => state = status,
      // A failing upgrade hides its status (browsers never show it). Ask
      // `me`: if the session expired, its 401 signs the app out.
      probe: () => ref.read(apiProvider).auth.getMe(),
    );
    ref.onDispose(connection.close);
    connection.start();
    return EventsStatus.connecting;
  }
}

final eventsProvider =
    NotifierProvider.autoDispose<EventsController, EventsStatus>(
      EventsController.new,
    );

/// `wss://host/api/v1/events` for `https://host` (`ws` for `http`), with what
/// is in other projects than `default`.
Uri eventsUri(String serverUrl) => hubSocketUri(
  serverUrl,
  Uri(path: '/api/v1/events', query: 'all_projects=true'),
);

/// Backoff before reconnect attempt [attempt] (0-based): 1 s, 2 s, 4 s … 30 s.
Duration backoff(int attempt) =>
    Duration(seconds: min(30, 1 << min(attempt, 5)));

class _Connection {
  _Connection({
    required this.connector,
    required this.uri,
    required this.bearer,
    required this.bus,
    required this.onStatus,
    required this.probe,
  });

  /// Failed connects in a row before [probe] is called (and every so many after).
  static const probeAfter = 3;

  final HubSocketConnector connector;
  final Uri uri;
  final String? bearer;
  final StreamController<AppEvent> bus;
  final void Function(EventsStatus) onStatus;
  final Future<Object?> Function() probe;

  bool _closed = false;
  bool _wasConnected = false;
  int _attempt = 0;
  int _failedConnects = 0;
  Timer? _retry;
  HubSocket? _socket;
  StreamSubscription<Object?>? _messages;

  void start() => scheduleMicrotask(_connect);

  Future<void> _connect() async {
    if (_closed) return;
    final HubSocket socket;
    try {
      socket = await connector(uri, bearer: bearer);
    } on Object {
      if (++_failedConnects % probeAfter == 0) {
        probe().ignore(); // a 401 is handled by the API layer
      }
      _lost();
      return;
    }
    if (_closed) {
      await socket.close();
      return;
    }
    _socket = socket;
    // Also before the first connect: the lists were read while it failed.
    final missedEvents = _wasConnected || _failedConnects > 0;
    _attempt = 0;
    _failedConnects = 0;
    onStatus(EventsStatus.connected);
    // Lists read themselves again.
    if (missedEvents) _add(AppEvent.fromJson(const {'type': 'resync'}));
    _wasConnected = true;
    _messages = socket.messages.listen(
      _onMessage,
      onDone: _lost,
      onError: (Object _) => _lost(),
      cancelOnError: true,
    );
  }

  void _onMessage(Object? message) {
    if (message is! String) return;
    try {
      _add(AppEvent.fromJson(jsonDecode(message)));
    } on Object {
      // A message this app version does not know: skip it.
    }
  }

  void _add(AppEvent event) {
    if (!_closed && !bus.isClosed) bus.add(event);
  }

  void _lost() {
    if (_closed) return;
    _messages?.cancel();
    _messages = null;
    _socket = null;
    onStatus(EventsStatus.reconnecting);
    _retry?.cancel();
    _retry = Timer(backoff(_attempt++), _connect);
  }

  void close() {
    _closed = true;
    _retry?.cancel();
    _messages?.cancel();
    _socket?.close();
  }
}
