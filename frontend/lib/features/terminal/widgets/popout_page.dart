import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart' show Kind;
import '../../../core/events.dart';
import '../../../core/reauth.dart';
import '../../../core/tokens.dart';
import '../../hosts/providers/hosts_provider.dart';
import '../../instances/data/instance_view.dart';
import '../../instances/providers/instance_detail_provider.dart';
import '../../screen/widgets/agent_drive_button.dart';
import '../../screen/widgets/screen_pane.dart';
import '../data/shell_target.dart';
import '../providers/open_shells.dart';
import 'terminal_pane.dart';

enum _PopoutView {
  shell('Shell'),
  console('Console'),
  screen('Screen');

  const _PopoutView(this.label);

  final String label;

  static _PopoutView parse(String? raw) => switch (raw) {
    'console' => _PopoutView.console,
    'screen' => _PopoutView.screen,
    _ => _PopoutView.shell,
  };
}

/// Chromeless full-window terminal or VM screen opened in a Proxmox-style
/// pop-out window.
class InstancePopoutPage extends ConsumerStatefulWidget {
  const InstancePopoutPage({
    super.key,
    required this.instance,
    this.initialView,
  });

  final InstanceRef instance;
  final String? initialView;

  @override
  ConsumerState<InstancePopoutPage> createState() => _InstancePopoutPageState();
}

class _InstancePopoutPageState extends ConsumerState<InstancePopoutPage> {
  late var _view = _PopoutView.parse(widget.initialView);
  var _pane = GlobalKey<TerminalPaneState>();

  bool get _console => _view == _PopoutView.console;

  Future<void> _use(_PopoutView next) async {
    if (next == _view || !await mayLeaveShell(context, ref)) return;
    if (!mounted) return;
    setState(() {
      _view = next;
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

  @override
  Widget build(BuildContext context) {
    // The layout that else keeps the hub's events coming isn't here. Without
    // them no job would end, and the instance would stay as it was first read.
    ref.watch(eventsProvider);
    final detail = ref.watch(instanceDetailProvider(widget.instance)).detail;
    final hostName =
        ref.watch(hostsByIdProvider)[widget.instance.hostId]?.name ??
        widget.instance.hostId;
    final views = [
      _PopoutView.shell,
      _PopoutView.console,
      if (detail?.summary.kind == Kind.vm || _view == _PopoutView.screen)
        _PopoutView.screen,
    ];
    void openConsole() => _use(_PopoutView.console);
    return Scaffold(
      body: SafeArea(
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Material(
              color: Theme.of(context).colorScheme.surfaceContainer,
              child: Padding(
                padding: const EdgeInsets.symmetric(
                  horizontal: Space.lg,
                  vertical: Space.sm,
                ),
                child: Wrap(
                  crossAxisAlignment: WrapCrossAlignment.center,
                  spacing: Space.lg,
                  runSpacing: Space.sm,
                  children: [
                    Text(
                      '${widget.instance.name} ($hostName)',
                      style: Theme.of(context).textTheme.titleSmall,
                    ),
                    SegmentedButton<_PopoutView>(
                      segments: [
                        for (final v in views)
                          ButtonSegment(value: v, label: Text(v.label)),
                      ],
                      selected: {_view},
                      onSelectionChanged: (picked) => _use(picked.single),
                    ),
                    if (_console)
                      Text(
                        'In an OCI container, Ctrl-C stops the app.',
                        style: TextStyle(
                          color: Theme.of(context).colorScheme.onSurfaceVariant,
                        ),
                      ),
                    if (_view == _PopoutView.screen)
                      AgentDriveButton(instance: widget.instance),
                  ],
                ),
              ),
            ),
            const Divider(),
            Expanded(
              child: _view == _PopoutView.screen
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
                            onTap: () => _pane.currentState?.connect(
                              _target(force: true),
                            ),
                          ),
                      ],
                    ),
            ),
          ],
        ),
      ),
    );
  }
}

/// Chromeless full-window host shell opened in a pop-out window.
class HostPopoutPage extends ConsumerWidget {
  const HostPopoutPage({super.key, required this.hostId});

  final String hostId;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final hostName = ref.watch(hostsByIdProvider)[hostId]?.name ?? hostId;
    return Scaffold(
      body: SafeArea(
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Material(
              color: Theme.of(context).colorScheme.surfaceContainer,
              child: Padding(
                padding: const EdgeInsets.symmetric(
                  horizontal: Space.lg,
                  vertical: Space.sm,
                ),
                child: Row(
                  spacing: Space.md,
                  children: [
                    Text(
                      hostName,
                      style: Theme.of(context).textTheme.titleSmall,
                    ),
                    Text(
                      'Host shell',
                      style: TextStyle(
                        color: Theme.of(context).colorScheme.onSurfaceVariant,
                      ),
                    ),
                  ],
                ),
              ),
            ),
            const Divider(),
            Expanded(
              child: TerminalPane(
                target: ShellTarget.host(hostId),
                title: hostName,
                autoStart: true,
                guard: (open) => withFreshCode(
                  context,
                  ref,
                  open,
                  reason: 'A host shell needs a fresh code.',
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }
}
