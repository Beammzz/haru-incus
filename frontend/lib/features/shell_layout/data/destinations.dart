import 'package:material_ui/material_ui.dart';

/// The app's main pages, as in the sidebar and the bottom bar.
enum Destination {
  instances(
    'Instances',
    '/instances',
    Icons.view_list_outlined,
    Icons.view_list,
  ),
  hosts('Hosts', '/hosts', Icons.dns_outlined, Icons.dns),
  dashboard(
    'Dashboard',
    '/dashboard',
    Icons.space_dashboard_outlined,
    Icons.space_dashboard,
  ),
  updates(
    'Updates',
    '/updates',
    Icons.system_update_alt_outlined,
    Icons.system_update_alt,
  ),
  settings('Settings', '/settings', Icons.settings_outlined, Icons.settings);

  const Destination(this.label, this.path, this.icon, this.selectedIcon);

  final String label;
  final String path;
  final IconData icon;
  final IconData selectedIcon;

  /// The one the page at [location] belongs to.
  static Destination of(String location) {
    // An instance's page, /hosts/:h/instances/:n, belongs to Instances.
    if (location.contains('/instances/')) return instances;
    return values.firstWhere(
      (d) => location.startsWith(d.path),
      orElse: () => instances,
    );
  }
}
