import 'package:incusui/features/shell_layout/widgets/sidebar.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/features/instances/widgets/instance_card.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/harness.dart';

void main() {
  testWidgets('narrow_width_uses_bottom_nav', (tester) async {
    await pumpApp(tester, hub: signedInHub(), size: narrow);

    expect(find.byType(NavigationBar), findsOneWidget);
    expect(find.byType(Sidebar), findsNothing);
    // Cards instead of table rows.
    expect(find.byType(DataTable), findsNothing);
    expect(find.byType(InstanceCard), findsNWidgets(3));

    await tester.tap(
      find.descendant(
        of: find.byType(NavigationBar),
        matching: find.text('Hosts'),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text('Add host'), findsOneWidget);
  });

  testWidgets('wide width uses the sidebar', (tester) async {
    await pumpApp(tester, hub: signedInHub(), size: wide);

    expect(find.byType(Sidebar), findsOneWidget);
    expect(find.byType(NavigationBar), findsNothing);
    expect(find.byType(InstanceCard), findsNothing);
  });

  testWidgets('the breakpoint is 840 px', (tester) async {
    await pumpApp(tester, hub: signedInHub(), size: const Size(839, 900));
    expect(find.byType(NavigationBar), findsOneWidget);
    expect(find.byType(Sidebar), findsNothing);

    tester.view.physicalSize = const Size(840, 900);
    await tester.pumpAndSettle();
    expect(find.byType(Sidebar), findsOneWidget);
    expect(find.byType(NavigationBar), findsNothing);
  });
}
