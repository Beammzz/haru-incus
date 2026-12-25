import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/confirm.dart';
import '../../../core/tokens.dart';
import '../data/areas.dart';

/// Permission switches for all ten areas, reused by `NewKeyDialog` and `KeyPage`.
///
/// Shows each area's [KeyArea.note] and, before turning on a `(!)` level, opens
/// its warning dialog.
class PermissionRows extends StatelessWidget {
  const PermissionRows({
    super.key,
    required this.permissions,
    this.hostShell = false,
    this.hostShellUntil,
    required this.onChanged,
    this.enabled = true,
    this.now,
  });

  final Permissions permissions;

  /// Used when creating a key (before a `hostShellUntil` timestamp exists).
  final bool hostShell;

  /// Unix seconds when host shell ends on an existing key, or null when off.
  final int? hostShellUntil;

  final void Function(KeyArea area, Level level) onChanged;
  final bool enabled;
  final DateTime? now;

  bool get _hostShellActive {
    final until = hostShellUntil;
    if (until != null) {
      final nowSec = (now ?? DateTime.now()).millisecondsSinceEpoch ~/ 1000;
      return until > nowSec;
    }
    return hostShell;
  }

  String? get _hostShellSubtitle {
    if (!_hostShellActive) return null;
    final until = hostShellUntil;
    if (until != null) {
      final t = DateTime.fromMillisecondsSinceEpoch(until * 1000);
      final hh = t.hour.toString().padLeft(2, '0');
      final mm = t.minute.toString().padLeft(2, '0');
      return 'On until $hh:$mm';
    }
    return 'On for 1 h';
  }

  Future<void> _select(
    BuildContext context,
    KeyArea area,
    Level current,
    Level next,
  ) async {
    if (!enabled || next == current) return;
    if (area.isRiskyLevel(next)) {
      final ok = await confirm(
        context,
        title: area.title,
        text: area.warning!,
        action: 'Allow',
      );
      if (!ok || !context.mounted) return;
    }
    onChanged(area, next);
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final hostShellActive = _hostShellActive;
    final hostShellSub = _hostShellSubtitle;

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        for (final area in areas)
          Padding(
            padding: const EdgeInsets.symmetric(vertical: Space.sm),
            child: _AreaRow(
              area: area,
              current: area.read(permissions, hostShellOn: hostShellActive),
              subtitle: area.id == AreaId.hostShell ? hostShellSub : null,
              enabled: enabled,
              theme: theme,
              onSelect: (next) => _select(
                context,
                area,
                area.read(permissions, hostShellOn: hostShellActive),
                next,
              ),
            ),
          ),
      ],
    );
  }
}

class _AreaRow extends StatelessWidget {
  const _AreaRow({
    required this.area,
    required this.current,
    required this.subtitle,
    required this.enabled,
    required this.theme,
    required this.onSelect,
  });

  final KeyArea area;
  final Level current;
  final String? subtitle;
  final bool enabled;
  final ThemeData theme;
  final ValueChanged<Level> onSelect;

  @override
  Widget build(BuildContext context) {
    final secondaryStyle = theme.textTheme.bodySmall?.copyWith(
      color: theme.colorScheme.onSurfaceVariant,
    );

    final controls = Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        SegmentedButton<Level>(
          key: ValueKey('area-${area.id.name}'),
          showSelectedIcon: false,
          style: const ButtonStyle(
            visualDensity: VisualDensity.compact,
            tapTargetSize: MaterialTapTargetSize.shrinkWrap,
          ),
          segments: [
            for (final level in area.levels)
              ButtonSegment(value: level, label: Text(area.labelFor(level))),
          ],
          selected: {current},
          onSelectionChanged: enabled
              ? (selected) => onSelect(selected.single)
              : null,
        ),
        if (area.risky)
          Padding(
            padding: const EdgeInsets.only(left: Space.xs),
            child: Tooltip(
              message: area.warning ?? '',
              child: Text(
                '!',
                style: theme.textTheme.titleSmall?.copyWith(
                  color: theme.colorScheme.error,
                  fontWeight: Weights.heading,
                ),
              ),
            ),
          ),
      ],
    );

    final label = Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(area.title, style: theme.textTheme.bodyMedium),
        if (subtitle != null) Text(subtitle!, style: secondaryStyle),
        if (area.note != null) Text(area.note!, style: secondaryStyle),
      ],
    );

    if (MediaQuery.sizeOf(context).width < 560) {
      return Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          label,
          const SizedBox(height: Space.xs),
          controls,
        ],
      );
    }
    return Row(
      crossAxisAlignment: CrossAxisAlignment.center,
      children: [
        Expanded(child: label),
        const SizedBox(width: Space.md),
        controls,
      ],
    );
  }
}
