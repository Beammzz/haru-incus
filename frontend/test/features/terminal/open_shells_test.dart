import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/core/api.dart';
import 'package:incusui/core/session.dart';
import 'package:incusui/core/unload.dart';
import 'package:incusui/features/auth/providers/auth_controller.dart';
import 'package:incusui/features/terminal/providers/open_shells.dart';

import '../../support/harness.dart';

void main() {
  late ProviderContainer container;
  final asks = <bool>[];

  setUp(() async {
    asks.clear();
    container = ProviderContainer(
      retry: (_, _) => null,
      overrides: [
        authModeProvider.overrideWithValue(AuthMode.cookie),
        webOriginProvider.overrideWithValue(webOrigin),
        dioProvider.overrideWith(
          (ref) => createDio(ref)..interceptors.add(signedInHub()),
        ),
        askBeforeUnloadProvider.overrideWithValue(asks.add),
      ],
    );
    addTearDown(container.dispose);
    container.listen(unloadQuestionProvider, (_, _) {});
    await container.read(authProvider.future);
    expect(asks, isEmpty);
  });

  OpenShells shells() => container.read(openShellsProvider.notifier);

  test('the browser asks from the first shell to the last', () {
    shells().add(console: false);
    expect(asks, [true]);
    shells().add(console: true);
    shells().remove(console: false);
    expect(asks, [true]);
    shells().remove(console: true);
    expect(asks, [true, false]);
    shells().add(console: true);
    expect(asks, [true, false, true]);
  });

  test('signing out ends it, before the shell is gone', () async {
    shells().add(console: false);
    container.read(unauthorizedProvider.notifier).report();
    await pumpEventQueue();
    expect(container.read(authProvider).value, isA<SignedOut>());
    expect(container.read(openShellsProvider), 1);
    expect(asks, [true, false]);
    shells().remove(console: false);
    expect(asks, [true, false]);
  });
}
