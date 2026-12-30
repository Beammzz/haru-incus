import 'rdp_download_io.dart'
    if (dart.library.js_interop) 'rdp_download_web.dart'
    as platform;

/// Triggers a `.rdp` file download on web, returning `true`.
/// On non-web platforms, copies the file contents to the clipboard and returns `false`.
Future<bool> saveRdpFile(String filename, String content) =>
    platform.saveRdpFile(filename, content);
