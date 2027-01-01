import 'dart:math' as math;

import 'package:flutter/rendering.dart' show SemanticsRole;
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import 'theme.dart';
import 'tokens.dart';

/// A field that opens a list to pick from. Use it instead of the framework's
/// `DropdownButton`, whose list lies over the field so that the picked item is
/// where it was: here the field stays in sight, and the list opens below it,
/// or above it when there is no room below.
///
/// It shows [value] until the parent gives another one. It is off without
/// [items], or when [onChanged] is null.
class Dropdown<T> extends StatefulWidget {
  const Dropdown({
    super.key,
    required this.value,
    required this.items,
    required this.onChanged,
    this.decoration = const InputDecoration(),
    this.hint,
    this.style,
    this.iconSize = _iconSize,
  });

  static const _iconSize = 24.0;

  final T? value;

  /// A long label is cut in the field and whole in the list, so leave its
  /// `overflow` and `maxLines` alone.
  final List<DropdownMenuItem<T>> items;
  final ValueChanged<T?>? onChanged;
  final InputDecoration decoration;

  /// Shown while none of [items] has [value].
  final Widget? hint;

  /// `titleMedium` if null.
  final TextStyle? style;
  final double iconSize;

  @override
  State<Dropdown<T>> createState() => _DropdownState<T>();
}

class _DropdownState<T> extends State<Dropdown<T>> {
  final _focus = FocusNode(debugLabel: 'Dropdown');
  final _decorator = GlobalKey();
  final _content = GlobalKey();
  _DropdownRoute<T>? _route;
  bool _focused = false;
  bool _hovered = false;

  bool get _on => widget.onChanged != null && widget.items.isNotEmpty;

  TextStyle get _style =>
      widget.style ?? Theme.of(context).textTheme.titleMedium!;

  @override
  void dispose() {
    if (_route case final route? when route.isActive) {
      route.navigator?.removeRoute(route);
    }
    _focus.dispose();
    super.dispose();
  }

  /// The box with the border, without the help or error under it, as seen from
  /// [navigator]. Null once the field is gone.
  Rect? _boxIn(NavigatorState navigator) {
    final field = _decorator.currentContext?.findRenderObject() as RenderBox?;
    final content = _content.currentContext?.findRenderObject() as RenderBox?;
    final all = navigator.context.findRenderObject();
    if (field == null || content == null || all == null) return null;
    // The content is in the middle of the box, whose top is the field's.
    final top = content.localToGlobal(Offset.zero, ancestor: field).dy;
    final height = math.min(field.size.height, 2 * top + content.size.height);
    return MatrixUtils.transformRect(
      field.getTransformTo(all),
      Offset.zero & Size(field.size.width, height),
    );
  }

