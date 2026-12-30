import 'package:material_ui/material_ui.dart';

import '../../../core/theme.dart';
import '../../../core/tokens.dart';
import '../data/create_form.dart';
import '../data/wizard_steps.dart';

/// Vertical step rail for wide layouts, matching `EditorSections`'s flat
/// sidebar style with a left accent bar, step numbers, live summaries and error
/// marks.
class WizardStepRail extends StatelessWidget {
  const WizardStepRail({
    super.key,
    required this.steps,
    required this.current,
    required this.mode,
    required this.summaries,
    required this.errorSteps,
    required this.completedSteps,
    required this.onSelect,
  });

  static const width = 228.0;
  static const _accentBarWidth = 3.0;
  static const _badgeSize = Sizes.icon;

  final List<CreateStep> steps;
  final CreateStep current;
  final CreateMode mode;
  final Map<CreateStep, String> summaries;
  final Set<CreateStep> errorSteps;
  final Set<CreateStep> completedSteps;
  final ValueChanged<CreateStep> onSelect;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final scheme = theme.colorScheme;
    final status = theme.extension<StatusColors>()!;

    return ConstrainedBox(
      constraints: const BoxConstraints.tightFor(width: width),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: Space.xs,
        children: [
          for (final (i, step) in steps.indexed)
            _railItem(
              context,
              index: i,
              step: step,
              active: step == current,
              hasError: errorSteps.contains(step),
              done: completedSteps.contains(step),
              summary: summaries[step] ?? '',
              scheme: scheme,
              status: status,
              theme: theme,
            ),
        ],
      ),
    );
  }

  Widget _railItem(
    BuildContext context, {
    required int index,
    required CreateStep step,
    required bool active,
    required bool hasError,
    required bool done,
    required String summary,
    required ColorScheme scheme,
    required StatusColors status,
    required ThemeData theme,
  }) {
    final badgeBg = hasError
        ? scheme.error
        : active
        ? scheme.primary
        : done
        ? status.running
        : scheme.surfaceContainerHighest;
    final badgeFg = hasError
        ? scheme.onError
        : active
        ? scheme.onPrimary
        : done
        ? scheme.onPrimary
        : scheme.onSurfaceVariant;

    return Material(
      color: active ? scheme.surfaceContainerHighest : Colors.transparent,
      borderRadius: BorderRadius.circular(Corner.sm),
      child: InkWell(
        key: ValueKey('step-${step.id}'),
        borderRadius: BorderRadius.circular(Corner.sm),
        onTap: () => onSelect(step),
        child: Container(
          decoration: active
              ? BoxDecoration(
                  border: Border(
                    left: BorderSide(
                      color: hasError ? scheme.error : scheme.primary,
                      width: _accentBarWidth,
                    ),
                  ),
                )
              : null,
          padding: const EdgeInsets.symmetric(
            horizontal: Space.md,
            vertical: Space.sm,
          ),
          child: Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            spacing: Space.sm,
            children: [
              ConstrainedBox(
                constraints: const BoxConstraints.tightFor(
                  width: _badgeSize,
                  height: _badgeSize,
                ),
                child: DecoratedBox(
                  decoration: BoxDecoration(
                    color: badgeBg,
                    shape: BoxShape.circle,
                  ),
                  child: Center(
                    child: hasError
                        ? Icon(
                            Icons.priority_high,
                            size: Sizes.iconSmall,
                            color: badgeFg,
                          )
                        : done && !active
                        ? Icon(
                            Icons.check,
                            size: Sizes.iconSmall,
                            color: badgeFg,
                          )
                        : Text(
                            '${index + 1}',
                            style: theme.textTheme.bodySmall?.copyWith(
                              color: badgeFg,
                              fontWeight: Weights.heading,
                            ),
                          ),
                  ),
                ),
              ),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  spacing: Space.xs,
                  children: [
                    Text(
                      step.title(mode),
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: active
                          ? TextStyle(
                              fontWeight: Weights.heading,
                              color: hasError ? scheme.error : scheme.onSurface,
                            )
                          : TextStyle(
                              color: hasError
                                  ? scheme.error
                                  : scheme.onSurfaceVariant,
                            ),
                    ),
                    if (summary.isNotEmpty)
                      Text(
                        summary,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: theme.textTheme.bodySmall?.copyWith(
                          color: hasError
                              ? scheme.error
                              : scheme.onSurfaceVariant,
                        ),
                      ),
                  ],
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

/// Compact top step bar for narrow / phone layouts: progress bar + clickable
/// horizontal step chips.
class WizardStepBar extends StatelessWidget {
  const WizardStepBar({
    super.key,
    required this.steps,
    required this.current,
    required this.mode,
    required this.errorSteps,
    required this.completedSteps,
    required this.onSelect,
  });

  final List<CreateStep> steps;
  final CreateStep current;
  final CreateMode mode;
  final Set<CreateStep> errorSteps;
  final Set<CreateStep> completedSteps;
  final ValueChanged<CreateStep> onSelect;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final scheme = theme.colorScheme;
    final index = steps.indexOf(current);
    final progress = steps.isEmpty ? 0.0 : (index + 1) / steps.length;

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: Space.sm,
      children: [
        Row(
          spacing: Space.sm,
          children: [
            Text(
              'Step ${index + 1} of ${steps.length}',
              style: theme.textTheme.bodySmall?.copyWith(
                color: scheme.onSurfaceVariant,
                fontWeight: Weights.strong,
              ),
            ),
            Text(
              '·',
              style: theme.textTheme.bodySmall?.copyWith(
                color: scheme.onSurfaceVariant,
              ),
            ),
            Expanded(
              child: Text(
                current.title(mode),
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: theme.textTheme.bodySmall?.copyWith(
                  fontWeight: Weights.heading,
                ),
              ),
            ),
          ],
        ),
        ClipRRect(
          borderRadius: BorderRadius.circular(Corner.sm),
          child: LinearProgressIndicator(
            value: progress,
            minHeight: Sizes.bar,
            backgroundColor: scheme.surfaceContainerHighest,
          ),
        ),
        SingleChildScrollView(
          scrollDirection: Axis.horizontal,
          child: Row(
            spacing: Space.sm,
            children: [
              for (final (i, step) in steps.indexed)
                _chip(
                  context,
                  index: i,
                  step: step,
                  selected: step == current,
                  hasError: errorSteps.contains(step),
                  done: completedSteps.contains(step),
                ),
            ],
          ),
        ),
      ],
    );
  }

  Widget _chip(
    BuildContext context, {
    required int index,
    required CreateStep step,
    required bool selected,
    required bool hasError,
    required bool done,
  }) {
    final scheme = Theme.of(context).colorScheme;
    final status = Theme.of(context).extension<StatusColors>()!;
    return ChoiceChip(
      key: ValueKey('step-${step.id}'),
      showCheckmark: false,
      selected: selected,
      avatar: hasError
          ? Icon(
              Icons.error_outline,
              size: Sizes.iconSmall,
              color: scheme.error,
            )
          : done && !selected
          ? Icon(Icons.check, size: Sizes.iconSmall, color: status.running)
          : null,
      label: Text(
        '${index + 1}. ${step.title(mode)}',
        style: hasError ? TextStyle(color: scheme.error) : null,
      ),
      onSelected: (_) => onSelect(step),
    );
  }
}
