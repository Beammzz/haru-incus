import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../api/incus_ui_api.dart';
import 'api.dart';
import 'tokens.dart';

/// Runs [body]. If the hub wants a fresh TOTP code for it, asks for one, with
/// the [reason] if given, and runs [body] once more. False when the code wasn't
/// given: nothing was done.
Future<bool> withFreshCode(
  BuildContext context,
  WidgetRef ref,
  Future<void> Function() body, {
  String? reason,
}) async {
  final auth = ref.read(apiProvider).auth;
  try {
    await body();
    return true;
  } on Object catch (error) {
    // With the page gone, nobody can be asked: the caller hears the refusal.
    if (errorCode(error) != 'reauth_required' || !context.mounted) rethrow;
  }
  if (!context.mounted) return false;
  final fresh = await showDialog<bool>(
    context: context,
    builder: (_) => _CodeDialog(auth, reason),
  );
  if (fresh != true || !context.mounted) return false;
  await body();
  return true;
}

/// Has the session fresh before something that can't answer `reauth_required`,
/// such as a browser's own download: asks for a code unless `getMe` says it is.
/// False when the code wasn't given.
Future<bool> ensureFresh(
  BuildContext context,
  WidgetRef ref, {
  String? reason,
}) async {
  final auth = ref.read(apiProvider).auth;
  if ((await auth.getMe()).fresh) return true;
  if (!context.mounted) return false;
  final fresh = await showDialog<bool>(
    context: context,
    builder: (_) => _CodeDialog(auth, reason),
  );
  return fresh == true;
}

/// Asks for a code until the hub takes one (`true`) or it is closed.
class _CodeDialog extends StatefulWidget {
  const _CodeDialog(this.auth, this.reason);

  final AuthClient auth;
  final String? reason;

  @override
  State<_CodeDialog> createState() => _CodeDialogState();
}

class _CodeDialogState extends State<_CodeDialog> {
  final _code = TextEditingController();
  final _focus = FocusNode();
  bool _busy = false;
  String? _error;

  @override
  void dispose() {
    _code.dispose();
    _focus.dispose();
    super.dispose();
  }

  Future<void> _send() async {
    if (_busy) return;
    if (_code.text.length != 6) {
      setState(() => _error = 'Enter the 6-digit code.');
      return;
    }
    setState(() {
      _busy = true;
      _error = null;
    });
    String? error;
    try {
      await widget.auth.reauth(body: ReauthRequest(totp: _code.text));
    } on Object catch (e) {
      error = switch (errorCode(e)) {
        'bad_credentials' => 'Wrong code. A code works only once.',
        'rate_limited' =>
          'Too many attempts. Wait a few minutes and try again.',
        _ => errorMessage(e),
      };
    }
    // Closed meanwhile: there is nothing left to pop.
    if (!mounted || !ModalRoute.of(context)!.isCurrent) return;
    if (error == null) return Navigator.pop(context, true);
    _code.clear();
    _focus.requestFocus();
    setState(() {
      _busy = false;
      _error = error;
    });
  }

  @override
  Widget build(BuildContext context) => AlertDialog(
    title: const Text('Enter a new code'),
    content: SizedBox(
      width: Widths.dialog,
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (widget.reason case final reason?) ...[
            Text(reason),
            const SizedBox(height: Space.lg),
          ],
          AutofillGroup(
            onDisposeAction: AutofillContextAction.cancel,
            child: TextField(
              key: const ValueKey('code'),
              controller: _code,
              focusNode: _focus,
              autofocus: true,
              decoration: InputDecoration(
                labelText: '6-digit code',
                errorText: _error,
                errorMaxLines: 3,
              ),
              keyboardType: TextInputType.number,
              autocorrect: false,
              enableSuggestions: false,
              inputFormatters: [
                FilteringTextInputFormatter.digitsOnly,
                LengthLimitingTextInputFormatter(6),
              ],
              autofillHints: const [AutofillHints.oneTimeCode],
              onSubmitted: (_) => _send(),
            ),
          ),
        ],
      ),
    ),
    actions: [
      TextButton(
        key: const ValueKey('cancel-code'),
        onPressed: () => Navigator.pop(context, false),
        child: const Text('Cancel'),
      ),
      FilledButton(
        key: const ValueKey('confirm-code'),
        onPressed: _busy ? null : _send,
        child: const Text('Confirm'),
      ),
    ],
  );
}
