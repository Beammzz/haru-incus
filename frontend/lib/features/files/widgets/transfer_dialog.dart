import 'dart:async';

import 'package:dio/dio.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../core/format.dart';
import '../../../core/tokens.dart';
import '../../terminal/providers/screen_awake.dart';
import '../data/hub_files.dart';

/// Runs [transfer] while a dialog shows how far it is. False when it was
/// cancelled there. Throws what it throws.
Future<bool> runTransfer(
  BuildContext context,
  String title,
  Transfer transfer,
) async {
  final error = await showDialog<Object>(
    context: context,
    barrierDismissible: false,
    builder: (_) => _TransferDialog(title, transfer),
  );
  if (error is _Done) return true;
  if (error == null || isCancelled(error)) return false;
  throw error;
}

class _Done {
  const _Done();
}

class _TransferDialog extends ConsumerStatefulWidget {
  const _TransferDialog(this.title, this.transfer);

  final String title;
  final Transfer transfer;

  @override
  ConsumerState<_TransferDialog> createState() => _TransferDialogState();
}

class _TransferDialogState extends ConsumerState<_TransferDialog> {
  final _cancel = CancelToken();
  int _bytes = 0;
  int _total = 0;

  /// Android stops a transfer soon after its screen went off.
  late final _screen = ref.read(screenAwakeProvider);

  @override
  void initState() {
    super.initState();
    _screen.ask(this, on: true);
    unawaited(_run());
  }

  @override
  void dispose() {
    _screen.ask(this, on: false);
    // Gone with the session: nobody waits for it any more.
    if (!_cancel.isCancelled) _cancel.cancel();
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
      }, _cancel);
    } on Object catch (error) {
      result = error;
    }
    if (!mounted) return;
    final route = ModalRoute.of(context)!;
    if (route.isActive) route.navigator!.removeRoute(route, result);
  }

  @override
  Widget build(BuildContext context) => PopScope(
    canPop: false,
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
          onPressed: _cancel.isCancelled
              ? null
              : () => setState(() => _cancel.cancel()),
          child: const Text('Cancel'),
        ),
      ],
    ),
  );
}
