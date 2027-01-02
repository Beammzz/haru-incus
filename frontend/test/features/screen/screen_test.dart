import 'dart:ui' as ui;

import 'package:flutter/gestures.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/features/screen/data/scan_codes.dart';
import 'package:incusui/features/screen/data/screen_input.dart';
import 'package:incusui/features/screen/data/screen_messages.dart';
import 'package:incusui/features/screen/data/screen_picture.dart';
import 'package:incusui/router.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_hub.dart';
import '../../support/fake_shells.dart';
import '../../support/harness.dart';

const _db = '/api/v1/hosts/h-a/instances/db1';
const _web = '/api/v1/hosts/h-a/instances/web1';

Finder _key(String value) => find.byKey(ValueKey(value));

List<int> _message(int type, List<int> data) {
  final head = ByteData(4)..setUint32(0, data.length + 1);
  return [...head.buffer.asUint8List(), type, ...data];
}

List<int> _u16(int n) => [n >> 8, n & 0xff];

List<int> _size(int w, int h) => _message(1, [..._u16(w), ..._u16(h)]);

List<int> _piece(int x, int y, int w, int h, List<int> file) =>
    _message(2, [..._u16(x), ..._u16(y), ..._u16(w), ..._u16(h), ...file]);

final _frameEnd = _message(3, []);

/// A PNG of one colour.
Future<Uint8List> _png(int w, int h, Color color) async {
  final recorder = ui.PictureRecorder();
  Canvas(recorder).drawColor(color, BlendMode.src);
  final image = await recorder.endRecording().toImage(w, h);
  final data = await image.toByteData(format: ui.ImageByteFormat.png);
  return data!.buffer.asUint8List();
}

/// The colour of [picture] at a place.
Future<int> _pixel(ScreenPicture picture, int x, int y) async {
  final recorder = ui.PictureRecorder();
  picture.paint(Canvas(recorder));
  final image = await recorder.endRecording().toImage(
    picture.size.width.toInt(),
    picture.size.height.toInt(),
  );
  final data = await image.toByteData();
  return data!.getUint32((y * image.width + x) * 4);
}

/// Opens the screen of the running VM `db1`.
Future<FakeShells> _open(WidgetTester tester, {Size size = wide}) async {
  final vm = instance('h-a', 'alpha', 'db1', kind: 'vm');
  final shells = FakeShells();
  final hub = signedInHub()
    ..reply('GET', _db, FakeReply(200, instanceDetail(vm)))
    ..reply('GET', '/api/v1/instances', FakeReply(200, [vm]));
  await pumpApp(tester, hub: hub, shells: shells, size: size);
  ProviderScope.containerOf(tester.element(find.byType(MaterialApp)))
      .read(routerProvider)
      .go('/hosts/h-a/instances/db1?tab=terminal');
  await tester.pumpAndSettle();
  if (size == narrow) {
    await tester.tap(_key('shell-kind'));
    await tester.pumpAndSettle();
  }
  await tester.tap(find.text('Screen'));
  await tester.pumpAndSettle();
  // The shell that was open is closed for it.
  if (_key('confirm').evaluate().isNotEmpty) {
    await tester.tap(_key('confirm'));
    await tester.pumpAndSettle();
  }
  return shells;
}

/// A screen of 200 × 100 is there.
Future<void> _sized(WidgetTester tester, FakeShell shell) async {
  shell.bytes(_size(200, 100));
  await deliver(tester);
  await tester.pump();
}

Finder get _picture => find.byWidgetPredicate(
  (w) => w is CustomPaint && '${w.painter.runtimeType}' == '_Painter',
);

/// Where (x, y) of the guest is.
Offset _at(WidgetTester tester, int x, int y) {
  final rect = tester.getRect(_picture);
  return rect.topLeft +
      Offset((x + 0.5) * rect.width / 200, (y + 0.5) * rect.height / 100);
}

List<int> _pointer(int x, int y, int buttons) => pointerMessage(x, y, buttons);

