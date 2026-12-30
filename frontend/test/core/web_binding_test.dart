import 'dart:ui' as ui;

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/core/web_binding.dart';

class _RecordingMessenger extends BinaryMessenger {
  final sent = <(String, String?)>[];

  @override
  Future<ByteData?>? send(String channel, ByteData? message) async {
    String? method;
    if (message != null) {
      try {
        method = const JSONMethodCodec().decodeMethodCall(message).method;
      } on FormatException {
        method = null;
      }
    }
    sent.add((channel, method));
    return const JSONMethodCodec().encodeSuccessEnvelope(const {'ok': true});
  }

  @override
  void setMessageHandler(String channel, MessageHandler? handler) {}

  @Deprecated('test stub')
  @override
  Future<void> handlePlatformMessage(
    String channel,
    ByteData? data,
    ui.PlatformMessageResponseCallback? callback,
  ) async {}
}

void main() {
  test(
    'answers Clipboard.hasStrings without forwarding to the platform',
    () async {
      final inner = _RecordingMessenger();
      final messenger = WebClipboardBinaryMessenger(inner);
      const codec = JSONMethodCodec();

      final reply = await messenger.send(
        SystemChannels.platform.name,
        codec.encodeMethodCall(const MethodCall('Clipboard.hasStrings')),
      );
      expect(codec.decodeEnvelope(reply!), const {'value': true});
      expect(inner.sent, isEmpty);
    },
  );

  test('forwards other platform calls unchanged', () async {
    final inner = _RecordingMessenger();
    final messenger = WebClipboardBinaryMessenger(inner);
    const codec = JSONMethodCodec();

    await messenger.send(
      SystemChannels.platform.name,
      codec.encodeMethodCall(
        const MethodCall('Clipboard.setData', {'text': 'hi'}),
      ),
    );
    await messenger.send(
      SystemChannels.platform.name,
      codec.encodeMethodCall(
        const MethodCall('Clipboard.getData', 'text/plain'),
      ),
    );
    expect(inner.sent, [
      (SystemChannels.platform.name, 'Clipboard.setData'),
      (SystemChannels.platform.name, 'Clipboard.getData'),
    ]);
  });
}
