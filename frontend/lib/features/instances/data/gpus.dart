import '../../../api/incus_ui_api.dart';

/// What the form of a GPU offers on a host.
class GpuChoice {
  const GpuChoice({
    required this.known,
    required this.usable,
    required this.all,
    this.note,
  });

  /// Whether the hub said which GPUs there are; an older one doesn't say all.
  final bool known;

  /// Whether the host may have a GPU that the instance can use.
  final bool usable;

  /// What picking no PCI address is called.
  final String all;

  /// What the list can't show.
  final String? note;
}

/// The GPUs [onPci] can be picked one by one. Those that are [builtIn] come
/// only with all of them, and only to a container.
GpuChoice gpuChoice({
  required List<Gpu> onPci,
  required List<BuiltInGpu>? builtIn,
  required bool isVm,
}) {
  String named(String what, BuiltInGpu gpu) =>
      gpu.driver == null ? what : '$what (${gpu.driver})';
  final rendering = [
    for (final gpu in builtIn ?? const <BuiltInGpu>[])
      if (gpu.renders) named('Built-in GPU', gpu),
  ];
  final displays = [
    for (final gpu in builtIn ?? const <BuiltInGpu>[])
      if (!gpu.renders) named('a basic display', gpu),
  ];
  final usable =
      builtIn == null || onPci.isNotEmpty || (rendering.isNotEmpty && !isVm);
  return GpuChoice(
    known: builtIn != null,
    usable: usable,
    all: onPci.isEmpty && rendering.length == 1 && !isVm
        ? rendering.single
        : 'All GPUs',
    note: switch (usable) {
      false when rendering.isNotEmpty =>
        'No usable GPU for a VM on this host. It has: ${rendering.join(', ')}. '
            'Only a container can use that.',
      false when displays.isNotEmpty =>
        'No usable GPU on this host. It only has ${displays.join(', ')}, which '
            "can't render.",
      false => 'No usable GPU on this host.',
      true when rendering.isNotEmpty && isVm =>
        'The host also has: ${rendering.join(', ')}. Only a container can use '
            'that.',
      true
          when rendering.length > 1 ||
              (rendering.isNotEmpty && onPci.isNotEmpty) =>
        '"All GPUs" also gives: ${rendering.join(', ')}.',
      true => null,
    },
  );
}
