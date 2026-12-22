import 'package:material_ui/material_ui.dart';

import 'shell_layout.dart' show isWide;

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
    tabAlignment: isWide(context) ? TabAlignment.start : TabAlignment.center,
    onTap: widget.onSelect,
    tabs: [for (final label in widget.labels) Tab(text: label)],
  );
}
