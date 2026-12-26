import 'package:flutter/widgets.dart';

/// Whether the app may be on a screen. A browser's window without the focus is
/// `inactive`, and still in sight beside another one.
bool get appIsSeen => switch (WidgetsBinding.instance.lifecycleState) {
  null || AppLifecycleState.resumed || AppLifecycleState.inactive => true,
  _ => false,
};
