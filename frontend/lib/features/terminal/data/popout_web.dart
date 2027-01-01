import 'package:web/web.dart' as web;

/// Opens [path] in a standalone browser popup window sized for a terminal or
/// VM screen. False if the browser blocked it.
bool openPopoutWindow(String path, String name) {
  final target = Uri.base.resolve(path).toString();
  final window = web.window.open(
    target,
    name,
    'popup,width=1024,height=720,resizable=yes,scrollbars=no',
  );
  return window != null;
}
