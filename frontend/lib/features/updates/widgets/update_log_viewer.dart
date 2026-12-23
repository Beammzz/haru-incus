import 'dart:async';

import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/ansi.dart';
import '../../../core/api.dart';
import '../../../core/events.dart';
import '../data/run_log.dart';
import '../data/update_view.dart';
import 'log_box.dart';

/// The log of the update or rollback [runId] on [hostId]: the stored one, and
/// what comes in while it runs. It is read again after a reconnect and when the
/// run ends, so whatever went wrong in between is right then.
class UpdateLogViewer extends ConsumerStatefulWidget {
  const UpdateLogViewer({
    super.key,
    required this.runId,
    required this.hostId,
    required this.live,
  });

  final String runId;
  final String hostId;

  /// Whether the run goes on.
  final bool live;

  @override
  ConsumerState<UpdateLogViewer> createState() => _UpdateLogViewerState();
}

class _UpdateLogViewerState extends ConsumerState<UpdateLogViewer> {
  /// For how long after a load a chunk may still come in that is part of it.
  static const _settleAfter = Duration(seconds: 1);

  late final StreamSubscription<AppEvent> _events;
  var _log = RunLog();
  Timer? _settle;

  /// The number of the last load: an older one's answer is dropped.
  int _load = 0;
  bool _loading = false;
  Object? _error;

  /// The log without escape sequences, once there is one.
  String? _text;

  /// Whether the log was read after the run ended.
  bool _endRead = false;

  @override
  void initState() {
    super.initState();
    _events = ref.read(appEventsProvider).listen(_onEvent);
    _read();
  }

  @override
  void didUpdateWidget(UpdateLogViewer old) {
    super.didUpdateWidget(old);
    if (old.runId != widget.runId || old.hostId != widget.hostId) {
      _settle?.cancel();
      _log = RunLog();
      _text = null;
      _endRead = false;
      _read();
    } else if (old.live && !widget.live && !_endRead) {
      // Its end was heard of in another way than by its event.
      _endRead = true;
      _read();
    }
  }

  @override
  void dispose() {
    _events.cancel();
    _settle?.cancel();
    super.dispose();
  }

  void _onEvent(AppEvent event) {
    switch (event) {
      case AppEventUpdateLog(:final runId, :final chunk)
          when runId == widget.runId:
        _log.add(chunk);
        setState(_show);
      case AppEventUpdateRun(:final run)
          when run.id == widget.runId && !run.isActive:
        _endRead = true;
        _read();
      case AppEventResync():
        _read();
      default:
        break;
    }
  }

  void _show() {
    final text = _log.text;
    _text = text == null ? null : stripAnsi(text).trimRight();
  }

  Future<void> _read() async {
    final load = ++_load;
    _log.loadStarted();
    setState(() {
      _loading = true;
      _error = null;
    });
    final UpdateRunDetail run;
    try {
      run = await ref.read(apiProvider).updates.getUpdateRun(id: widget.runId);
    } on Object catch (error) {
      if (!mounted || load != _load) return;
      _log.loadFailed();
      setState(() {
        _loading = false;
        _error = error;
      });
      return;
    }
    if (!mounted || load != _load) return;
    _log.loaded(run.log);
    _settle?.cancel();
    _settle = Timer(_settleAfter, _log.settle);
    setState(() {
      _loading = false;
      _show();
    });
  }

  Future<void> _copy(String text) async {
    final messenger = ScaffoldMessenger.of(context);
    await Clipboard.setData(ClipboardData(text: text));
    messenger.showSnackBar(const SnackBar(content: Text('Copied')));
  }

  @override
  Widget build(BuildContext context) {
    final muted = TextStyle(
      color: Theme.of(context).colorScheme.onSurfaceVariant,
    );
    final text = _text;
    final note = switch (_error) {
      final error? => "Couldn't load the log: ${errorMessage(error)}",
      null when text == null => 'Loading the log…',
      null when text!.isEmpty =>
        widget.live ? 'No output yet.' : 'The log is empty.',
      _ => _log.isCut ? 'Only the last 512 KiB.' : 'Log',
    };
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Row(
          children: [
            Expanded(child: Text(note, style: muted)),
            if (_error != null)
              TextButton(
                onPressed: _loading ? null : _read,
                child: const Text('Try again'),
              ),
            IconButton(
              key: const ValueKey('log-copy'),
              tooltip: 'Copy the log',
              icon: const Icon(Icons.copy),
              onPressed: text == null || text.isEmpty
                  ? null
                  : () => _copy(text),
            ),
          ],
        ),
        if (text != null && text.isNotEmpty) LogBox(text),
      ],
    );
  }
}
