import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../core/theme.dart';
import '../../../core/tokens.dart';
import 'shell_layout.dart' show terminalFillsScreen;

/// A tab of a page, implemented by an enum; its name is the `tab` in the URL.
abstract interface class PageTab implements Enum {
  String get label;

  /// Whether it shows a terminal, which can have the whole screen.
  bool get isTerminal;
}

/// The one of [tabs] called [name] in the URL; the first for an unknown one.
T pageTab<T extends PageTab>(List<T> tabs, String? name) =>
    tabs.asNameMap()[name] ?? tabs.first;

/// While [tab] is a terminal with the whole screen, the way back from it: to
/// the page's first tab, at the path [first]. Otherwise null.
VoidCallback? backToFirstTab(
  BuildContext context,
  PageTab tab, {
  required String first,
}) => tab.isTerminal && terminalFillsScreen(context)
    ? () => context.go(first)
    : null;

/// Android's Back on a page with tabs: does [toFirstTab] if there is one (see
/// [backToFirstTab]), else goes to [list], not out of the app.
class PageBack extends StatelessWidget {
  const PageBack({
    super.key,
    required this.toFirstTab,
    required this.list,
    required this.child,
  });

  final VoidCallback? toFirstTab;
  final String list;
  final Widget child;

  @override
  Widget build(BuildContext context) => PopScope(
    canPop: false,
    onPopInvokedWithResult: (popped, _) {
      if (popped) return;
      toFirstTab == null ? context.go(list) : toFirstTab!();
    },
    child: child,
  );
}

/// A page's tab bar. Which one is selected comes from the URL: [onSelect] only
/// asks for another.
class RouteTabs extends StatefulWidget {
  const RouteTabs({
    super.key,
    required this.labels,
    required this.selected,
    required this.onSelect,
  });

  final List<String> labels;
  final int selected;
  final ValueChanged<int> onSelect;

  @override
  State<RouteTabs> createState() => _RouteTabsState();
}

class _RouteTabsState extends State<RouteTabs>
    with SingleTickerProviderStateMixin {
  late final _controller = TabController(
    length: widget.labels.length,
    initialIndex: widget.selected,
    vsync: this,
  );

  @override
  void didUpdateWidget(RouteTabs old) {
    super.didUpdateWidget(old);
    if (_controller.index != widget.selected) {
      _controller.animateTo(widget.selected);
    }
  }

  @override
  void dispose() {
    _controller.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => TabBar(
    controller: _controller,
    isScrollable: true,
    tabAlignment: TabAlignment.start,
    labelPadding: const EdgeInsets.symmetric(horizontal: Space.md),
    padding: EdgeInsets.symmetric(horizontal: pageEdge(context) - Space.md),
    onTap: widget.onSelect,
    tabs: [for (final label in widget.labels) Tab(text: label)],
  );
}
