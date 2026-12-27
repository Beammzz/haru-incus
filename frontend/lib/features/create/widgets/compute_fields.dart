import 'package:material_ui/material_ui.dart';

import '../../../core/form_fields.dart';
import '../../../core/tokens.dart';
import '../data/compute_limits.dart';

/// The width from which the limits of an instance fit beside each other.
const _oneLineWidth = 560.0;

/// The CPUs and memory of a new instance, and then [disk] if it has one.
class ComputeFields extends StatelessWidget {
  const ComputeFields({
    super.key,
    required this.limits,
    required this.errors,
    required this.cpuHint,
    required this.memoryHint,
    required this.onChanged,
    this.disk,
  });

  final ComputeLimits limits;
  final Map<String, String> errors;
  final String cpuHint;
  final String memoryHint;
  final VoidCallback onChanged;
  final Widget? disk;

  @override
  Widget build(BuildContext context) {
    final cpus = NumberField(
      field: 'cpus',
      label: 'CPUs',
      value: limits.cpus,
      hint: cpuHint,
      error: errors['cpus'],
      onChanged: (text) {
        limits.cpus = text;
        onChanged();
      },
    );
    final memory = Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Expanded(
          child: NumberField(
            field: 'memory',
            label: 'Memory',
            value: limits.memory,
            hint: memoryHint,
            error: errors['memory'],
            onChanged: (text) {
              limits.memory = text;
              onChanged();
            },
          ),
        ),
        const SizedBox(width: Space.sm),
        SizedBox(width: 112, child: _unit()),
      ],
    );
    return LayoutBuilder(
      builder: (context, constraints) => constraints.maxWidth < _oneLineWidth
          ? Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: Space.lg,
              children: [cpus, memory, ?disk],
            )
          : Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              spacing: Space.sm,
              children: [
                Expanded(flex: 3, child: cpus),
                Expanded(flex: 5, child: memory),
                if (disk case final disk?) Expanded(flex: 3, child: disk),
              ],
            ),
    );
  }

  Widget _unit() => DropdownButtonFormField<MemoryUnit>(
    key: const ValueKey('memory-unit'),
    initialValue: limits.unit,
    isExpanded: true,
    decoration: fieldDecoration('Unit', null),
    items: const [
      DropdownMenuItem(value: MemoryUnit.mib, child: Text('MiB')),
      DropdownMenuItem(value: MemoryUnit.gib, child: Text('GiB')),
    ],
    onChanged: (unit) {
      limits.unit = unit!;
      onChanged();
    },
  );
}

/// A field for a whole number, with a [hint] below it.
class NumberField extends StatelessWidget {
  NumberField({
    required this.field,
    required this.label,
    required this.value,
    required this.hint,
    required this.error,
    required this.onChanged,
  }) : super(key: ValueKey('$field-field'));

  /// The key of the input.
  final String field;
  final String label;
  final String value;
  final String hint;
  final String? error;
  final ValueChanged<String> onChanged;

  @override
  Widget build(BuildContext context) => TextFormField(
    key: ValueKey(field),
    initialValue: value,
    decoration: fieldDecoration(
      label,
      error,
    ).copyWith(helperText: hint, helperMaxLines: 4),
    // Not only digits: 1.5 would become 15.
    keyboardType: TextInputType.number,
    autocorrect: false,
    onChanged: onChanged,
  );
}
