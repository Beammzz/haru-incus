import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../api/incus_ui_api.dart' show InstanceSummary;
import '../../../terminal/data/shell_target.dart';
import '../../../terminal/providers/open_shells.dart';
import '../../../terminal/widgets/terminal_pane.dart';
import '../../data/instance_view.dart';
import 'detail_placeholder.dart';

/// A shell in the instance, or its console. Opened when first [shown] with the
/// instance running, then kept: also behind other tabs, and with what it said
/// after the instance has stopped.
class TerminalTab extends ConsumerStatefulWidget {
  const TerminalTab({
    super.key,
    required this.instance,
    required this.summary,
    required this.online,
    required this.shown,
    required this.error,
    required this.onRetry,
  });

  final InstanceRef instance;

  /// Null while it isn't known yet, or with [error] can't be.
  final InstanceSummary? summary;

  /// Whether the host is.
  final bool online;

  /// Whether this is the selected tab.
  final bool shown;
  final Object? error;
  final VoidCallback onRetry;

  @override
  ConsumerState<TerminalTab> createState() => _TerminalTabState();
}

class _TerminalTabState extends ConsumerState<TerminalTab> {
  bool _started = false;
  bool _console = false;

  /// A new one for each kind: a console doesn't go on below a shell's output.
  var _pane = GlobalKey<TerminalPaneState>();

  @override
  void initState() {
    super.initState();
    _start();
  }

  @override
  void didUpdateWidget(TerminalTab old) {
    super.didUpdateWidget(old);
    _start();
  }

  void _start() => _started =
      _started ||
      widget.shown && widget.online && (widget.summary?.isRunning ?? false);

  Future<void> _use({required bool console}) async {
    if (console == _console || !await mayLeaveShell(context, ref)) return;
    if (!mounted) return;
    setState(() {
      _console = console;
      _pane = GlobalKey();
    });
  }

  ShellTarget _target({bool force = false}) => ShellTarget.instance(
    widget.instance.hostId,
    widget.instance.name,
    console: _console,
    force: force,
  );

  @override
  Widget build(BuildContext context) {
    if (!_started) return widget.shown ? _why() : const SizedBox.shrink();
    void openConsole() => _use(console: true);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(16, 8, 16, 8),
          child: Wrap(
            crossAxisAlignment: WrapCrossAlignment.center,
            spacing: 16,
            runSpacing: 8,
            children: [
              SegmentedButton<bool>(
                segments: const [
                  ButtonSegment(value: false, label: Text('Shell')),
                  ButtonSegment(value: true, label: Text('Console')),
                ],
                selected: {_console},
                onSelectionChanged: (picked) => _use(console: picked.single),
              ),
              if (_console)
                Text(
                  "This is the instance's own console. In an OCI container, "
                  'Ctrl-C stops the app.',
                  style: TextStyle(
                    color: Theme.of(context).colorScheme.onSurfaceVariant,
                  ),
                ),
            ],
          ),
        ),
        Expanded(
          child: TerminalPane(
            key: _pane,
            target: _target(),
            autoStart: true,
            actions: [
              if (!_console)
                for (final code in const ['agent_unavailable', 'no_shell'])
                  ShellAction(
                    code: code,
                    label: 'Open the console',
                    onTap: openConsole,
                  ),
              if (_console)
                ShellAction(
                  code: 'console_busy',
                  label: 'Take over',
                  // Only now: a later Reconnect takes it from nobody.
                  onTap: () =>
                      _pane.currentState?.connect(_target(force: true)),
                ),
            ],
          ),
        ),
      ],
    );
  }

  /// Why there is no shell yet.
  Widget _why() {
    if (!widget.online) {
      return const Center(child: Text('The host is offline.'));
    }
    if (widget.summary == null) {
      return DetailPlaceholder(
        what: 'Shells',
        online: true,
        error: widget.error,
        onRetry: widget.onRetry,
      );
    }
    return const Center(child: Text('Start the instance to open a shell.'));
  }
}
