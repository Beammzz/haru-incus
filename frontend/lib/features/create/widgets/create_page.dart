import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/form_fields.dart';
import '../../../core/jobs.dart';
import '../../../core/reauth.dart';
import '../../../core/session.dart';
import '../../../core/theme.dart';
import '../../../core/tokens.dart';
import '../../auth/providers/auth_controller.dart';
import '../../cloud_init/data/cloud_config.dart';
import '../../hosts/data/host_view.dart';
import '../../hosts/providers/hosts_provider.dart';
import '../../images/data/image_view.dart';
import '../../images/providers/images_provider.dart';
import '../../instances/data/instance_view.dart';
import '../../shell_layout/widgets/page_header.dart';
import '../../shell_layout/widgets/shell_layout.dart' show isWide;
import '../../projects/data/project_view.dart';
import '../../projects/providers/projects_provider.dart';
import '../../storage/providers/storage_provider.dart';
import '../data/create_form.dart';
import '../data/iso_form.dart';
import '../data/linux_form.dart';
import '../providers/create_provider.dart';
import 'iso_fields.dart';
import 'linux_fields.dart';
import 'oci_fields.dart';
import 'rows.dart';

/// The start of the create job's message when the container was made and kept
/// (backend/crates/server/src/oci/steps.rs, `first_start`).
const _notStarted = "created, but it didn't start";

const _maxWidth = Widths.page;

/// With the fields and the YAML of cloud-init side by side.
const _maxWidthCloudInit = Widths.pageWide;

/// `/create`: a new OCI container, Linux container or VM. The page has the
/// host, the name and the mode; the rest is in [OciFields] and [LinuxFields].
class CreatePage extends ConsumerStatefulWidget {
  const CreatePage({super.key, this.preset});

  /// An image of a host that the form is to start with.
  final ImagePreset? preset;

  @override
  ConsumerState<CreatePage> createState() => _CreatePageState();
}

CreateDraftKey? _createDraftKey(WidgetRef ref) {
  final auth = ref.read(authProvider).value;
  if (auth is! SignedIn) return null;
  final server = ref.read(sessionProvider).serverUrl;
  return (server: server, user: auth.user.username);
}

String _errorLabel(String key) {
  if (key.startsWith('env')) return 'Environment';
  if (key.startsWith('port')) return 'Ports';
  if (key.startsWith('volume')) return 'Volumes';
  return switch (key) {
    'host' => 'Host',
    'name' => 'Name',
    'registry' => 'Registry',
    'image' => 'Image',
    'iso' => 'ISO',
    'tag' => 'Tag',
    'entrypoint' => 'Entrypoint',
    'cpus' => 'CPUs',
    'memory' => 'Memory',
    'disk' => 'Disk',
    'user_data' => 'Cloud-init',
    _ => key,
  };
}

class _CreatePageState extends ConsumerState<CreatePage> {
  /// Its host and name count in every mode.
  late final CreateForm _form;
  late final LinuxForm _linux;
  late final IsoForm _iso;
  late CreateMode _mode;

  bool get _fromIso => _mode == CreateMode.vm && _iso.picked;

  /// The image of [CreatePage.preset], until the host's list has it.
  ImagePreset? _wanted;

  // Read at the start, as dispose needs them and has no ref.
  late final ProviderContainer _container;
  late final Map<CreateDraftKey, CreateDraft> _drafts;
  late final CreateDraftKey? _draftKey;

  /// Why the mode isn't the picked one any more.
  String? _modeChanged;

  /// Errors show once Create was pressed.
  bool _tried = false;
  bool _busy = false;
  bool _snippetBusy = false;

  /// The hub has taken the create, and its job runs.
  bool _accepted = false;
  String? _failure;

  /// The instance that was made but didn't start.
  InstanceRef? _made;

  @override
  void initState() {
    super.initState();
    _container = ProviderScope.containerOf(context, listen: false);
    _drafts = ref.read(createDraftsProvider);
    _draftKey = _createDraftKey(ref);
    final kept = _drafts.remove(_draftKey);
    _form = kept?.form ?? CreateForm();
    _linux = kept?.linux ?? LinuxForm();
    _iso = kept?.iso ?? IsoForm();
    _mode = kept?.mode ?? CreateMode.oci;
    if (widget.preset case final preset?) _start(preset);
  }

