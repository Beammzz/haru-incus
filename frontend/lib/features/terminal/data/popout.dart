import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import 'popout_io.dart'
    if (dart.library.js_interop) 'popout_web.dart'
    as platform;

/// Opens [path] (an app route like `/popout/hosts/h1/instances/web1?view=shell`)
/// in a dedicated browser popup window, Proxmox-style, and gives whether the
/// browser let it. Null off the web.
final openPopoutProvider = Provider<bool Function(String path, String name)?>(
  (_) => platform.openPopoutWindow,
);

/// [open]s the window, and says so if the browser blocked it.
void popOut(
  BuildContext context,
  bool Function(String path, String name) open,
  String path,
  String name,
) {
  if (open(path, name)) return;
  ScaffoldMessenger.of(context).showSnackBar(
    const SnackBar(
      content: Text(
        'The browser blocked the window. Allow pop-ups for this page, then '
        'try again.',
      ),
    ),
  );
}

/// Route path for a pop-out instance shell, console, or VM screen.
String instancePopoutPath({
  required String hostId,
  required String name,
  String? project,
  String view = 'shell',
}) {
  final query = [
    if (project != null) 'project=${Uri.encodeQueryComponent(project)}',
    'view=${Uri.encodeQueryComponent(view)}',
  ];
  return '/popout/hosts/${Uri.encodeComponent(hostId)}'
      '/instances/${Uri.encodeComponent(name)}?${query.join('&')}';
}

/// Route path for a pop-out host shell.
String hostPopoutPath(String hostId) =>
    '/popout/hosts/${Uri.encodeComponent(hostId)}/shell';
