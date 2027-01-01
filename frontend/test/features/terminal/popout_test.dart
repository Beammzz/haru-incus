import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/api/incus_ui_api.dart';
import 'package:incusui/core/hub_socket.dart';
import 'package:incusui/core/session.dart';
import 'package:incusui/features/instances/widgets/detail/terminal_tab.dart';
import 'package:incusui/features/terminal/data/popout.dart';
import 'package:incusui/features/terminal/providers/screen_awake.dart';
import 'package:incusui/features/terminal/widgets/popout_page.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/fake_shells.dart';
import '../../support/harness.dart';

void main() {
  test('popout path helpers encode host, instance, project, and view', () {
    expect(
      instancePopoutPath(hostId: 'h-a', name: 'web1', view: 'console'),
      '/popout/hosts/h-a/instances/web1?view=console',
    );
    expect(
      instancePopoutPath(
        hostId: 'h-a',
        name: 'web1',
        project: 'media',
        view: 'screen',
      ),
      '/popout/hosts/h-a/instances/web1?project=media&view=screen',
    );
    expect(hostPopoutPath('h-a'), '/popout/hosts/h-a/shell');
  });

  testWidgets('TerminalTab pop-out button opens the pop-out route', (
    tester,
  ) async {
    final opened = <(String, String)>[];
    var blocked = false;
    final shells = FakeShells();
    final summary = InstanceSummary.fromJson(instance('h-a', 'alpha', 'web1'));
    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          authModeProvider.overrideWithValue(AuthMode.cookie),
          webOriginProvider.overrideWithValue(webOrigin),
          hubSocketConnectorProvider.overrideWithValue(shells.connect),
          keepScreenOnProvider.overrideWithValue((_) async {}),
          openPopoutProvider.overrideWithValue((path, name) {
            opened.add((path, name));
            return !blocked;
          }),
        ],
        child: MaterialApp(
          home: Scaffold(
            body: TerminalTab(
              instance: (hostId: 'h-a', project: 'default', name: 'web1'),
              summary: summary,
              online: true,
              shown: true,
              initialView: 'console',
              error: null,
              onRetry: () {},
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('pop-out')));
    await tester.pump();
    expect(opened, hasLength(1));
    expect(opened.single.$1, '/popout/hosts/h-a/instances/web1?view=console');
    expect(find.byType(SnackBar), findsNothing);
    blocked = true;
    await tester.tap(find.byKey(const ValueKey('pop-out')));
    await tester.pump();
    expect(find.textContaining('blocked the window'), findsOneWidget);
    await shells.last.exit(0);
    await tester.pumpAndSettle();
  });

  testWidgets('HostPopoutPage renders chromeless host shell', (tester) async {
    final shells = FakeShells();
    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          authModeProvider.overrideWithValue(AuthMode.cookie),
          webOriginProvider.overrideWithValue(webOrigin),
          hubSocketConnectorProvider.overrideWithValue(shells.connect),
          keepScreenOnProvider.overrideWithValue((_) async {}),
        ],
        child: const MaterialApp(home: HostPopoutPage(hostId: 'h-a')),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text('Host shell'), findsOneWidget);
    await shells.last.exit(0);
    await tester.pumpAndSettle();
  });
}
