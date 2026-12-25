import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/features/terminal/providers/open_shells.dart';
import 'package:incusui/features/terminal/providers/shell_notification.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  late ProviderContainer container;
  final shown = <String?>[];

  setUp(() {
    shown.clear();
    container = ProviderContainer(
      overrides: [showShellNotificationProvider.overrideWithValue(shown.add)],
    );
    addTearDown(container.dispose);
    container.listen(shellNotificationProvider, (_, _) {});
  });

  OpenShells shells() => container.read(openShellsProvider.notifier);

  test('it is there from the first shell to the last', () {
    expect(shown, isEmpty);
    shells().add(console: false, name: 'web1');
    expect(shown, ['Shell open: web1']);
    shells().add(console: true, name: 'web2');
    expect(shown.last, '2 shells open');
    shells().remove(console: false, name: 'web1');
    expect(shown.last, 'Console open: web2');
    shells().remove(console: true, name: 'web2');
    expect(shown, hasLength(4));
    expect(shown.last, isNull);
  });

  test('a screen is called one', () {
    shells().add(console: true, screen: true, name: 'vm');
    expect(shown, ['Screen open: vm']);
    shells().remove(console: true, screen: true, name: 'vm');
    expect(shown.last, isNull);
  });

  test('a host has no instance to name', () {
    shells().add(console: false);
    expect(shown, ['Host shell open']);
  });

  test('coming back to the app shows it again', () {
    final app = TestWidgetsFlutterBinding.instance;
    void go(List<AppLifecycleState> states) =>
        states.forEach(app.handleAppLifecycleStateChanged);
    const away = [
      AppLifecycleState.inactive,
      AppLifecycleState.hidden,
      AppLifecycleState.paused,
    ];
    const back = [
      AppLifecycleState.hidden,
      AppLifecycleState.inactive,
      AppLifecycleState.resumed,
    ];
    go([AppLifecycleState.resumed, ...away, ...back]);
    expect(shown, isEmpty);
    // It opened while the app was away, when Android lets nothing start.
    go(away);
    shells().add(console: false, name: 'web1');
    go(back);
    expect(shown, ['Shell open: web1', 'Shell open: web1']);
  });

  test('the end of the app takes it away', () {
    shells().add(console: false, name: 'web1');
    container.dispose();
    expect(shown, ['Shell open: web1', null]);
  });
}