void main() {
  test('messages_come_in_pieces_of_any_size', () {
    final bytes = [
      ..._size(1920, 1080),
      ..._message(99, [1, 2]), // from a newer agent
      ..._piece(64, 128, 3, 4, [7, 8, 9]),
      ..._frameEnd,
    ];
    for (final step in [1, 3, 7, bytes.length]) {
      final decoder = ScreenDecoder();
      final all = <ScreenMessage>[
        for (var at = 0; at < bytes.length; at += step)
          ...decoder.add(bytes.skip(at).take(step).toList()),
      ];
      expect(all, hasLength(3), reason: 'in steps of $step');
      final [size as ScreenSize, piece as ScreenPiece, _] = all;
      expect((size.width, size.height), (1920, 1080));
      expect((piece.x, piece.y, piece.width, piece.height), (64, 128, 3, 4));
      expect(piece.file, [7, 8, 9]);
      // Firefox is given all of the buffer to decode.
      expect(piece.file.buffer.lengthInBytes, 3);
    }
    expect(() => ScreenDecoder().add([0, 0, 0, 0, 1]), throwsFormatException);
  });

  testWidgets('a_newer_piece_covers_only_its_cells', (tester) async {
    await tester.runAsync(() async {
      final picture = ScreenPicture()..resize(150, 100);
      Future<ScreenPiece> piece(int x, int y, int w, int h, Color c) async =>
          ScreenPiece(x, y, w, h, await _png(w, h, c));
      await picture.add([
        await piece(0, 0, 150, 100, const Color(0xffff0000)),
        ScreenPiece(0, 0, 64, 64, Uint8List.fromList([1, 2, 3])), // broken
      ]);
      await picture.add([await piece(64, 0, 64, 64, const Color(0xff0000ff))]);
      expect(await _pixel(picture, 0, 0), 0xff0000ff);
      expect(await _pixel(picture, 63, 0), 0xff0000ff);
      expect(await _pixel(picture, 64, 0), 0x0000ffff);
      expect(await _pixel(picture, 127, 63), 0x0000ffff);
      expect(await _pixel(picture, 128, 63), 0xff0000ff);
      expect(await _pixel(picture, 149, 99), 0xff0000ff);
      picture.resize(10, 10);
      expect(await _pixel(picture, 0, 0), 0x000000ff);
      picture.dispose();
    });
  });

  group('input', () {
    late List<List<int>> sent;
    late ScreenInput input;
    setUp(() {
      sent = [];
      input = ScreenInput(sent.add);
    });
    List<int> down(int code) => keyMessage(code, down: true);
    List<int> up(int code) => keyMessage(code, down: false);

    test('text_is_typed_as_on_a_us_keyboard', () {
      expect(input.type('aB?'), true);
      expect(sent, [
        down(0x1e),
        up(0x1e),
        down(Scan.shift),
        down(0x30),
        up(0x30),
        up(Scan.shift),
        down(Scan.shift),
        down(0x35),
        up(0x35),
        up(Scan.shift),
      ]);
      expect(input.type('ไ'), false);
      for (var c = 0x20; c < 0x7f; c++) {
        expect(usKey(String.fromCharCode(c)), isNotNull);
      }
    });

    test('a_held_key_counts_for_the_next', () {
      input
        ..toggle(Scan.ctrl)
        ..type('cd');
      expect(sent.take(4), [
        down(Scan.ctrl),
        down(0x2e),
        up(0x2e),
        up(Scan.ctrl),
      ]);
      expect(input.isHeld(Scan.ctrl), false);
    });

    test('nothing_stays_down', () {
      input
        ..press(0x1e)
        ..toggle(Scan.alt)
        ..pointer(5, 6, 1);
      sent.clear();
      input.releaseAll();
      expect(sent, [up(0x1e), up(Scan.alt), pointerMessage(5, 6, 0)]);
      sent.clear();
      input.releaseAll();
      expect(sent, isEmpty);
    });
  });

  testWidgets('a_container_has_no_screen', (tester) async {
    final web = instance('h-a', 'alpha', 'web1');
    final hub = signedInHub()
      ..reply('GET', _web, FakeReply(200, instanceDetail(web)));
    await pumpApp(tester, hub: hub, shells: FakeShells());
    ProviderScope.containerOf(tester.element(find.byType(MaterialApp)))
        .read(routerProvider)
        .go('/hosts/h-a/instances/web1?tab=terminal');
    await tester.pumpAndSettle();
    expect(find.text('Console'), findsOne);
    expect(find.text('Screen'), findsNothing);
  });

  testWidgets('a_frame_is_shown_and_answered', (tester) async {
    final shells = await _open(tester);
    expect(shells.last.uri.queryParameters['kind'], 'screen');
    final file = await tester.runAsync(
      () => _png(200, 100, const Color(0xff00ff00)),
    );
    shells.last.bytes([
      ..._size(200, 100),
      ..._piece(0, 0, 200, 100, file!),
      ..._frameEnd,
    ]);
    // The picture is decoded outside the test's own time.
    final waited = Stopwatch()..start();
    while (shells.last.frames.isEmpty && waited.elapsed.inSeconds < 10) {
      await tester.runAsync(
        () => Future<void>.delayed(const Duration(milliseconds: 1)),
      );
      await tester.pump(const Duration(milliseconds: 10));
    }
    expect(shells.last.frames, [shownMessage()]);
    expect(tester.getSize(_picture).aspectRatio, closeTo(2, 0.01));
  });

  testWidgets('behind_another_tab_no_frame_is_answered', (tester) async {
    final shells = await _open(tester);
    await _sized(tester, shells.last);
    await tester.tap(find.widgetWithText(Tab, 'Overview'));
    await tester.pumpAndSettle();
    shells.last.bytes(_frameEnd);
    await deliver(tester);
    await tester.pump(const Duration(seconds: 1));
    expect(shells.last.frames, isEmpty);
    await tester.tap(find.widgetWithText(Tab, 'Terminal'));
    await tester.pumpAndSettle();
    expect(shells.last.frames, [shownMessage()]);
    expect(shells.last.closed, false);
  });

  testWidgets('the_mouse_goes_to_the_guest', (tester) async {
    final shells = await _open(tester);
    final shell = shells.last;
    await _sized(tester, shell);
    final mouse = await tester.startGesture(
      _at(tester, 50, 25),
      kind: PointerDeviceKind.mouse,
      buttons: kSecondaryButton,
    );
    await mouse.moveTo(_at(tester, 60, 30));
    await mouse.up();
    expect(shell.frames, [
      _pointer(50, 25, 4),
      _pointer(60, 30, 4),
      _pointer(60, 30, 0),
    ]);
    shell.frames.clear();
    final wheel = TestPointer(9, PointerDeviceKind.mouse)
      ..hover(_at(tester, 60, 30));
    await tester.sendEventToBinding(wheel.scroll(const Offset(0, 50)));
    expect(shell.frames, [wheelMessage(up: false)]);
  });

  testWidgets('keys_go_by_their_place', (tester) async {
    final shells = await _open(tester);
    final shell = shells.last;
    await _sized(tester, shell);
    await tester.sendKeyDownEvent(
      LogicalKeyboardKey.keyA,
      physicalKey: PhysicalKeyboardKey.keyQ,
    );
    await tester.sendKeyUpEvent(
      LogicalKeyboardKey.keyA,
      physicalKey: PhysicalKeyboardKey.keyQ,
    );
    expect(shell.frames, [
      keyMessage(0x10, down: true),
      keyMessage(0x10, down: false),
    ]);
  });

  // Its key-up goes to another app.
  testWidgets('no_key_stays_down_when_the_app_is_left', (tester) async {
    final shells = await _open(tester);
    final shell = shells.last;
    await _sized(tester, shell);
    await tester.sendKeyDownEvent(LogicalKeyboardKey.altLeft);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    addTearDown(
      () => tester.binding.handleAppLifecycleStateChanged(
        AppLifecycleState.resumed,
      ),
    );
    expect(shell.frames, [
      keyMessage(0x38, down: true),
      keyMessage(0x38, down: false),
    ]);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.altLeft);
  });

  testWidgets('touch_clicks_drags_and_scrolls', (tester) async {
    final shells = await _open(tester, size: narrow);
    final shell = shells.last;
    await _sized(tester, shell);
    Offset at(int x, int y) => _at(tester, x, y);

    await tester.tapAt(at(50, 25));
    expect(shell.frames, [
      _pointer(50, 25, 0),
      _pointer(50, 25, 1),
      _pointer(50, 25, 0),
    ]);

    shell.frames.clear();
    await tester.longPressAt(at(20, 20));
    expect(shell.frames, [
      _pointer(20, 20, 0),
      _pointer(20, 20, 4),
      _pointer(20, 20, 0),
    ]);

    shell.frames.clear();
    final drag = await tester.startGesture(at(20, 50));
    await drag.moveTo(at(120, 50));
    await drag.up();
    expect(shell.frames, [
      _pointer(20, 50, 0),
      _pointer(20, 50, 1),
      _pointer(120, 50, 1),
      _pointer(120, 50, 0),
    ]);

    shell.frames.clear();
    final one = await tester.startGesture(at(50, 80), pointer: 11);
    final two = await tester.startGesture(at(90, 80), pointer: 12);
    await one.moveBy(const Offset(0, -50));
    await two.moveBy(const Offset(0, -50));
    await one.up();
    await two.up();
    expect(shell.frames, [wheelMessage(up: false)]);
  });

  testWidgets('a_phones_keyboard_types', (tester) async {
    final shells = await _open(tester, size: narrow);
    final shell = shells.last;
    await _sized(tester, shell);
    await tester.tap(_key('screen-keyboard'));
    await tester.pump();
    await tester.tap(_key('key:Ctrl'));
    await tester.pump();
    Future<void> field(String text) async {
      tester.testTextInput.updateEditingValue(
        TextEditingValue(
          text: text,
          selection: TextSelection.collapsed(offset: text.length ~/ 2),
        ),
      );
      await tester.pump();
    }

    await field('  c  ');
    await field('   ');
    await tester.testTextInput.receiveAction(TextInputAction.done);
    expect(shell.frames, [
      keyMessage(Scan.ctrl, down: true),
      keyMessage(0x2e, down: true),
      keyMessage(0x2e, down: false),
      keyMessage(Scan.ctrl, down: false),
      keyMessage(Scan.backspace, down: true),
      keyMessage(Scan.backspace, down: false),
      keyMessage(Scan.enter, down: true),
      keyMessage(Scan.enter, down: false),
    ]);
  });

  testWidgets('a_busy_screen_can_be_taken_over', (tester) async {
    final shells = await _open(tester);
    await shells.last.error('console_busy', 'it is open elsewhere');
    await tester.pumpAndSettle();
    expect(find.text('it is open elsewhere'), findsOne);
    await tester.tap(_key('screen-take-over'));
    await tester.pumpAndSettle();
    expect(shells.last.uri.queryParameters['force'], 'true');
    await shells.last.drop();
    await tester.pumpAndSettle();
    await tester.tap(_key('screen-connect'));
    await tester.pumpAndSettle();
    expect(shells.last.uri.queryParameters['force'], 'false');
  });
}
