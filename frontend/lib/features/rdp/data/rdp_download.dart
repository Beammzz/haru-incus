import 'rdp_download_io.dart'
    if (dart.library.js_interop) 'rdp_download_web.dart'
    as platform;

/// Downloads a `.rdp` file on the web. Android asks where to: false if the user
/// then picks no place.
Future<bool> saveRdpFile(String filename, String content) =>
    platform.saveRdpFile(filename, content);
