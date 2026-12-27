enum MemoryUnit { mib, gib }

final _digits = RegExp(r'^[0-9]+$');

/// The number typed as [text], or null if it isn't one from [min] to [max].
int? wholeNumber(String text, int min, int max) {
  final digits = text.trim();
  final number = _digits.hasMatch(digits) ? int.tryParse(digits) : null;
  return number != null && number >= min && number <= max ? number : null;
}

/// Why [text] isn't a limit from [min] to [max]; empty is none.
String? limitError(String text, int min, int max) =>
    text.trim().isEmpty || wholeNumber(text, min, max) != null
    ? null
    : 'A whole number from $min to $max.';

/// The CPUs and memory a new instance gets, as typed. Empty limits are the
/// profile's.
mixin ComputeLimits {
  String cpus = '';
  String memory = '';
  MemoryUnit unit = MemoryUnit.gib;

  /// What the hub would refuse, by field: its ranges are in
  /// backend/crates/server/src/images/create.rs.
  Map<String, String> computeErrors() => {
    'cpus': ?limitError(cpus, 1, 256),
    'memory': ?switch (unit) {
      MemoryUnit.mib => limitError(memory, 64, 1048576),
      MemoryUnit.gib => limitError(memory, 1, 1024),
    },
  };

  int? get cpuCount => int.tryParse(cpus.trim());

  int? get memoryMib {
    final amount = int.tryParse(memory.trim());
    return amount == null || unit == MemoryUnit.mib ? amount : amount * 1024;
  }
}
