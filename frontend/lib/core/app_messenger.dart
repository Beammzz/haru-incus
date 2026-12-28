import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import 'session.dart';

/// The app's snack bars. A failure shows at once and stays until closed, but
/// not past the session, and a later message takes its place: neither would be
/// seen if it waited behind the other.
class AppMessenger extends ScaffoldMessenger {
  const AppMessenger({super.key, required super.child});

  @override
  ScaffoldMessengerState createState() => _AppMessengerState();
}

class _AppMessengerState extends ScaffoldMessengerState {
  ProviderSubscription<int>? _session;

  /// The one that stays, while it is there or waits.
  ScaffoldFeatureController<SnackBar, SnackBarClosedReason>? _kept;

  @override
  void initState() {
    super.initState();
    _session = ProviderScope.containerOf(
      context,
      listen: false,
    ).listen(sessionEpochProvider, (_, _) => _clear());
  }

  @override
  void dispose() {
    _session?.close();
    super.dispose();
  }

  void _clear() {
    clearSnackBars();
    removeCurrentSnackBar();
    _kept = null;
  }

  @override
  ScaffoldFeatureController<SnackBar, SnackBarClosedReason> showSnackBar(
    SnackBar snackBar, {
    AnimationStyle? snackBarAnimationStyle,
  }) {
    final stays = snackBar.persist && snackBar.action == null;
    if (stays || _kept != null) _clear();
    final shown = super.showSnackBar(
      snackBar,
      snackBarAnimationStyle: snackBarAnimationStyle,
    );
    if (stays) {
      _kept = shown;
      shown.closed.whenComplete(() {
        if (identical(_kept, shown)) _kept = null;
      });
    }
    return shown;
  }
}

/// How to say that something started now has failed, also once its widget is
/// gone. The message stays until closed, as the hub's can be long and say that
/// S3 is off. Nothing is said once the session is over: that is not for the
/// next one to read, and how a job ended isn't known then.
void Function(String) failureSayer(BuildContext context) {
  final messenger = ScaffoldMessenger.of(context);
  final container = ProviderScope.containerOf(context, listen: false);
  final epoch = container.read(sessionEpochProvider);
  return (text) {
    if (!messenger.mounted || container.read(sessionEpochProvider) != epoch) {
      return;
    }
    messenger.showSnackBar(
      SnackBar(content: LongMessage(text), showCloseIcon: true, persist: true),
    );
  };
}

/// A message that can have a line for each of many instances: at most a fifth
/// of the screen high, and scrolls.
class LongMessage extends StatelessWidget {
  const LongMessage(this.text, {super.key, this.style});

  final String text;
  final TextStyle? style;

  @override
  Widget build(BuildContext context) => ConstrainedBox(
    constraints: BoxConstraints(
      maxHeight: MediaQuery.sizeOf(context).height / 5,
    ),
    // Not the page's scrolling, which a phone would else give it too.
    child: SingleChildScrollView(
      primary: false,
      child: Text(text, style: style),
    ),
  );
}
