import 'dart:async';

import 'package:dio/dio.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../core/confirm.dart';
import '../../../core/format.dart';
import '../../../core/tokens.dart';
import '../../../core/unload.dart';
import '../../terminal/providers/screen_awake.dart';
import '../data/hub_files.dart';

/// Runs [transfer] while a dialog shows how far it is. False when it was
/// cancelled there. Throws what it throws. With [ask], an upload that takes
/// long: Cancel, Back and closing the browser's page ask first.
Future<bool> runTransfer(
  BuildContext context,
  String title,
  Transfer transfer, {
  bool ask = false,
}) async {
  final error = await showDialog<Object>(
    context: context,
    barrierDismissible: false,
    builder: (_) => _TransferDialog(title, transfer, ask),
  );
  if (error is _Done) return true;
  if (error == null || isCancelled(error)) return false;
  throw error;
}

class _Done {
  const _Done();
}

class _TransferDialog extends ConsumerStatefulWidget {
  const _TransferDialog(this.title, this.transfer, this.ask);

  final String title;
  final Transfer transfer;
  final bool ask;

  @override
  ConsumerState<_TransferDialog> createState() => _TransferDialogState();
}

class _TransferDialogState extends ConsumerState<_TransferDialog> {
  final _cancel = CancelToken();
  int _bytes = 0;
  int _total = 0;

  /// Android stops a transfer soon after its screen went off.
  late final _screen = ref.read(screenAwakeProvider);
  late final _unload = ref.read(askBeforeUploadLostProvider);

  /// The question whether to stop, while it is open.
  Route<Object?>? _question;

  /// What it says: with all of it sent, the other side may keep it anyway.
  final _warning = ValueNotifier('Nothing of it is kept on the host.');

  @override
  void initState() {
    super.initState();
    _screen.ask(this, on: true);
    if (widget.ask) _unload(true);
    unawaited(_run());
  }

  @override
  void dispose() {
    _screen.ask(this, on: false);
    if (widget.ask) _unload(false);
    // Gone with the session: nobody waits for it any more.
    if (!_cancel.isCancelled) _cancel.cancel();
    _warning.dispose();
    super.dispose();
  }

  Future<void> _run() async {
    Object result = const _Done();
    try {
      await widget.transfer((done, total) {
        if (!mounted) return;
        setState(() {
          _bytes = done;
          _total = total;
        });
        if (total > 0 && done >= total) {
          _warning.value =
              'The whole file is sent, so the host may still keep it.';
        }
      }, _cancel);
    } on Object catch (error) {
      result = error;
    }
    if (!mounted) return;
    // Nothing to stop any more.
    if (_question case final question? when question.isActive) {
      question.navigator!.removeRoute(question);
    }
    final route = ModalRoute.of(context)!;
    if (route.isActive) route.navigator!.removeRoute(route, result);
  }

  Future<void> _stop() async {
    if (widget.ask) {
      final sure = await confirm(
        context,
        title: 'Stop the upload?',
        text: _warning.value,
        textNow: _warning,
        action: 'Stop',
        cancel: 'Keep uploading',
        onRoute: (route) => _question = route,
      );
      _question = null;
      if (!sure || !mounted) return;
    }
    setState(() => _cancel.cancel());
  }

  @override
  Widget build(BuildContext context) => PopScope(
    canPop: false,
    onPopInvokedWithResult: (popped, _) {
      if (!popped && widget.ask && !_cancel.isCancelled) _stop();
    },
    child: AlertDialog(
      title: Text(widget.title),
      scrollable: true,
      content: SizedBox(
        width: Widths.dialog,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          spacing: Space.md,
          children: [
            LinearProgressIndicator(
              value: _total > 0 && _bytes < _total ? _bytes / _total : null,
            ),
            Text(
              _total > 0
                  ? '${formatBytes(_bytes)} of ${formatBytes(_total)}'
                  : formatBytes(_bytes),
            ),
          ],
        ),
      ),
      actions: [
        TextButton(
          key: const ValueKey('cancel-transfer'),
          onPressed: _cancel.isCancelled ? null : _stop,
          child: const Text('Cancel'),
        ),
      ],
    ),
  );
}
