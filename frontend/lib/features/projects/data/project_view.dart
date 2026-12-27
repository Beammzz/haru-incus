import '../../../api/incus_ui_api.dart';
import '../../../core/format.dart';
import '../../instances/data/instance_view.dart';

/// `2.0 GiB of 3.0 GiB`; without a limit `2.0 GiB, no limit`, or a dash if
/// nothing is given either.
String budgetText(Budget budget, String Function(int) format) {
  final given = format(budget.given);
  if (budget.limit case final limit?) return '$given of ${format(limit)}';
  return budget.given == 0 ? '—' : '$given, no limit';
}

/// How much of it is given out, 0 to 1. Null without a limit.
double? budgetPart(Budget budget) => switch (budget.limit) {
  null => null,
  0 => 1,
  final limit => budget.given / limit,
};

String _count(int n, String one, String more) => n == 1 ? '1 $one' : '$n $more';

extension ProjectView on ProjectInfo {
  bool get isDefault => name == defaultProject;

  String get memoryText => budgetText(memory, formatBytes);
  String get cpusText => budgetText(cpus, (n) => '$n');
  String get diskText => budgetText(disk, formatBytes);

  /// What an instance in it can't do without; null if there is nothing.
  String? get needsText {
    final capped = [
      if (memory.limit != null) 'memory ($memoryText given out)',
      if (cpus.limit != null) 'CPUs ($cpusText given out)',
      if (disk.limit != null) 'disk ($diskText given out)',
    ];
    if (capped.isEmpty) return null;
    return 'Each instance in it needs a limit for ${capped.join(', ')}.';
  }

  /// Why it can't be deleted; null if it can.
  String? get keepReason {
    if (isDefault) return "The default project can't be deleted";
    if (instances == 0 && others == 0) return null;
    final has = [
      if (instances > 0) _count(instances, 'instance', 'instances'),
      if (others > 0) _count(others, 'other thing', 'other things'),
    ];
    return 'Has ${has.join(' and ')}';
  }
}
