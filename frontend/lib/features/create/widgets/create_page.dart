import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/jobs.dart';
import '../../../core/reauth.dart';
import '../../hosts/data/host_view.dart';
import '../../hosts/providers/hosts_provider.dart';
import '../../instances/data/instance_view.dart';
import '../../shell_layout/widgets/page_header.dart';
import '../../shell_layout/widgets/shell_layout.dart' show isWide;
import '../data/create_form.dart';
import '../providers/create_provider.dart';
import 'env_fields.dart';
import 'port_fields.dart';
import 'rows.dart';
import 'volume_fields.dart';

/// The start of the create job's message when the container was made and kept
/// (backend/crates/server/src/oci/steps.rs, `first_start`).
const _notStarted = "created, but it didn't start";

/// `/create`: a new OCI container.
class CreatePage extends ConsumerStatefulWidget {
  const CreatePage({super.key});

  @override
  ConsumerState<CreatePage> createState() => _CreatePageState();
}

class _CreatePageState extends ConsumerState<CreatePage> {
  final _form = CreateForm();
  // Controlled, because a pasted reference rewrites them.
  final _image = TextEditingController();
  late final _tag = TextEditingController(text: _form.tag);

  /// Errors show once Create was pressed.
  bool _tried = false;
  bool _busy = false;

  /// The hub has taken the create, and its job runs.
  bool _accepted = false;
  String? _failure;

  /// The container that was made but didn't start.
  InstanceRef? _made;

  @override
  void dispose() {
    _image.dispose();
    _tag.dispose();
    super.dispose();
  }

  void _changed() => setState(() {});

  void _imageChanged(String text, List<Registry> registries) {
    // Not one character typed or erased: a paste.
    final pasted = (text.length - _form.image.length).abs() != 1;
    _form.image = text;
    if (pasted) _split(registries);
    _changed();
  }

  /// If Image has a whole reference, move its registry and tag to their fields.
  /// Without a tag, that becomes [noTag].
  void _split(List<Registry> registries, {String noTag = 'latest'}) {
    final names = registries.map((r) => r.name);
    final parts = splitReference(_form.image, names, noTag: noTag);
    if (parts == null) return;
    _form
      ..registry = parts.registry
      ..image = parts.image
      ..tag = parts.tag;
    _image.value = TextEditingValue(
      text: parts.image,
      selection: TextSelection.collapsed(offset: parts.image.length),
    );
    _tag.text = parts.tag;
  }

