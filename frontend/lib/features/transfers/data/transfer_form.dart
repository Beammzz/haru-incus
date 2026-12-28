final _newName = RegExp(r'^[a-zA-Z]([a-zA-Z0-9-]{0,57}[a-zA-Z0-9])?$');

/// Why [name] can't be that of a new instance; null if it can.
String? instanceNameError(String name) => _newName.hasMatch(name)
    ? null
    : '1 to 59 letters, digits or -, starting with a letter and not ending '
          'with -.';

/// Disk sources that Incus makes anew for each instance.
const _generated = {
  'agent:config',
  'cloud-init:config',
  'tmpfs:',
  'tmpfs-overlay:',
};

/// What a copy would share or clash on with the device of [props]; null if it
/// comes along anyway. As the hub has it (`transfers/copy.rs`); [physical] are
/// the names of the host's networks of that type.
String? sharedDevice(Map<String, String> props, Set<String> physical) {
  final source = props['source'] ?? '';
  return switch (props['type']) {
    'disk' when source.isNotEmpty && !_generated.contains(source) =>
      (props['pool'] ?? '').isNotEmpty
          ? 'volume $source of pool ${props['pool']}'
          : 'host path $source',
    'proxy' => 'port ${props['listen'] ?? ''}',
    'nic' when props['nictype'] == 'physical' =>
      'network card ${props['parent'] ?? ''} of the host',
    'nic' when physical.contains(props['network']) =>
      'network card on the physical network ${props['network']}',
    'unix-block' ||
    'unix-char' ||
    'unix-hotplug' ||
    'usb' ||
    'gpu' ||
    'pci' ||
    'infiniband' => 'hardware of the host (${props['type']})',
    _ => null,
  };
}
