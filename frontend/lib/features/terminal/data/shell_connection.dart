import 'dart:async';
import 'dart:convert';
import 'dart:math';
import 'dart:typed_data';

import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../api/incus_ui_api.dart' show TaskState;
import '../../../core/api.dart';
import '../../../core/hub_socket.dart';
import '../../../core/session.dart';
import '../../tasks/providers/local_tasks_provider.dart';
import '../providers/open_shells.dart';
import 'shell_target.dart';

/// How a shell ended.
class ShellEnd {
  const ShellEnd({this.code, this.error, this.lost = false});

  /// The exit code, if there is one.
  final int? code;

  /// Why the hub or the agent ended it.
  final HubError? error;

  /// The connection went away without a word.
  final bool lost;
}

/// Lets go of a shell that is still opening: see [ShellConnection.open].
class ShellOpening {
  bool _cancelled = false;
  void Function()? _onCancel;

  /// Closes its socket at once, or as soon as there is one. Does nothing to a
  /// shell that is open already.
  void cancel() {
    if (_cancelled) return;
    _cancelled = true;
    _onCancel?.call();
  }
}

/// What a cancelled opening throws. Nothing went wrong: nobody need be told.
class ShellCancelled implements Exception {
  const ShellCancelled();
}

/// One open shell: a socket of its own, gone when either side closes it.
class ShellConnection {
  ShellConnection._(
    this._socket,
    this._size,
    this._onLost, {
    required this._binary,
  }) {
    _messages = _socket.messages.listen(
      _onMessage,
      onDone: _lost,
      onError: (Object _) => _lost(),
      cancelOnError: true,
    );
  }

  /// How long opening may take, from the first byte to the hub's `opened`.
  static const openLimit = Duration(seconds: 20);

  /// The hub takes no larger message.
  static const _maxMessage = 64 * 1024;

  /// Opens [target] at a size of [cols] × [rows]. Throws a [HubError] when it
  /// doesn't get as far as `opened`, or [ShellCancelled] when [opening] was
  /// cancelled before that.
  static Future<ShellConnection> open(
    WidgetRef ref,
    ShellTarget target,
    int cols,
    int rows, {
    ShellOpening? opening,
  }) async {
    bool cancelled() => opening?._cancelled ?? false;
    if (cancelled()) throw const ShellCancelled();
    // All read now: the widget may be gone after the first wait.
    final session = ref.read(sessionProvider);
    final connect = ref.read(hubSocketConnectorProvider);
    final bearer = ref.read(authModeProvider) == AuthMode.bearer
        ? session.token
        : null;
    final auth = ref.read(apiProvider).auth;
    final openShells = ref.read(openShellsProvider.notifier);
    final localTasks = ref.read(localTasksProvider.notifier);
    // Neither a failed upgrade nor a lost socket says whether the session is
    // over. If it is, this call's 401 signs the app out.
    void probe() => auth.getMe().ignore();
    final size = _clamp(cols, rows);

    // Settled by whatever comes first: open, refused, cancelled or too late.
    final result = Completer<ShellConnection>();
    ShellConnection? connection;
    void giveUp(Object why) {
      if (result.isCompleted) return;
      result.completeError(why);
      connection?.close().ignore();
    }

    Future<void> start() async {
      final HubSocket socket;
      try {
        socket = await connect(
          hubSocketUri(session.serverUrl ?? '', target.uri(size.$1, size.$2)),
          bearer: bearer,
        );
      } on Object {
        if (!cancelled()) probe();
        return giveUp(const HubError('unreachable', "Can't reach the server."));
      }
      if (result.isCompleted) return socket.close().ignore();
      final started = connection = ShellConnection._(
        socket,
        size,
        probe,
        binary: target.screen,
      );
      try {
        await started._opened.future;
      } on HubError catch (error) {
        return giveUp(error);
      }
      if (!result.isCompleted) result.complete(started);
    }

    final limit = Timer(
      openLimit,
      () =>
          giveUp(const HubError('timeout', 'The shell took too long to open.')),
    );
    opening?._onCancel = () => giveUp(const ShellCancelled());
    final ShellConnection opened;
    try {
      unawaited(start());
      opened = await result.future;
    } finally {
      limit.cancel();
      opening?._onCancel = null;
    }
    if (cancelled()) {
      // Between the hub's `opened` and here.
      opened.close().ignore();
      throw const ShellCancelled();
    }
    final name = target.name;
    // Closing either ends nothing in the instance.
    final console = target.console || target.screen;
    final screen = target.screen;
    final taskKind = name == null
        ? 'session.host_shell'
        : screen
        ? 'session.screen'
        : target.console
        ? 'session.console'
        : 'session.shell';
    openShells.add(console: console, screen: screen, name: name);
    final taskId = localTasks.start(
      kind: taskKind,
      hostId: target.hostId,
      project: target.project,
      target: name,
      message: 'Connected',
    );
    opened.done.then((end) {
      openShells.remove(console: console, screen: screen, name: name);
      final failed = end.error != null || end.lost;
      final message = end.error != null
          ? end.error!.message
          : end.lost
          ? 'Connection lost'
          : console
          ? 'Closed'
          : end.code == null
          ? 'Ended'
          : 'Ended (code ${end.code})';
      localTasks.finish(
        taskId,
        state: failed ? TaskState.failure : TaskState.success,
        message: message,
      );
    }).ignore();
    return opened;
  }

