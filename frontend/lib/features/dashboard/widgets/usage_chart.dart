import 'package:flutter/foundation.dart';
import 'package:material_ui/material_ui.dart';

import '../data/measure.dart';

/// One host's graph. A gap in its data is a gap in the line. Pointing at it,
/// dragging over it or tapping it puts the place in [at], which every graph on
/// the page shares.
class UsageChart extends StatelessWidget {
  const UsageChart({
    super.key,
    required this.graph,
    required this.top,
    required this.peaks,
    required this.at,
    required this.label,
  });

  final Graph graph;

  /// The value at the top edge.
  final double top;

  /// Whether the pale area reaches up to the highest values.
  final bool peaks;
  final ValueNotifier<int?> at;

  /// For screen readers.
  final String label;

  static const height = 56.0;

  void _point(BuildContext context, Offset local) {
    final last = graph.line.length - 1;
    final width = context.size?.width ?? 0;
    if (last < 1 || width <= 0) return;
    at.value = (local.dx / width * last).round().clamp(0, last);
  }

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return Semantics(
      label: label,
      image: true,
      child: Builder(
        builder: (context) => MouseRegion(
          onHover: (e) => _point(context, e.localPosition),
          onExit: (_) => at.value = null,
          child: GestureDetector(
            behavior: HitTestBehavior.opaque,
            excludeFromSemantics: true,
            onTapUp: (e) => at.value == null || e.kind == .mouse
                ? _point(context, e.localPosition)
                : at.value = null,
            onHorizontalDragStart: (e) => _point(context, e.localPosition),
            onHorizontalDragUpdate: (e) => _point(context, e.localPosition),
            onHorizontalDragEnd: (_) => at.value = null,
            onHorizontalDragCancel: () => at.value = null,
            child: CustomPaint(
              size: const Size(double.infinity, height),
              painter: _ChartPainter(
                graph: graph,
                top: top,
                peaks: peaks,
                at: at,
                line: scheme.primary,
                grid: scheme.outlineVariant,
                cross: scheme.onSurfaceVariant,
                surface: scheme.surfaceContainer,
              ),
            ),
          ),
        ),
      ),
    );
  }
}

class _ChartPainter extends CustomPainter {
  _ChartPainter({
    required this.graph,
    required this.top,
    required this.peaks,
    required this.at,
    required this.line,
    required this.grid,
    required this.cross,
    required this.surface,
  }) : super(repaint: at);

  final Graph graph;
  final double top;
  final bool peaks;
  final ValueListenable<int?> at;
  final Color line;
  final Color grid;
  final Color cross;
  final Color surface;

  static const _stroke = 2.0;
  static const _dot = 4.0;

  @override
  void paint(Canvas canvas, Size size) {
    final values = graph.line;
    final last = values.length - 1;
    // Room for the dots at the edges.
    final box = Rect.fromLTRB(0, _dot, size.width - _dot, size.height - _dot);
    double x(int i) => last < 1 ? box.right : box.width * i / last;
    double y(double value) =>
        box.bottom - (value / top).clamp(0, 1) * box.height;

    final hair = Paint()..color = grid;
    for (final part in const [0.0, .5, 1.0]) {
      final at = box.top + box.height * part;
      canvas.drawLine(Offset(0, at), Offset(size.width, at), hair);
    }

    final pen = Paint()
      ..color = line
      ..style = PaintingStyle.stroke
      ..strokeWidth = _stroke
      ..strokeCap = StrokeCap.round
      ..strokeJoin = StrokeJoin.round;
    final fill = Paint()..color = line.withValues(alpha: .16);
    for (var from = 0; from <= last; from++) {
      if (values[from] == null) continue;
      var to = from;
      while (to < last && values[to + 1] != null) {
        to++;
      }
      final path = Path()..moveTo(x(from), y(values[from]!));
      final area = Path()..moveTo(x(from), box.bottom);
      for (var i = from; i <= to; i++) {
        path.lineTo(x(i), y(values[i]!));
        area.lineTo(x(i), y((peaks ? graph.peaks[i] : null) ?? values[i]!));
      }
      area
        ..lineTo(x(to), box.bottom)
        ..close();
      canvas
        ..drawPath(area, fill)
        ..drawPath(path, pen);
      from = to;
    }

    void dot(int i) {
      final value = i < 0 || i > last ? null : values[i];
      if (value == null) return;
      final center = Offset(x(i), y(value));
      canvas
        ..drawCircle(center, _dot, Paint()..color = surface)
        ..drawCircle(center, _dot - 1, Paint()..color = line);
    }

    final chosen = at.value;
    if (chosen == null || chosen > last) {
      dot(values.lastIndexWhere((v) => v != null));
      return;
    }
    canvas.drawLine(
      Offset(x(chosen), 0),
      Offset(x(chosen), size.height),
      Paint()..color = cross,
    );
    dot(chosen);
  }

  @override
  bool shouldRepaint(_ChartPainter old) =>
      old.graph != graph ||
      old.top != top ||
      old.peaks != peaks ||
      old.at != at ||
      old.line != line ||
      old.surface != surface;
}
