import 'package:web/web.dart' as web;

/// Opens [path] in a standalone browser popup window sized for a terminal or
/// VM screen.
void openPopoutWindow(String path, String name) {
  final target = Uri.base.resolve(path).toString();
  web.window.open(
    target,
    name,
    'popup,width=1024,height=720,resizable=yes,scrollbars=no',
  );
}
