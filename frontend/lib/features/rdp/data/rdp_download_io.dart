import 'package:flutter/services.dart';

Future<bool> saveRdpFile(String filename, String content) async {
  await Clipboard.setData(ClipboardData(text: content));
  return false;
}