  Future<void> _create() async {
    // Typed, or pasted over text of about its length. The tag field was in
    // sight then, so it counts.
    final registries = ref.read(registriesProvider).value ?? const [];
    _split(registries, noTag: _form.tag);
    setState(() {
      _tried = true;
      _failure = null;
      _made = null;
    });
    if (_form.errors().isNotEmpty) return;
    final request = _form.toRequest();
    final instance = (hostId: _form.hostId!, name: request.name);
    final creator = ref.read(creatorProvider);
    final messenger = ScaffoldMessenger.of(context);
    setState(() {
      _busy = true;
      _accepted = false;
    });
    try {
      final done = await withFreshCode(
        context,
        ref,
        () => creator.create(
          instance.hostId,
          request,
          onAccepted: () {
            if (mounted) setState(() => _accepted = true);
          },
        ),
        reason: 'A host path gives the container access to files on the host.',
      );
      if (done && mounted) context.go(instancePath(instance));
    } on Object catch (error) {
      final why = errorMessage(error);
      if (!mounted) {
        messenger.showSnackBar(
          SnackBar(content: Text('Create ${instance.name}: $why')),
        );
        return;
      }
      setState(() {
        _failure = why;
        if (error is ActionFailed && error.message.startsWith(_notStarted)) {
          _made = instance;
        }
      });
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final hosts = ref.watch(hostsProvider);
    final registries = ref.watch(registriesProvider);
    final known = registries.value ?? const <Registry>[];
    final all = hosts.value ?? const <HostSummary>[];
    final online = all.where((h) => h.isOnline).toList();

    if (hosts.hasValue && !all.any((h) => h.id == _form.hostId)) {
      // None yet, or the picked one was removed.
      if (online.length == 1) {
        _form.useHost(online.single.id);
      } else {
        _form.hostId = null;
      }
    }
    if (_form.registry == null && known.isNotEmpty) {
      _form.registry = known.any((r) => r.name == 'docker.io')
          ? 'docker.io'
          : known.first.name;
    }
    final hostId = _form.hostId;
    final options = hostId == null
        ? null
        : ref.watch(hostOptionsProvider(hostId));
    _form.usePools(options?.value?.pools ?? const []);
    final errors = _tried ? _form.errors() : const <String, String>{};
    final side = isWide(context) ? 24.0 : 16.0;
    const gap = SizedBox(height: 16);

    return PopScope(
      // Android's Back: to the list, not out of the app.
      canPop: false,
      onPopInvokedWithResult: (popped, _) {
        if (!popped) context.go('/instances');
      },
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          const PageHeader(title: 'Create container'),
          Expanded(
            child: SingleChildScrollView(
              padding: EdgeInsets.fromLTRB(side, 8, side, 24),
              child: Align(
                alignment: Alignment.topLeft,
                child: ConstrainedBox(
                  constraints: const BoxConstraints(maxWidth: 720),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: [
                      if (hosts.error case final error?)
                        _LoadFailed(
                          "Couldn't load hosts",
                          error,
                          retryKey: 'retry-hosts',
                          onRetry: () => ref.invalidate(hostsProvider),
                        ),
                      _hostField(all, errors['host']),
                      gap,
                      TextFormField(
                        key: const ValueKey('name'),
                        decoration: fieldDecoration('Name', errors['name']),
                        autocorrect: false,
                        onChanged: (text) {
                          _form.name = text;
                          _changed();
                        },
                      ),
                      gap,
                      if (registries.error case final error?)
                        _LoadFailed(
                          "Couldn't load registries",
                          error,
                          retryKey: 'retry-registries',
                          onRetry: () => ref.invalidate(registriesProvider),
                        ),
                      DropdownButtonFormField<String>(
                        key: const ValueKey('registry'),
                        initialValue: known.any((r) => r.name == _form.registry)
                            ? _form.registry
                            : null,
                        isExpanded: true,
                        decoration: fieldDecoration(
                          'Registry',
                          errors['registry'],
                        ),
                        items: [
                          for (final r in known)
                            DropdownMenuItem(
                              value: r.name,
                              child: Text(r.name),
                            ),
                        ],
                        onChanged: (registry) {
                          _form.registry = registry;
                          _changed();
                        },
                      ),
                      gap,
                      TextFormField(
                        key: const ValueKey('image'),
                        controller: _image,
                        decoration: fieldDecoration('Image', errors['image']),
                        autocorrect: false,
                        enableSuggestions: false,
                        onChanged: (text) => _imageChanged(text, known),
                      ),
                      gap,
                      TextFormField(
                        key: const ValueKey('tag'),
                        controller: _tag,
                        decoration: fieldDecoration('Tag', errors['tag']),
                        autocorrect: false,
                        enableSuggestions: false,
                        onChanged: (text) {
                          _form.tag = text;
                          _changed();
                        },
                      ),
                      const SizedBox(height: 24),
                      EnvFields(
                        rows: _form.env,
                        errors: errors,
                        onChanged: _changed,
                      ),
                      gap,
                      PortFields(
                        rows: _form.ports,
                        errors: errors,
                        onChanged: _changed,
                      ),
                      gap,
                      if (options?.error case final error?)
                        _LoadFailed(
                          "Couldn't read the host's volumes",
                          error,
                          retryKey: 'retry-options',
                          onRetry: () =>
                              ref.invalidate(hostOptionsProvider(hostId!)),
                        ),
                      VolumeFields(
                        rows: _form.volumes,
                        options: options?.value,
                        errors: errors,
                        onChanged: _changed,
                      ),
                      Text(
                        "Data outside a volume doesn't move to the new "
                        'version when you update.',
                        style: theme.textTheme.bodySmall?.copyWith(
                          color: theme.colorScheme.onSurfaceVariant,
                        ),
                      ),
                      const SizedBox(height: 24),
                      TextFormField(
                        key: const ValueKey('entrypoint'),
                        decoration: fieldDecoration(
                          'Entrypoint (optional)',
                          errors['entrypoint'],
                        ),
                        // As the env values: line breaks stay, and are refused.
                        minLines: 1,
                        maxLines: null,
                        inputFormatters: const [NoEnter()],
                        autocorrect: false,
                        enableSuggestions: false,
                        onChanged: (text) {
                          _form.entrypoint = text;
                          _changed();
                        },
                      ),
                      const SizedBox(height: 24),
                      if (_failure case final failure?) ...[
                        Semantics(
                          liveRegion: true,
                          child: Text(
                            failure,
                            style: TextStyle(color: theme.colorScheme.error),
                          ),
                        ),
                        if (_made case final made?)
                          Align(
                            alignment: Alignment.centerLeft,
                            child: TextButton(
                              key: const ValueKey('open-instance'),
                              onPressed: () => context.go(instancePath(made)),
                              child: Text('Open ${made.name}'),
                            ),
                          ),
                        const SizedBox(height: 12),
                      ],
                      if (_busy) ...[
                        const LinearProgressIndicator(),
                        if (_accepted) ...[
                          const SizedBox(height: 8),
                          const Text(
                            'Downloading and creating. This can take a few '
                            'minutes.',
                          ),
                        ],
                        const SizedBox(height: 12),
                      ],
                      Align(
                        alignment: Alignment.centerLeft,
                        child: FilledButton(
                          key: const ValueKey('submit'),
                          onPressed: _busy ? null : _create,
                          child: const Text('Create'),
                        ),
                      ),
                    ],
                  ),
                ),
              ),
            ),
          ),
        ],
      ),
    );
  }

  /// The online hosts, and the picked one even if it has gone offline.
  Widget _hostField(List<HostSummary> hosts, String? error) =>
      DropdownButtonFormField<String>(
        key: const ValueKey('host'),
        initialValue: _form.hostId,
        isExpanded: true,
        decoration: fieldDecoration('Host', error),
        items: [
          for (final h in hosts)
            if (h.isOnline || h.id == _form.hostId)
              DropdownMenuItem(
                value: h.id,
                child: Text(h.isOnline ? h.name : '${h.name} (offline)'),
              ),
        ],
        onChanged: (id) {
          _form.useHost(id!);
          _changed();
        },
      );
}

class _LoadFailed extends StatelessWidget {
  const _LoadFailed(
    this.what,
    this.error, {
    required this.retryKey,
    required this.onRetry,
  });

  final String what;
  final Object error;
  final String retryKey;
  final VoidCallback onRetry;

  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.only(bottom: 12),
    child: Row(
      children: [
        Expanded(
          child: Text(
            '$what: ${errorMessage(error)}',
            style: TextStyle(color: Theme.of(context).colorScheme.error),
          ),
        ),
        TextButton(
          key: ValueKey(retryKey),
          onPressed: onRetry,
          child: const Text('Try again'),
        ),
      ],
    ),
  );
}
