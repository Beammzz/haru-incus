import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../core/api.dart';
import '../../../core/app_name.dart';
import '../../../core/session.dart';
import '../../../core/tokens.dart';
import '../providers/auth_controller.dart';

/// Username, password and TOTP code; on Android also the server URL.
class LoginPage extends ConsumerStatefulWidget {
  const LoginPage({super.key});

  @override
  ConsumerState<LoginPage> createState() => _LoginPageState();
}

class _LoginPageState extends ConsumerState<LoginPage> {
  final _server = TextEditingController();
  final _username = TextEditingController();
  final _password = TextEditingController();
  final _totp = TextEditingController();
  bool _busy = false;
  String? _error;

  bool get _asksServer => ref.read(authModeProvider) == AuthMode.bearer;

  @override
  void initState() {
    super.initState();
    _server.text = ref.read(sessionProvider).serverUrl ?? defaultServerUrl;
  }

  @override
  void dispose() {
    _server.dispose();
    _username.dispose();
    _password.dispose();
    _totp.dispose();
    super.dispose();
  }

  Future<void> _submit() async {
    String? server;
    if (_asksServer) {
      server = normaliseServerUrl(_server.text, allowHttp: false);
      if (server == null) {
        final http = _server.text.trim().toLowerCase().startsWith('http:');
        setState(
          () => _error = http
              ? 'Use an https:// address.'
              : 'Enter a URL like $defaultServerUrl.',
        );
        return;
      }
    }
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      await ref
          .read(authProvider.notifier)
          .login(
            serverUrl: server,
            username: _username.text.trim(),
            password: _password.text,
            totp: _totp.text.trim(),
          );
      TextInput.finishAutofillContext();
    } on Object catch (error) {
      if (!mounted) return;
      setState(() => _error = _describe(error));
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  static String _describe(Object error) => switch (errorCode(error)) {
    'bad_credentials' => 'Wrong username, password or code.',
    'rate_limited' => 'Too many attempts. Wait a few minutes and try again.',
    _ => errorMessage(error),
  };

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return Scaffold(
      body: Center(
        child: SingleChildScrollView(
          padding: const EdgeInsets.all(Space.xl),
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: Widths.dialog),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                AppName(size: Sizes.logo, style: theme.textTheme.headlineSmall),
                const SizedBox(height: Space.xs),
                Text(
                  'Sign in to manage your hosts.',
                  style: theme.textTheme.bodyMedium?.copyWith(
                    color: theme.colorScheme.onSurfaceVariant,
                  ),
                ),
                const SizedBox(height: Space.xl),
                if (_asksServer) ...[
                  TextField(
                    controller: _server,
                    decoration: const InputDecoration(labelText: 'Server URL'),
                    keyboardType: TextInputType.url,
                    autocorrect: false,
                    enableSuggestions: false,
                    textInputAction: TextInputAction.next,
                  ),
                  const SizedBox(height: Space.lg),
                ],
                // Keep username and password in their own AutofillGroup (without
                // Server URL or TOTP) so password managers like Bitwarden
                // recognize a standard 2-field login form on web and Android.
                AutofillGroup(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: [
                      TextField(
                        controller: _username,
                        autofocus: true,
                        decoration: const InputDecoration(
                          labelText: 'Username',
                        ),
                        keyboardType: TextInputType.text,
                        autocorrect: false,
                        enableSuggestions: false,
                        autofillHints: const [AutofillHints.username],
                        textInputAction: TextInputAction.next,
                      ),
                      const SizedBox(height: Space.lg),
                      TextField(
                        controller: _password,
                        decoration: const InputDecoration(
                          labelText: 'Password',
                        ),
                        keyboardType: TextInputType.visiblePassword,
                        obscureText: true,
                        autocorrect: false,
                        enableSuggestions: false,
                        autofillHints: const [AutofillHints.password],
                        textInputAction: TextInputAction.next,
                      ),
                    ],
                  ),
                ),
                const SizedBox(height: Space.lg),
                AutofillGroup(
                  onDisposeAction: AutofillContextAction.cancel,
                  child: TextField(
                    controller: _totp,
                    decoration: const InputDecoration(
                      labelText: '6-digit code',
                    ),
                    keyboardType: TextInputType.number,
                    autocorrect: false,
                    enableSuggestions: false,
                    inputFormatters: [
                      FilteringTextInputFormatter.digitsOnly,
                      LengthLimitingTextInputFormatter(6),
                    ],
                    autofillHints: const [AutofillHints.oneTimeCode],
                    onSubmitted: (_) => _busy ? null : _submit(),
                  ),
                ),
                if (_error != null) ...[
                  const SizedBox(height: Space.lg),
                  Text(
                    _error!,
                    style: TextStyle(color: theme.colorScheme.error),
                  ),
                ],
                const SizedBox(height: Space.xl),
                FilledButton(
                  onPressed: _busy ? null : _submit,
                  child: _busy
                      ? const SizedBox.square(
                          dimension: Sizes.iconSmall,
                          child: CircularProgressIndicator(strokeWidth: 2),
                        )
                      : const Text('Sign in'),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}
