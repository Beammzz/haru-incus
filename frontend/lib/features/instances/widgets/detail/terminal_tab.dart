import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../api/incus_ui_api.dart' show InstanceSummary, Kind;
import '../../../../core/theme.dart';
import '../../../../core/tokens.dart';
import '../../../screen/widgets/agent_drive_button.dart';
import '../../../screen/widgets/screen_pane.dart';
import '../../../terminal/data/popout.dart';
import '../../../terminal/data/shell_target.dart';
import '../../../terminal/providers/open_shells.dart';
import '../../../terminal/widgets/terminal_bar.dart';
import '../../../terminal/widgets/terminal_pane.dart';
import '../../data/instance_view.dart';
import 'detail_placeholder.dart';

enum _View {
  shell('Shell'),
  console('Console'),
  screen('Screen');

  const _View(this.label);

  final String label;

  static _View parse(String? raw) => switch (raw) {
    'console' => _View.console,
    'screen' => _View.screen,
    _ => _View.shell,
  };
}

/// A shell in the instance, its console, or the screen of a VM. Opened when first [shown] with the
/// instance running, then kept: also behind other tabs, and with what it said
/// after the instance has stopped.
class TerminalTab extends ConsumerStatefulWidget {
  const TerminalTab({
    super.key,
    required this.instance,
    required this.summary,
    required this.online,
    required this.shown,
    this.onBack,
    this.initialView,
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

  /// Set when the tab has the whole screen: it then has its own bar, with this
  /// as the way back.
  final VoidCallback? onBack;

  /// Initial view (`shell`, `console`, or `screen`).
  final String? initialView;
  final Object? error;
  final VoidCallback onRetry;

  @override
  ConsumerState<TerminalTab> createState() => _TerminalTabState();
}

class _TerminalTabState extends ConsumerState<TerminalTab> {
  bool _started = false;
  late var _view = _View.parse(widget.initialView);

  bool get _console => _view == _View.console;

  /// Only a VM has a screen.
  List<_View> get _views => [
    _View.shell,
    _View.console,
    if (widget.summary?.kind == Kind.vm || _view == _View.screen) _View.screen,
  ];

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

  Future<void> _use(_View view) async {
    if (view == _view || !await mayLeaveShell(context, ref)) return;
    if (!mounted) return;
    setState(() {
      _view = view;
      _pane = GlobalKey();
    });
  }

  ShellTarget _target({bool force = false}) => ShellTarget.instance(
    widget.instance.hostId,
    widget.instance.name,
    project: widget.instance.queryProject,
    console: _console,
    force: force,
  );

  void _popOut(bool Function(String path, String name) open) {
    final path = instancePopoutPath(
      hostId: widget.instance.hostId,
      name: widget.instance.name,
      project: widget.instance.queryProject,
      view: _view.name,
    );
    popOut(context, open, path, 'incus-${widget.instance.key}-${_view.name}');
  }

  @override
  Widget build(BuildContext context) {
    if (!_started && !widget.shown) return const SizedBox.shrink();
    void openConsole() => _use(_View.console);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (widget.onBack case final onBack?)
          _bar(onBack)
        else if (_started)
          _choice(context),
        if (!_started) Expanded(child: _why()),
        if (_started)
          Expanded(
            child: _view == _View.screen
                ? ScreenPane(instance: widget.instance)
                : TerminalPane(
                    key: _pane,
                    target: _target(),
                    title: widget.instance.name,
                    autoStart: true,
                    actions: [
                      if (!_console)
                        for (final code in const [
                          'agent_unavailable',
                          'no_shell',
                        ])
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

  /// The choice between them.
  Widget _choice(BuildContext context) {
    final openPopout = ref.watch(openPopoutProvider);
    return Padding(
      padding: EdgeInsets.symmetric(
        horizontal: pageEdge(context),
        vertical: Space.sm,
      ),
      child: Wrap(
        crossAxisAlignment: WrapCrossAlignment.center,
        spacing: Space.lg,
        runSpacing: Space.sm,
        children: [
          SegmentedButton<_View>(
            segments: [
              for (final view in _views)
                ButtonSegment(value: view, label: Text(view.label)),
            ],
            selected: {_view},
            onSelectionChanged: (picked) => _use(picked.single),
          ),
          if (openPopout != null)
            OutlinedButton.icon(
              key: const ValueKey('pop-out'),
              onPressed: () => _popOut(openPopout),
              icon: const Icon(Icons.open_in_new, size: Sizes.iconSmall),
              label: const Text('Pop out'),
            ),
          if (_console)
            Text(
              "This is the instance's own console. In an OCI container, "
              'Ctrl-C stops the app.',
              style: TextStyle(
                color: Theme.of(context).colorScheme.onSurfaceVariant,
              ),
            ),
          if (_view == _View.screen)
            AgentDriveButton(instance: widget.instance),
        ],
      ),
    );
  }

  /// The same in one slim bar.
  Widget _bar(VoidCallback onBack) => TerminalBar(
    title: widget.instance.name,
    subtitle: !_started
        ? null
        : _console
        ? 'Console. In an OCI container, Ctrl-C stops the app.'
        : _view.label,
    onBack: onBack,
    menu: !_started
        ? null
        : PopupMenuButton<_View>(
            key: const ValueKey('shell-kind'),
            tooltip: 'Shell, console or screen',
            style: TerminalBar.buttonStyle,
            onSelected: _use,
            itemBuilder: (_) => [
              for (final view in _views)
                CheckedPopupMenuItem(
                  value: view,
                  checked: view == _view,
                  child: Text(view.label),
                ),
            ],
          ),
  );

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
