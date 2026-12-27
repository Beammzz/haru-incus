import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../core/api.dart';
import '../../../core/app_messenger.dart';
import '../../../core/reauth.dart';
import '../../../core/tokens.dart';
import '../../updates/widgets/start_from_dialog.dart' show Problem;
import '../providers/volume_actions.dart';

/// A form whose button starts a job. It stays, with what was typed, until the
/// job has succeeded. Once the hub has taken it, it can be closed; a failure
/// is then said in a snack bar. If the hub wants a fresh code, it asks.
class JobDialog extends ConsumerStatefulWidget {
  const JobDialog({
    super.key,
    required this.title,
    required this.action,
    required this.hostId,
    required this.start,
    required this.children,
    this.ready = true,
    this.ask,
    this.codeReason,
    this.onDone,
    this.onFailed,
    this.savedAnyway,
  });

  final String title;

  /// The button's verb.
  final String action;
  final String hostId;

  /// The request for what is typed; null while the form has errors.
  final VolumeCall? Function() start;

  /// Whether what is typed can be sent; the fields say why not.
  final bool ready;

  /// Asked before the request is sent; false leaves the form as it is.
  final Future<bool> Function()? ask;

  /// Said where a fresh code is asked for.
  final String? codeReason;

  /// The job has succeeded; also after this was closed.
  final VoidCallback? onDone;

  /// The hub refused it or the job failed; also after this was closed.
  final VoidCallback? onFailed;

  /// Whether a failure says that it was done all the same: the form then closes
  /// as after a success, and the failure is said below the pages.
  final bool Function(Object error)? savedAnyway;

  /// The fields; off while the job runs.
  final List<Widget> Function(bool enabled) children;

  @override
  ConsumerState<JobDialog> createState() => _JobDialogState();
}

class _JobDialogState extends ConsumerState<JobDialog> {
  bool _busy = false;

  /// [JobDialog.ask] hasn't answered yet.
  bool _asking = false;

  /// The hub has taken it, and its job runs.
  bool _accepted = false;
  Object? _failure;

  /// Whether to send, as [JobDialog.ask] says. Its failure stays in the form.
  Future<bool> _mayStart() async {
    final ask = widget.ask;
    if (ask == null) return true;
    setState(() {
      _asking = true;
      _failure = null;
    });
    var sure = false;
    Object? failure;
    try {
      sure = await ask();
    } on Object catch (error) {
      failure = error;
    }
    if (!mounted) return false;
    setState(() {
      _asking = false;
      _failure = failure;
    });
    return sure;
  }

  Future<void> _submit() async {
    if (_busy || _asking) return;
    final call = widget.start();
    if (call == null) return;
    if (!await _mayStart() || !mounted) return;
    final actions = ref.read(volumeActionsProvider);
    final say = failureSayer(context);
    final navigator = Navigator.of(context);
    final route = ModalRoute.of(context)!;
    final title = widget.title;
    final onDone = widget.onDone;
    final onFailed = widget.onFailed;
    final savedAnyway = widget.savedAnyway;
    // Not one that is closing: a pop then would take the page with it. With
    // something else on top, only this one goes.
    void close() {
      if (route.isCurrent) {
        navigator.pop();
      } else if (route.isActive) {
        navigator.removeRoute(route);
      }
    }

    setState(() {
      _busy = true;
      _accepted = false;
      _failure = null;
    });
    try {
      final done = await withFreshCode(
        context,
        ref,
        () => actions.run(
          widget.hostId,
          call,
          onAccepted: () {
            if (mounted) setState(() => _accepted = true);
          },
        ),
        reason: widget.codeReason,
      );
      // Without the code nothing was done, and the form stays.
      if (!done) {
        if (mounted) setState(() => _busy = false);
        return;
      }
      close();
      onDone?.call();
    } on Object catch (error) {
      if (savedAnyway?.call(error) ?? false) {
        close();
        say(errorMessage(error));
        onDone?.call();
        return;
      }
      if (mounted && route.isActive) {
        setState(() {
          _busy = false;
          _failure = error;
        });
      } else {
        say('$title: ${errorMessage(error)}');
      }
      onFailed?.call();
    }
  }

  @override
  Widget build(BuildContext context) {
    final closable = !_busy || _accepted;
    return PopScope(
      // Else nobody hears why it didn't start.
      canPop: closable,
      child: AlertDialog(
        title: Text(widget.title),
        // A long name, or the keyboard, else pushes the buttons off a phone.
        scrollable: true,
        content: SizedBox(
          width: Widths.dialog,
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            spacing: Space.md,
            children: [
              ...widget.children(!_busy && !_asking),
              if (_failure case final failure?) Problem(failure),
              if (_busy) const LinearProgressIndicator(),
            ],
          ),
        ),
        actions: [
          TextButton(
            onPressed: closable ? () => Navigator.pop(context) : null,
            child: Text(_busy && _accepted ? 'Close' : 'Cancel'),
          ),
          FilledButton(
            key: const ValueKey('confirm'),
            onPressed: _busy || _asking || !widget.ready ? null : _submit,
            child: Text(widget.action),
          ),
        ],
      ),
    );
  }
}
