import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../core/events.dart';
import 'reconnecting_banner.dart';

/// Below this width: bottom navigation and cards instead of a sidebar and tables.
const wideLayoutMinWidth = 840.0;

bool isWide(BuildContext context) =>
    MediaQuery.sizeOf(context).width >= wideLayoutMinWidth;

class _Destination {
  const _Destination(this.label, this.path, this.icon, this.selectedIcon);

  final String label;
  final String path;
  final IconData icon;
  final IconData selectedIcon;
}

const _destinations = [
  _Destination(
    'Instances',
    '/instances',
    Icons.view_list_outlined,
    Icons.view_list,
  ),
  _Destination('Hosts', '/hosts', Icons.dns_outlined, Icons.dns),
  _Destination(
    'Settings',
    '/settings',
    Icons.settings_outlined,
    Icons.settings,
  ),
];

/// The signed-in frame: sidebar or bottom bar, the reconnecting banner and
/// the page. It also keeps the event socket open.
class ShellLayout extends ConsumerWidget {
  const ShellLayout({super.key, required this.location, required this.child});

  final String location;
  final Widget child;

  int get _selected {
    // An instance's page, /hosts/:h/instances/:n, belongs to Instances.
    if (location.contains('/instances/')) return 0;
    final index = _destinations.indexWhere((d) => location.startsWith(d.path));
    return index < 0 ? 0 : index;
  }

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final events = ref.watch(eventsProvider);
    final body = Column(
      children: [
        if (events == EventsStatus.reconnecting) const ReconnectingBanner(),
        Expanded(child: child),
      ],
    );
    void go(int index) => context.go(_destinations[index].path);

    if (!isWide(context)) {
      return Scaffold(
        body: SafeArea(bottom: false, child: body),
        bottomNavigationBar: NavigationBar(
          selectedIndex: _selected,
          onDestinationSelected: go,
          destinations: [
            for (final d in _destinations)
              NavigationDestination(
                icon: Icon(d.icon),
                selectedIcon: Icon(d.selectedIcon),
                label: d.label,
              ),
          ],
        ),
      );
    }

    final theme = Theme.of(context);
    return Scaffold(
      body: Row(
        children: [
          NavigationRail(
            extended: MediaQuery.sizeOf(context).width >= 1100,
            minExtendedWidth: 200,
            labelType: MediaQuery.sizeOf(context).width >= 1100
                ? NavigationRailLabelType.none
                : NavigationRailLabelType.all,
            selectedIndex: _selected,
            onDestinationSelected: go,
            leading: Padding(
              padding: const EdgeInsets.symmetric(vertical: 12),
              child: Text(
                'incus-ui',
                style: theme.textTheme.titleMedium?.copyWith(
                  fontWeight: FontWeight.w600,
                ),
              ),
            ),
            destinations: [
              for (final d in _destinations)
                NavigationRailDestination(
                  icon: Icon(d.icon),
                  selectedIcon: Icon(d.selectedIcon),
                  label: Text(d.label),
                ),
            ],
          ),
          const VerticalDivider(width: 1),
          Expanded(child: body),
        ],
      ),
    );
  }
}