  void _start(ImagePreset preset) {
    _wanted = preset;
    _mode = preset.kind == ImageType.vm ? CreateMode.vm : CreateMode.container;
    _form
      ..useHost(preset.host)
      ..useProject(preset.project);
    _iso.picked = false;
    _linux
      ..image = null
      ..local = null;
  }

  @override
  void dispose() {
    if (_draftKey case final key?) {
      final signedOut = _container.read(authProvider).value is! SignedIn;
      final hasInput =
          _form.name.isNotEmpty ||
          _form.image.isNotEmpty ||
          _form.tag.isNotEmpty ||
          _form.entrypoint.isNotEmpty ||
          _form.env.isNotEmpty ||
          _form.ports.isNotEmpty ||
          _form.volumes.isNotEmpty ||
          _linux.image != null ||
          _linux.local != null ||
          _linux.cpus.isNotEmpty ||
          _linux.memory.isNotEmpty ||
          _linux.disk.isNotEmpty ||
          _linux.cloudInit ||
          _iso.iso != null ||
          _iso.windows ||
          (_linux.userData.isNotEmpty && _linux.userData != emptyCloudConfig);
      if (!_accepted && signedOut && hasInput) {
        _drafts[key] = (form: _form, linux: _linux, iso: _iso, mode: _mode);
      } else {
        _drafts.remove(key);
      }
    }
    super.dispose();
  }

  void _changed() => setState(() {});

  void _pickMode(CreateMode mode) => setState(() {
    _mode = mode;
    _modeChanged = null;
    _forget();
  });

  void _pickSource(bool iso) => setState(() {
    _iso.picked = iso;
    _forget();
  });

  /// What was said about the form as it was before.
  void _forget() {
    if (_busy) return;
    _tried = false;
    _failure = null;
    _made = null;
  }

  /// What the hub would refuse, by field.
  Map<String, String> _errors() => _mode == CreateMode.oci
      ? _form.errors()
      : {
          if (_form.hostId == null) 'host': 'Pick a host.',
          'name': ?nameError(_form.name),
          ..._fromIso ? _iso.errors(_linux) : _linux.errors(_mode),
        };

