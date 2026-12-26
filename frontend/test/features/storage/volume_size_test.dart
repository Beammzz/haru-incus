// Sizes are over 2^31 bytes, where the web's bit shifts are cut to 32 bits:
// also run with `flutter test --platform chrome`. So no shifts here either.
import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_hub.dart';
import '../../support/harness.dart';

const _gib = 1073741824;
const _path = '/api/v1/hosts/h-a/pools/default/volumes/v';

Future<FakeHub> _resize(WidgetTester tester, String kind, int size) async {
  final hub = signedInHub()
    ..reply(
      'GET',
      '/api/v1/hosts/h-a/storage',
      FakeReply(
        200,
        hostStorage(
          pools: [storagePool('default', used: 1, total: 2)],
          volumes: [storedVolume('v', kind: kind, size: size)],
        ),
      ),
    )
    ..reply('PATCH', _path, const FakeReply(202, {'job_id': 'j1'}));
  await pumpApp(tester, hub: hub);
  GoRouter.of(tester.element(find.byType(Scaffold).first)).go('/storage');
  await tester.pumpAndSettle();
  await tester.tap(find.byKey(const ValueKey('more-volume:h-a/default/v')));
  await tester.pumpAndSettle();
  await tester.tap(find.byKey(const ValueKey('resize-volume')));
  await tester.pumpAndSettle();
  return hub;
}

String _typed(WidgetTester tester) => tester
    .widget<EditableText>(
      find.descendant(
        of: find.byKey(const ValueKey('volume-size')),
        matching: find.byType(EditableText),
      ),
    )
    .controller
    .text;

Future<void> _save(WidgetTester tester) async {
  await tester.tap(find.byKey(const ValueKey('confirm')));
  await tester.pump(const Duration(milliseconds: 10));
  await tester.pump(const Duration(seconds: 1));
}

void main() {
  for (final kind in ['filesystem', 'block']) {
    for (final gib in [5, 100]) {
      testWidgets('$gib GiB of a $kind volume is prefilled as that', (
        tester,
      ) async {
        await _resize(tester, kind, gib * _gib);
        expect(_typed(tester), '$gib');
        expect(find.text('GiB'), findsWidgets);
      });
    }

    testWidgets('a $kind volume saved unchanged sends nothing', (tester) async {
      // Not a whole number of MiB, so shown rounded up.
      for (final size in [5 * _gib, 5000000000]) {
        final hub = await _resize(tester, kind, size);
        await _save(tester);
        expect(hub.sent('PATCH', _path), isEmpty, reason: '$size');
        expect(find.byType(AlertDialog), findsNothing, reason: '$size');
        await tester.pumpWidget(const SizedBox.shrink());
      }
    });
  }

  testWidgets('a block volume of 5 GiB grows to 6', (tester) async {
    final hub = await _resize(tester, 'block', 5 * _gib);
    await tester.enterText(find.byKey(const ValueKey('volume-size')), '4');
    await _save(tester);
    expect(
      find.text('A block volume can only grow. It has 5.0 GiB.'),
      findsOne,
    );
    await tester.enterText(find.byKey(const ValueKey('volume-size')), '6');
    await _save(tester);
    expect(hub.sent('PATCH', _path).single.json, {'size_mib': 6144});
  });
}
