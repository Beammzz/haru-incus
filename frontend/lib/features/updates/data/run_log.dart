import 'dart:convert';

/// The log of a run, put together from the stored log and the `update.log`
/// chunks that come in meanwhile.
///
/// The hub stores a chunk before it sends it, and a chunk doesn't say where in
/// the log it goes. So one that comes in around a load may be in the loaded log
/// already: then the log ends with it, and it isn't added again.
class RunLog {
  /// What the hub keeps of a log, in bytes. Here it counts characters, which
  /// is close enough to keep the memory in bounds.
  static const limit = 512 * 1024;

  String? _history;

  /// Chunks after [_history], the first of which it may contain.
  var _after = <String>[];

  /// Chunks since the load that is running now began.
  List<String>? _sinceLoad;

  /// Whether a chunk that comes in now is surely not in [_history].
  bool _settled = false;

  /// Whether the beginning is missing.
  bool get isCut => _cut;
  bool _cut = false;

  /// Null before the first load.
  String? get text {
    final history = _history;
    if (history == null) return null;
    for (var known = _after.length; known > 0; known--) {
      if (history.endsWith(_after.take(known).join())) {
        return history + _after.skip(known).join();
      }
    }
    return history + _after.join();
  }

  void loadStarted() => _sinceLoad = [];

  void loadFailed() => _sinceLoad = null;

  void loaded(String log) {
    _history = log;
    _after = _sinceLoad ?? [];
    _sinceLoad = null;
    _settled = false;
    // The hub cuts between characters, which have at most 4 bytes.
    _cut = utf8.encode(log).length > limit - 4;
  }

  void add(String chunk) {
    _sinceLoad?.add(chunk);
    if (_history == null) return;
    if (_settled) {
      _history = _tail(_history! + chunk);
    } else {
      _after.add(chunk);
    }
  }

  /// Some time after a load: every chunk that it contained has come in.
  void settle() {
    final text = this.text;
    if (text == null) return;
    _history = _tail(text);
    _after = [];
    _settled = true;
  }

  /// The end of [text], from the start of a line.
  String _tail(String text) {
    if (text.length <= limit) return text;
    _cut = true;
    final start = text.length - limit;
    return text.substring(text.indexOf('\n', start) + 1);
  }
}
