import '../../files/data/device_files_io.dart';

/// Not to the clipboard: the file signs in by itself, and other apps can read
/// what is there.
Future<bool> saveRdpFile(String filename, String content) =>
    saveDocument(filename, content);