  final HubSocket _socket;
  final void Function() _onLost;
  late final StreamSubscription<Object?> _messages;

  /// The last size the hub was told.
  (int, int) _size;

  final _opened = Completer<void>();
  final _done = Completer<ShellEnd>();
  final _output = StreamController<String>();

  /// Whether what comes is not text: a screen.
  final bool _binary;
  final _bytes = StreamController<List<int>>();

  /// One for the whole shell: a character can be split over two messages.
  late final ByteConversionSink _decoder = const Utf8Decoder(
    allowMalformed: true,
  ).startChunkedConversion(_output);

  /// What the shell prints. Listen once; it is kept until then.
  Stream<String> get output => _output.stream;

  /// What a screen sends. Listen once; it is kept until then.
  Stream<List<int>> get bytes => _bytes.stream;

  Future<ShellEnd> get done => _done.future;

  void input(String text) {
    final bytes = utf8.encode(text);
    for (var at = 0; at < bytes.length; at += _maxMessage) {
      _send(
        Uint8List.sublistView(bytes, at, min(at + _maxMessage, bytes.length)),
      );
    }
  }

  /// One message to a screen.
  void sendBytes(Uint8List bytes) => _send(bytes);

  void resize(int cols, int rows) {
    final size = _clamp(cols, rows);
    if (size == _size) return;
    _size = size;
    _send(jsonEncode({'type': 'resize', 'cols': size.$1, 'rows': size.$2}));
  }

  /// Ends the shell. What runs in it is stopped.
  Future<void> close() async => _finish(const ShellEnd());

  /// The sizes the hub takes.
  static (int, int) _clamp(int cols, int rows) =>
      (cols.clamp(1, 1000), rows.clamp(1, 1000));

  void _send(Object message) {
    if (!_done.isCompleted) _socket.send(message);
  }

  void _onMessage(Object? message) {
    if (message is List<int>) {
      return _binary ? _bytes.add(message) : _decoder.add(message);
    }
    if (message is! String) return;
    final Object? json;
    try {
      json = jsonDecode(message);
    } on FormatException {
      return;
    }
    switch (json) {
      case {'type': 'opened'}:
        if (!_opened.isCompleted) _opened.complete();
      case {'type': 'exit'}:
        final code = json['code'];
        _finish(ShellEnd(code: code is int ? code : null));
      case {
        'type': 'error',
        'code': final String code,
        'message': final String message,
      }:
        _finish(ShellEnd(error: HubError(code, message)));
      default:
        break; // one this app version does not know
    }
  }

  void _lost() {
    if (_done.isCompleted) return;
    _onLost();
    _finish(const ShellEnd(lost: true));
  }

  void _finish(ShellEnd end) {
    if (_done.isCompleted) return;
    _done.complete(end);
    _messages.cancel().ignore();
    _decoder.close();
    _bytes.close().ignore();
    _socket.close().ignore();
    if (!_opened.isCompleted) {
      _opened.completeError(
        end.error ?? const HubError('connection_lost', connectionLost),
      );
    }
  }
}

/// What a shell whose connection went away says.
const connectionLost = 'Connection lost';
