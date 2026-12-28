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
  storage(
    'Storage',
    '/storage',
    Icons.storage_outlined,
    Icons.storage,
    onPhone: false,
  ),
  networks(
    'Networks',
    '/networks',
    Icons.lan_outlined,
    Icons.lan,
    onPhone: false,
  ),
  profiles(
    'Profiles',
    '/profiles',
    Icons.tune_outlined,
    Icons.tune,
    onPhone: false,
  ),
  images(
    'Images',
    '/images',
    Icons.album_outlined,
    Icons.album,
    onPhone: false,
  ),
  projects(
    'Projects',
    '/projects',
    Icons.folder_outlined,
    Icons.folder,
    onPhone: false,
  ),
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

  const Destination(
    this.label,
    this.path,
    this.icon,
    this.selectedIcon, {
    this.onPhone = true,
  });

  final String label;
  final String path;
  final IconData icon;
  final IconData selectedIcon;

  /// Whether the bottom bar has it. A host's page leads to the others.
  final bool onPhone;

  /// The one the page at [location] belongs to.
  static Destination of(String location) {
    // An instance's page, /hosts/:h/instances/:n, belongs to Instances.
    // A profile's page, /hosts/:h/profiles/:p, belongs to Profiles: asked
    // first, as one may be named `instances`.
    if (Uri.parse(location).pathSegments case ['hosts', _, 'profiles', ...]) {
      return profiles;
    }
    if (location.contains('/instances/')) return instances;
    return values.firstWhere(
      (d) => location.startsWith(d.path),
      orElse: () => instances,
    );
  }
}
