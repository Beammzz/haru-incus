import 'package:flutter/foundation.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../core/events.dart';
import '../../../core/tokens.dart';
import '../../updates/providers/updates_provider.dart';
import '../../tasks/widgets/tasks_bar.dart';
import '../data/destinations.dart';
import 'reconnecting_banner.dart';
import 'sidebar.dart';

/// The lowest page that still has the tasks below it.
const _roomForTasks = 480.0;

/// Whether there is a sidebar with tables, or else a bottom bar with cards.
bool isWide(BuildContext context) =>
    MediaQuery.sizeOf(context).width >= Widths.wide;

/// Whether a terminal gets the whole screen: below the width of the wide
/// layout, and on a phone on its side, which may be wider than that but has no
/// height to spare.
bool terminalFillsScreen(BuildContext context) =>
    !isWide(context) ||
    MediaQuery.sizeOf(context).shortestSide < 600 &&
        (defaultTargetPlatform == TargetPlatform.android ||
            defaultTargetPlatform == TargetPlatform.iOS);

/// The signed-in frame: sidebar or bottom bar, the reconnecting banner and
/// the page. It also keeps the event socket open.
class ShellLayout extends ConsumerWidget {
  const ShellLayout({
    super.key,
    required this.location,
    this.project,
    this.terminal = false,
    required this.child,
  });

  final String location;

  /// The project in the URL of an instance's page.
  final String? project;

  /// Whether the page shows a terminal: see [terminalFillsScreen].
  final bool terminal;
  final Widget child;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final reconnecting = ref.watch(eventsProvider) == EventsStatus.reconnecting;
    // The sidebar says so itself.
    final body = Column(
      children: [
        if (reconnecting) const ReconnectingBanner(),
        Expanded(child: child),
      ],
    );
    final updates = ref.watch(updatesAvailableCountProvider);

    if (terminal && terminalFillsScreen(context)) {
      return Scaffold(body: SafeArea(child: body));
    }
    if (isWide(context)) {
      return Scaffold(
        body: SafeArea(
          child: Row(
            children: [
              Sidebar(location: location, project: project),
              const VerticalDivider(width: 1),
              Expanded(
                child: LayoutBuilder(
                  builder: (context, box) => Column(
                    children: [
                      Expanded(child: child),
                      // No room for it on a phone on its side.
                      if (box.maxHeight >= _roomForTasks)
                        const TasksBar(wide: true),
                    ],
                  ),
                ),
              ),
            ],
          ),
        ),
      );
    }

    Widget icon(Destination d, IconData data) =>
        d == Destination.updates && updates > 0
        ? Badge(
            label: Text('$updates', semanticsLabel: '$updates available'),
            child: Icon(data),
          )
        : Icon(data);
    final bar = [
      for (final d in Destination.values)
        if (d.onPhone) d,
    ];
    final here = Destination.of(location);
    return Scaffold(
      body: SafeArea(bottom: false, child: body),
      bottomNavigationBar: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          const TasksBar(wide: false),
          NavigationBar(
            // What the bar lacks is reached from a host's page.
            selectedIndex: bar.indexOf(here.onPhone ? here : Destination.hosts),
            onDestinationSelected: (index) => context.go(bar[index].path),
            destinations: [
              for (final d in bar)
                NavigationDestination(
                  icon: icon(d, d.icon),
                  selectedIcon: icon(d, d.selectedIcon),
                  label: d.label,
                ),
            ],
          ),
        ],
      ),
    );
  }
}