  Future<void> _open() async {
    if (_route != null) return;
    final navigator = Navigator.of(context);
    final box = _boxIn(navigator);
    if (box == null) return;
    final content = _content.currentContext!.findRenderObject()! as RenderBox;
    final field = _decorator.currentContext!.findRenderObject();
    // So that it comes back here when the list closes.
    _focus.requestFocus();
    final route = _DropdownRoute<T>(
      items: widget.items,
      value: widget.value,
      style: _style,
      box: box,
      inset: content.localToGlobal(Offset.zero, ancestor: field).dx,
      boxNow: () => _boxIn(navigator),
      themes: InheritedTheme.capture(from: context, to: navigator.context),
      barrierLabel: MaterialLocalizations.of(context).modalBarrierDismissLabel,
    );
    setState(() => _route = route);
    final picked = await navigator.push(route);
    if (!mounted) return;
    setState(() => _route = null);
    if (picked != null) widget.onChanged?.call(picked.value);
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final picked = widget.items
        .where((item) => item.value == widget.value)
        .firstOrNull;
    final shown = picked?.child ?? widget.hint;
    final icon = Padding(
      padding: const EdgeInsetsDirectional.only(end: Space.md),
      child: Icon(Icons.arrow_drop_down, size: widget.iconSize),
    );
    return Semantics(
      container: true,
      button: true,
      enabled: _on,
      expanded: _route != null,
      child: FocusableActionDetector(
        enabled: _on,
        focusNode: _focus,
        mouseCursor: _on ? SystemMouseCursors.click : SystemMouseCursors.basic,
        onFocusChange: (focused) => setState(() => _focused = focused),
        onShowHoverHighlight: (hovered) => setState(() => _hovered = hovered),
        actions: {
          ActivateIntent: CallbackAction<ActivateIntent>(
            onInvoke: (_) => _open(),
          ),
          ButtonActivateIntent: CallbackAction<ButtonActivateIntent>(
            onInvoke: (_) => _open(),
          ),
        },
        child: GestureDetector(
          behavior: HitTestBehavior.opaque,
          onTap: _on ? _open : null,
          child: InputDecorator(
            key: _decorator,
            isFocused: _focused,
            isHovering: _hovered,
            isEmpty: shown == null,
            // In the middle of a height that is set.
            expands: widget.decoration.constraints?.hasTightHeight ?? false,
            decoration: widget.decoration.copyWith(
              enabled: _on && widget.decoration.enabled,
              suffixIcon: icon,
              suffixIconColor: _on
                  ? theme.colorScheme.onSurfaceVariant
                  : theme.disabledColor,
              suffixIconConstraints: BoxConstraints(
                minWidth: widget.iconSize + Space.md,
                minHeight: widget.iconSize,
              ),
            ),
            child: ConstrainedBox(
              key: _content,
              constraints: BoxConstraints(minHeight: widget.iconSize),
              child: Align(
                alignment: AlignmentDirectional.centerStart,
                heightFactor: 1,
                child: DefaultTextStyle(
                  style: _style.copyWith(
                    color: !_on
                        ? theme.disabledColor
                        : picked == null
                        ? theme.hintColor
                        : null,
                  ),
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  // Empty, it is still as high as a line.
                  child: shown ?? const Text(''),
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }
}

/// In a box of its own, as what is picked can be null.
class _Picked<T> {
  const _Picked(this.value);

  final T? value;
}

class _DropdownRoute<T> extends PopupRoute<_Picked<T>> {
  _DropdownRoute({
    required this.items,
    required this.value,
    required this.style,
    required this.box,
    required this.inset,
    required this.boxNow,
    required this.themes,
    required this.barrierLabel,
  });

  final List<DropdownMenuItem<T>> items;
  final T? value;
  final TextStyle style;
  final Rect box;

  /// From the side of the field to its text, and so of the rows too.
  final double inset;
  final ValueGetter<Rect?> boxNow;
  final CapturedThemes themes;

  @override
  final String barrierLabel;

  @override
  Color? get barrierColor => null;

  @override
  bool get barrierDismissible => true;

  @override
  Duration get transitionDuration => const Duration(milliseconds: 120);

  @override
  Widget buildPage(
    BuildContext context,
    Animation<double> animation,
    Animation<double> secondaryAnimation,
  ) => themes.wrap(_DropdownList<T>(this));

  @override
  Widget buildTransitions(
    BuildContext context,
    Animation<double> animation,
    Animation<double> secondaryAnimation,
    Widget child,
  ) => FadeTransition(opacity: animation, child: child);
}

class _DropdownList<T> extends StatefulWidget {
  const _DropdownList(this.route);

  final _DropdownRoute<T> route;

  @override
  State<_DropdownList<T>> createState() => _DropdownListState<T>();
}

class _DropdownListState<T> extends State<_DropdownList<T>> {
  final _scroll = ScrollController();
  final _picked = GlobalKey();
  late Rect _box = widget.route.box;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (_picked.currentContext case final row?) {
        Scrollable.ensureVisible(row, alignment: .5);
      }
      _follow();
    });
  }

  @override
  void dispose() {
    _scroll.dispose();
    super.dispose();
  }

  /// Goes where the field goes: a window gets another size, and a phone's
  /// keyboard closes as the list opens. Asks for no frame of its own.
  void _follow() {
    if (!mounted) return;
    final box = widget.route.boxNow();
    if (box != null && box != _box) setState(() => _box = box);
    WidgetsBinding.instance.addPostFrameCallback((_) => _follow());
  }

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final _DropdownRoute(:items, :value, :style, :inset) = widget.route;
    final row = isDense(context) ? Sizes.rowDense : Sizes.row;
    final hasPicked = items.any((item) => item.value == value);

    Widget tile(DropdownMenuItem<T> item, int i) {
      final picked = item.value == value;
      return Semantics(
        key: picked ? _picked : null,
        container: true,
        role: SemanticsRole.menuItemRadio,
        checked: picked,
        inMutuallyExclusiveGroup: true,
        child: InkWell(
          autofocus: picked || (!hasPicked && i == 0),
          onTap: () => Navigator.pop(context, _Picked<T>(item.value)),
          child: Ink(
            decoration: BoxDecoration(
              color: picked ? scheme.surfaceContainerHighest : null,
            ),
            child: ConstrainedBox(
              constraints: BoxConstraints(minHeight: row),
              child: Padding(
                padding: EdgeInsets.symmetric(
                  horizontal: inset,
                  vertical: Space.xs,
                ),
                child: Align(
                  alignment: AlignmentDirectional.centerStart,
                  heightFactor: 1,
                  child: DefaultTextStyle.merge(
                    style: TextStyle(color: picked ? scheme.primary : null),
                    child: item.child,
                  ),
                ),
              ),
            ),
          ),
        ),
      );
    }

    return CustomSingleChildLayout(
      delegate: _BelowOrAbove(
        box: _box,
        // Without the keyboard: it is closing, as the focus is here now.
        edges: MediaQuery.paddingOf(context),
        // With this much below it doesn't go above.
        enough: math.min(items.length, 4) * row + 2 * Space.xs,
      ),
      child: Semantics(
        role: SemanticsRole.menu,
        scopesRoute: true,
        namesRoute: true,
        explicitChildNodes: true,
        label: MaterialLocalizations.of(context).popupMenuLabel,
        child: Material(
          key: const ValueKey('dropdown-menu'),
          color: scheme.surfaceContainer,
          textStyle: style,
          clipBehavior: Clip.antiAlias,
          shape: RoundedRectangleBorder(
            borderRadius: BorderRadius.circular(Corner.md),
            side: BorderSide(color: scheme.outline),
          ),
          child: Shortcuts(
            // On the web the arrows would only scroll.
            shortcuts: const {
              SingleActivator(LogicalKeyboardKey.arrowDown):
                  DirectionalFocusIntent(TraversalDirection.down),
              SingleActivator(LogicalKeyboardKey.arrowUp):
                  DirectionalFocusIntent(TraversalDirection.up),
            },
            child: Scrollbar(
              controller: _scroll,
              child: SingleChildScrollView(
                controller: _scroll,
                padding: const EdgeInsets.symmetric(vertical: Space.xs),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    for (final (i, item) in items.indexed) tile(item, i),
                  ],
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }
}

/// As wide as [box], and below it, unless less than [enough] is free there and
/// there is more above.
class _BelowOrAbove extends SingleChildLayoutDelegate {
  const _BelowOrAbove({
    required this.box,
    required this.edges,
    required this.enough,
  });

  final Rect box;
  final EdgeInsets edges;
  final double enough;

  static const _gap = Space.xs;

  double get _above => box.top - _gap - edges.top - Space.sm;

  double _below(double height) =>
      height - edges.bottom - Space.sm - box.bottom - _gap;

  bool _opensBelow(double height) => _below(height) >= math.min(enough, _above);

  @override
  BoxConstraints getConstraintsForChild(BoxConstraints constraints) {
    final height = constraints.maxHeight;
    final free = _opensBelow(height) ? _below(height) : _above;
    return BoxConstraints(
      minWidth: box.width,
      maxWidth: box.width,
      maxHeight: math.max(0, free),
    );
  }

  @override
  Offset getPositionForChild(Size size, Size childSize) => Offset(
    box.left,
    _opensBelow(size.height)
        ? box.bottom + _gap
        : box.top - _gap - childSize.height,
  );

  @override
  bool shouldRelayout(_BelowOrAbove old) =>
      box != old.box || edges != old.edges || enough != old.enough;
}