  Future<void> _create() async {
    // A second tap before the button is off.
    if (_busy) return;
    final oci = _mode == CreateMode.oci;
    if (oci) {
      // Typed, or pasted over text of about its length. The tag field was in
      // sight then, so it counts.
      final registries = ref.read(registriesProvider).value ?? const [];
      _form.splitImage(registries.map((r) => r.name), noTag: _form.tag);
    }
    setState(() {
      _tried = true;
      _failure = null;
      _made = null;
    });
    if (_errors().isNotEmpty) return;
    final where = _form.where!;
    final instance = (
      hostId: where.hostId,
      project: where.project,
      name: _form.name.trim(),
    );
    final fromIso = _fromIso;
    final request = oci
        ? _form.toRequest()
        : fromIso
        ? _iso.toRequest(instance.name, _linux)
        : _linux.toRequest(instance.name, _mode);
    final cloudInit = !oci && !fromIso && _linux.cloudInit;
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
          where,
          request,
          onAccepted: () {
            if (mounted) setState(() => _accepted = true);
          },
        ),
        reason: oci
            ? _form.volumes.any((v) => v.kind == VolumeKind.path)
                  ? 'A host path gives the container access to files on the host.'
                  : 'The default profile gives access to the host.'
            : 'This profile gives access to the host.',
      );
      if (done && mounted) {
        // The installer is on the screen.
        context.go(
          fromIso
              ? instancePath(instance, tab: 'terminal', view: 'screen')
              : instancePath(instance),
        );
        if (cloudInit) {
          messenger.showSnackBar(
            SnackBar(
              duration: const Duration(seconds: 10),
              content: Text(
                'Cloud-init is still setting up ${instance.name}. '
                '`cloud-init status --wait` in the Terminal shows when it is '
                'done.',
              ),
            ),
          );
        }
      }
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
        // It didn't make the instance: what is typed is a draft again.
        if (error is ActionFailed) _accepted = false;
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
    final projects = {
      if (hostId != null) ...ref.watch(pickableProjectsProvider(hostId)),
      _form.project,
    };
    final options = hostId == null
        ? null
        : ref.watch(hostOptionsProvider(_form.where!));
    _form.usePools(options?.value?.pools ?? const []);
    if (options?.value?.vms == false && _mode == CreateMode.vm) {
      final host = all.where((h) => h.id == hostId).firstOrNull;
      _mode = CreateMode.container;
      _modeChanged =
          'Changed to Linux container, because ${host?.name ?? 'this host'} '
          "can't run VMs.";
    }
    final oci = _mode == CreateMode.oci;
    final fromIso = _fromIso;
    final images = oci || fromIso || hostId == null
        ? null
        : ref.watch(linuxImagesProvider(hostId));
    final storage = !fromIso || hostId == null
        ? null
        : ref.watch(storageProvider(hostId));
    if (storage?.value case final value?) _iso.useHost(value.volumes);
    final local = oci || fromIso || hostId == null
        ? null
        : _localImages(hostId, _picked(all)?.arch);
    if (!oci) {
      _takePreset(local?.value);
      _linux.useLocal(local?.value ?? [?_linux.local]);
      if (options?.value case final value?) {
        // Until its list is there, the picked image stays.
        _linux.useHost(images?.value ?? [?_linux.image], value);
      }
      _linux.useMode(_mode);
    }
    // Without them, what is picked may not be on this host.
    final ready =
        oci ||
        hostId == null ||
        (fromIso
                ? storage?.value != null
                // One of the host's doesn't need the image server.
                : _linux.local != null
                ? local?.value != null
                : images?.value != null) &&
            options?.value != null;
    final errors = _tried ? _errors() : const <String, String>{};
    final side = pageEdge(context);
    const gap = SizedBox(height: Space.lg);
    final maxWidth = !oci && !fromIso && _linux.cloudInit
        ? _maxWidthCloudInit
        : _maxWidth;

    return PopScope(
      // Android's Back: to the list, not out of the app.
      canPop: false,
      onPopInvokedWithResult: (popped, _) {
        if (!popped) context.go('/instances');
      },
      child: LayoutBuilder(
        builder: (context, box) {
          final bar = _bar(
            theme,
            errors,
            maxWidth: maxWidth,
            onCreate: _busy || _snippetBusy || !ready ? null : _create,
          );
          final low = box.maxHeight < _roomForBar;
          return Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              const PageHeader(title: 'Create'),
              Expanded(
                child: SingleChildScrollView(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: [
                      Padding(
                        padding: EdgeInsets.fromLTRB(
                          side,
                          Space.sm,
                          side,
                          Space.xl,
                        ),
                        child: Align(
                          alignment: Alignment.topLeft,
                          child: ConstrainedBox(
                            constraints: BoxConstraints(maxWidth: maxWidth),
                            child: Column(
                              crossAxisAlignment: CrossAxisAlignment.stretch,
                              children: [
                                _modeField(theme, options?.value),
                                gap,
                                if (hosts.error case final error?)
                                  LoadFailed(
                                    "Couldn't load hosts",
                                    error,
                                    retryKey: 'retry-hosts',
                                    onRetry: () =>
                                        ref.invalidate(hostsProvider),
                                  ),
                                if (isWide(context))
                                  Row(
                                    crossAxisAlignment:
                                        CrossAxisAlignment.start,
                                    spacing: Space.md,
                                    children: [
                                      Expanded(
                                        child: _hostField(all, errors['host']),
                                      ),
                                      Expanded(
                                        child: _nameField(errors['name']),
                                      ),
                                    ],
                                  )
                                else ...[
                                  _hostField(all, errors['host']),
                                  gap,
                                  _nameField(errors['name']),
                                ],
                                gap,
                                if (projects.length > 1) ...[
                                  _projectField(projects),
                                  gap,
                                ],
                                if (_mode == CreateMode.vm) ...[
                                  _sourceField(),
                                  gap,
                                ],
                                if (oci)
                                  OciFields(
                                    form: _form,
                                    registries: registries,
                                    options: options,
                                    errors: errors,
                                    onChanged: _changed,
                                  )
                                else
                                  LinuxFields(
                                    form: _linux,
                                    mode: _mode,
                                    where: _form.where,
                                    images: images,
                                    local: local,
                                    options: options,
                                    errors: errors,
                                    onChanged: _changed,
                                    source: !fromIso
                                        ? null
                                        : IsoPicker(
                                            form: _iso,
                                            host: _picked(all),
                                            storage: storage,
                                            error: errors['iso'],
                                            onChanged: _changed,
                                          ),
                                    extras: !fromIso
                                        ? null
                                        : IsoOptions(
                                            form: _iso,
                                            host: _picked(all),
                                            storage: storage?.value,
                                            onChanged: _changed,
                                          ),
                                    onSnippetBusy: (busy) {
                                      if (mounted) {
                                        setState(() => _snippetBusy = busy);
                                      }
                                    },
                                  ),
                              ],
                            ),
                          ),
                        ),
                      ),
                      if (low) bar,
                    ],
                  ),
                ),
              ),
              if (!low) bar,
            ],
          );
        },
      ),
    );
  }

  /// The images that the host keeps, of the picked project and for its
  /// architecture [arch]; loading while that isn't known.
  AsyncValue<List<LocalImage>> _localImages(String hostId, String? arch) {
    final read = ref.watch(imagesProvider(hostId));
    final projects = ref.watch(projectsProvider(hostId)).value;
    final separate =
        projects?.any((p) => p.name == _form.project && p.separate) ?? false;
    if (arch == null) return const AsyncLoading();
    return read.whenData(
      (all) => [
        for (final image in imagesOfProject(
          all,
          _form.project,
          separate: separate,
        ))
          if (!image.oci && image.runsOn(arch)) image,
      ],
    );
  }

  /// Pick the image of the preset once [images] has it, unless another one was
  /// picked meanwhile.
  void _takePreset(List<LocalImage>? images) {
    final wanted = _wanted;
    if (wanted == null) return;
    if (_linux.image != null || _linux.local != null) {
      _wanted = null;
      return;
    }
    if (images == null || wanted.host != _form.hostId) return;
    _linux.local = images
        .where((i) => i.fingerprint == wanted.fingerprint)
        .firstOrNull;
    _wanted = null;
  }

  /// Below this height, such as over a phone's keyboard, the buttons scroll with
  /// the form.
  static const _roomForBar = 320.0;

  /// In sight unless the page is low: how it is going, and the buttons.
  Widget _bar(
    ThemeData theme,
    Map<String, String> errors, {
    required double maxWidth,
    required VoidCallback? onCreate,
  }) {
    Widget wrong(String text, {Key? key}) => Semantics(
      liveRegion: true,
      child: Text(
        key: key,
        text,
        style: TextStyle(color: theme.colorScheme.error),
      ),
    );
    final said = [
      if (errors.isNotEmpty)
        wrong(
          'Check the highlighted fields above: '
          '${{for (final k in errors.keys) _errorLabel(k)}.join(', ')}.',
          key: const ValueKey('form-errors'),
        ),
      if (_failure case final failure?) wrong(failure),
      if (_failure != null)
        if (_made case final made?)
          Align(
            alignment: Alignment.centerLeft,
            child: TextButton(
              key: const ValueKey('open-instance'),
              onPressed: () => context.go(instancePath(made)),
              child: Text('Open ${made.name}'),
            ),
          ),
      if (_busy) const LinearProgressIndicator(),
      if (_busy && _accepted)
        Text(
          _fromIso
              ? 'Creating. This can take a minute.'
              : 'Downloading and creating. This can take a few minutes.',
        ),
    ];
    return DecoratedBox(
      decoration: BoxDecoration(
        border: Border(
          top: BorderSide(color: theme.colorScheme.outlineVariant),
        ),
      ),
      child: Padding(
        padding: EdgeInsets.symmetric(
          horizontal: pageEdge(context),
          vertical: Space.md,
        ),
        child: Align(
          alignment: Alignment.topLeft,
          heightFactor: 1,
          child: ConstrainedBox(
            constraints: BoxConstraints(maxWidth: maxWidth),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              mainAxisSize: MainAxisSize.min,
              spacing: Space.md,
              children: [
                if (said.isNotEmpty)
                  ConstrainedBox(
                    // A long error leaves some of the form.
                    constraints: BoxConstraints(
                      maxHeight: MediaQuery.sizeOf(context).height / 4,
                    ),
                    child: SingleChildScrollView(
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.stretch,
                        spacing: Space.sm,
                        children: said,
                      ),
                    ),
                  ),
                Wrap(
                  alignment: WrapAlignment.end,
                  spacing: Space.sm,
                  children: [
                    TextButton(
                      key: const ValueKey('cancel'),
                      onPressed: () => context.go('/instances'),
                      child: const Text('Cancel'),
                    ),
                    FilledButton(
                      key: const ValueKey('submit'),
                      onPressed: onCreate,
                      child: const Text('Create'),
                    ),
                  ],
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }

  HostSummary? _picked(List<HostSummary> hosts) =>
      hosts.where((h) => h.id == _form.hostId).firstOrNull;

  /// What a VM is made from.
  Widget _sourceField() => Align(
    alignment: Alignment.centerLeft,
    child: SegmentedButton<bool>(
      key: const ValueKey('source'),
      showSelectedIcon: false,
      segments: const [
        ButtonSegment(value: false, label: Text('Image')),
        ButtonSegment(value: true, label: Text('ISO')),
      ],
      selected: {_iso.picked},
      onSelectionChanged: (picked) => _pickSource(picked.single),
    ),
  );

  Widget _nameField(String? error) => TextFormField(
    key: const ValueKey('name'),
    initialValue: _form.name,
    decoration: fieldDecoration('Name', error),
    autocorrect: false,
    onChanged: (text) {
      _form.name = text;
      _changed();
    },
  );

  Widget _modeField(ThemeData theme, HostOptions? options) {
    final noVms = options?.vms == false;
    final style = theme.textTheme.bodySmall?.copyWith(
      color: theme.colorScheme.onSurfaceVariant,
    );
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        SegmentedButton<CreateMode>(
          key: const ValueKey('mode'),
          showSelectedIcon: false,
          segments: [
            const ButtonSegment(
              value: CreateMode.oci,
              label: Text('App image (OCI)', textAlign: TextAlign.center),
            ),
            const ButtonSegment(
              value: CreateMode.container,
              label: Text('Linux container', textAlign: TextAlign.center),
            ),
            ButtonSegment(
              value: CreateMode.vm,
              enabled: !noVms,
              label: const Text('Virtual machine', textAlign: TextAlign.center),
            ),
          ],
          selected: {_mode},
          onSelectionChanged: (picked) => _pickMode(picked.single),
        ),
        if (_modeChanged case final why?) ...[
          const SizedBox(height: Space.sm),
          Semantics(liveRegion: true, child: Text(why)),
        ],
        if (noVms) ...[
          const SizedBox(height: Space.sm),
          Text(
            'Virtual machine is off: '
            "${options?.noVmsReason ?? "This host can't run VMs"}",
            style: style,
          ),
        ],
      ],
    );
  }

  /// What each instance in the picked project must have.
  String? _projectHint() {
    final hostId = _form.hostId;
    if (hostId == null) return null;
    final read = ref.watch(projectsProvider(hostId)).value;
    final picked = read?.where((p) => p.name == _form.project).firstOrNull;
    return picked?.needsText;
  }

  Widget _projectField(Set<String> projects) => DropdownButtonFormField<String>(
    key: const ValueKey('project'),
    initialValue: _form.project,
    isExpanded: true,
    decoration: fieldDecoration(
      'Project',
      null,
    ).copyWith(helperText: _projectHint(), helperMaxLines: 4),
    items: [
      for (final name in projects)
        DropdownMenuItem(value: name, child: Text(name)),
    ],
    onChanged: (name) {
      _form.useProject(name!);
      _changed();
    },
  );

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
          _modeChanged = null;
          _changed();
        },
      );
}
