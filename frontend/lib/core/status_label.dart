import 'dart:math';

import 'package:material_ui/material_ui.dart';

import 'theme.dart';
import 'tokens.dart';

/// A state, with the colour and shape it is shown with.
enum StatusTone { running, stopped, frozen, offline, error }

extension StatusToneColor on StatusTone {
  Color color(BuildContext context) {
    final colors =
        Theme.of(context).extension<StatusColors>() ?? StatusColors.light;
    return switch (this) {
      StatusTone.running => colors.running,
      StatusTone.stopped || StatusTone.frozen => colors.stopped,
      StatusTone.error => colors.error,
      StatusTone.offline => colors.offline,
    };
  }
}

/// The shape of a state: a dot for running, a square for stopped, two bars for
/// frozen, a dashed ring for offline and a triangle for an error.
class StatusMark extends StatelessWidget {
  const StatusMark(this.tone, {super.key, this.label});

  final StatusTone tone;

  /// For screen readers, where no word stands beside it.
  final String? label;

  static const size = 10.0;

  @override
  Widget build(BuildContext context) {
    final mark = CustomPaint(
      size: const Size.square(size),
      painter: _MarkPainter(tone, tone.color(context)),
    );
    return label == null ? mark : Semantics(label: label, child: mark);
  }
}

class _MarkPainter extends CustomPainter {
  const _MarkPainter(this.tone, this.color);

  final StatusTone tone;
  final Color color;

  @override
  void paint(Canvas canvas, Size size) {
    final fill = Paint()..color = color;
    final box = Offset.zero & size;
    switch (tone) {
      case StatusTone.running:
        canvas.drawCircle(box.center, size.width * .4, fill);
      case StatusTone.stopped:
        canvas.drawRRect(
          RRect.fromRectAndRadius(
            box.deflate(size.width * .15),
            const Radius.circular(1), // raw: part of the shape
          ),
          fill,
        );
      case StatusTone.frozen:
        final bar = Size(size.width * .25, size.height * .8);
        for (final x in [.15, .6]) {
          canvas.drawRect(Offset(size.width * x, size.height * .1) & bar, fill);
        }
      case StatusTone.offline:
        final line = fill
          ..style = PaintingStyle.stroke
          ..strokeWidth = size.width * .18;
        const dashes = 4;
        for (var i = 0; i < dashes; i++) {
          canvas.drawArc(
            box.deflate(size.width * .13),
            2 * pi * i / dashes,
            2 * pi / dashes * .62,
            false,
            line,
          );
        }
      case StatusTone.error:
        canvas.drawPath(
          Path()
            ..moveTo(size.width / 2, size.height * .05)
            ..lineTo(size.width, size.height * .92)
            ..lineTo(0, size.height * .92)
            ..close(),
          fill,
        );
    }
  }

  @override
  bool shouldRepaint(_MarkPainter old) =>
      old.tone != tone || old.color != color;
}

/// The mark of a state, its word and an optional smaller line below.
class StatusLabel extends StatelessWidget {
  const StatusLabel({
    super.key,
    required this.tone,
    required this.text,
    this.detail,
  });

  final StatusTone tone;
  final String text;
  final String? detail;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return Row(
      mainAxisSize: MainAxisSize.min,
      spacing: Space.sm,
      children: [
        StatusMark(tone),
        Flexible(
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text(text, overflow: TextOverflow.ellipsis),
              if (detail != null)
                Text(
                  detail!,
                  style: theme.textTheme.bodySmall?.copyWith(
                    color: theme.colorScheme.onSurfaceVariant,
                  ),
                ),
            ],
          ),
        ),
      ],
    );
  }
}

/// Something new to install, or a needed reboot.
class NoticeLabel extends StatelessWidget {
  const NoticeLabel(this.text, {super.key});

  final String text;

  @override
  Widget build(BuildContext context) => Row(
    mainAxisSize: MainAxisSize.min,
    spacing: Space.xs,
    children: [
      Icon(
        Icons.arrow_upward,
        size: Sizes.iconSmall,
        color: StatusTone.offline.color(context),
      ),
      Flexible(child: Text(text)),
    ],
  );
}

/// A status at the end of a row: as wide as it is, so that the name before it
/// gets the rest, up to a limit, as an error's reason can be long.
class EndOfRow extends StatelessWidget {
  const EndOfRow(this.child, {super.key});

  final Widget child;

  static const _max = 160.0;

  @override
  Widget build(BuildContext context) => ConstrainedBox(
    constraints: const BoxConstraints(maxWidth: _max),
    child: child,
  );
}
