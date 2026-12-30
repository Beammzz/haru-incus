import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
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
import '../../projects/providers/projects_provider.dart';
import '../../shell_layout/widgets/page_header.dart';
import '../../storage/providers/storage_provider.dart';
import '../data/create_extras.dart';
import '../data/create_form.dart';
import '../data/iso_form.dart';
import '../data/linux_form.dart';
import '../data/wizard_steps.dart';
import '../providers/create_provider.dart';
import 'step_advanced.dart';
import 'step_basics.dart';
import 'step_network.dart';
import 'step_resources.dart';
import 'step_review.dart';
import 'step_setup.dart';
import 'step_source.dart';
import 'step_storage.dart';
import 'wizard_nav.dart';

/// The start of the create job's message when the container was made and kept
/// (backend/crates/server/src/oci/steps.rs, `first_start`).
const _notStarted = "created, but it didn't start";

/// `/create`: step-by-step wizard for creating an OCI container, Linux
/// container or virtual machine (from image or ISO).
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
  if (key.startsWith('extra_devices')) return 'Extra devices';
  if (key.startsWith('config')) return 'Raw config';
  if (key.startsWith('autostart')) return 'Boot';
  return switch (key) {
    'host' => 'Host',
    'name' => 'Name',
    'description' => 'Description',
    'profiles' => 'Profiles',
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
  late final CreateExtras _extras;
  late CreateMode _mode;
  late CreateStep _step;

  final _scroll = ScrollController();
  final _visited = <CreateStep>{CreateStep.basics};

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
    _extras = kept?.extras ?? CreateExtras();
    _mode = kept?.mode ?? CreateMode.oci;
    _step = kept?.step ?? CreateStep.basics;
    _visited.add(_step);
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
    _scroll.dispose();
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
          _extras.hasInput ||
          (_linux.userData.isNotEmpty && _linux.userData != emptyCloudConfig);
      if (!_accepted && signedOut && hasInput) {
        _drafts[key] = (
          form: _form,
          linux: _linux,
          iso: _iso,
          extras: _extras,
          mode: _mode,
          step: _step,
        );
      } else {
        _drafts.remove(key);
      }
    }
    super.dispose();
  }

  void _changed() => setState(() {});

  void _goTo(CreateStep step) {
    setState(() {
      _step = step;
      _visited.add(step);
    });
    if (_scroll.hasClients) {
      _scroll.jumpTo(0);
    }
  }

  void _pickMode(CreateMode mode) => setState(() {
    _mode = mode;
    _modeChanged = null;
    _forget();
  });

  void _pickHost(String id) => setState(() {
    _form.useHost(id);
    _modeChanged = null;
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
  Map<String, String> _errors() => {
    ..._mode == CreateMode.oci
        ? _form.errors()
        : {
            if (_form.hostId == null) 'host': 'Pick a host.',
            'name': ?nameError(_form.name),
            ..._fromIso ? _iso.errors(_linux) : _linux.errors(_mode),
          },
    ..._extras.errors(isVm: _mode == CreateMode.vm, fromIso: _fromIso),
  };

  /// Whether the minimum required fields have been entered so early Create can
  /// be offered on intermediate steps.
  bool get _hasRequiredInputs {
    if (_form.hostId == null || _form.name.trim().isEmpty) return false;
    if (_mode == CreateMode.oci) {
      return _form.registry != null && _form.image.trim().isNotEmpty;
    }
    if (_fromIso) {
      return _iso.iso != null && _linux.disk.trim().isNotEmpty;
    }
    return _linux.image?.fits(_mode) == true ||
        _linux.local?.fits(_mode) == true;
  }

  String _reauthReason() {
    final oci = _mode == CreateMode.oci;
    if (oci && _form.volumes.any((v) => v.kind == VolumeKind.path)) {
      return 'A host path gives the container access to files on the host.';
    }
    if (_extras.extraDevices.any((d) => d.kind == ExtraDeviceKind.gpu)) {
      return 'Passing through a GPU gives access to the host.';
    }
    if (_extras.extraDevices.any((d) => d.kind == ExtraDeviceKind.hostPath)) {
      return 'A host folder gives the instance access to files on the host.';
    }
    if (_extras.needsHostAccess(
      isVm: _mode == CreateMode.vm,
      fromIso: _fromIso,
    )) {
      return 'These settings give access to the host.';
    }
    return oci
        ? 'The selected profile gives access to the host.'
        : 'This profile gives access to the host.';
  }

  Future<void> _create() async {
    if (_busy) return;
    final oci = _mode == CreateMode.oci;
    if (oci) {
      final registries = ref.read(registriesProvider).value ?? const [];
      _form.splitImage(registries.map((r) => r.name), noTag: _form.tag);
    }
    setState(() {
      _tried = true;
      _failure = null;
      _made = null;
    });
    final allErrors = _errors();
    if (allErrors.isNotEmpty) {
      final steps = stepsFor(_mode, fromIso: _fromIso);
      final errorSteps = {
        for (final k in allErrors.keys) stepForErrorKey(k, _mode),
      };
      if (_step != CreateStep.review && !errorSteps.contains(_step)) {
        final first = steps.firstWhere(
          errorSteps.contains,
          orElse: () => steps.first,
        );
        _goTo(first);
      }
      return;
    }
    final where = _form.where!;
    final instance = (
      hostId: where.hostId,
      project: where.project,
      name: _form.name.trim(),
    );
    final fromIso = _fromIso;
    final request = oci
        ? _form.toRequest(extras: _extras)
        : fromIso
        ? _iso.toRequest(instance.name, _linux, extras: _extras)
        : _linux.toRequest(instance.name, _mode, extras: _extras);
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
        reason: _reauthReason(),
      );
      if (done && mounted) {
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
    if (options?.value case final value?) {
      _form.usePools(value.pools);
      _extras.useHost(value);
      if (_extras.profiles.isNotEmpty) {
        _linux.profile = _extras.profiles.first;
      }
    }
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
        _linux.useHost(images?.value ?? [?_linux.image], value);
        // Keep `extras.profiles` authoritative for the primary profile.
        if (_extras.profiles.isNotEmpty) {
          _linux.profile = _extras.profiles.first;
        }
      }
      _linux.useMode(_mode);
    }

    final steps = stepsFor(_mode, fromIso: fromIso);
    final current = steps.contains(_step) ? _step : steps.first;
    final stepIndex = steps.indexOf(current);

    final ready =
        oci ||
        hostId == null ||
        (fromIso
                ? storage?.value != null
                : _linux.local != null
                ? local?.value != null
                : images?.value != null) &&
            options?.value != null;
    final liveErrors = _errors();
    final errors = _tried ? liveErrors : const <String, String>{};
    final errorSteps = {
      for (final key in errors.keys) stepForErrorKey(key, _mode),
    };
    final completedSteps = _completedSteps(steps, liveErrors);
    final hostName = _picked(all)?.name;
    final summaries = {
      for (final s in steps)
        s: stepSummary(
          s,
          mode: _mode,
          fromIso: fromIso,
          form: _form,
          linux: _linux,
          iso: _iso,
          extras: _extras,
          hostName: hostName,
          readyToCreate: liveErrors.isEmpty && ready,
        ),
    };

    final expandCloudInit =
        current == CreateStep.setup && !oci && !fromIso && _linux.cloudInit;
    final contentMaxWidth = expandCloudInit ? Widths.pageWide : Widths.page;

    Widget stepBody() => switch (current) {
      CreateStep.basics => StepBasics(
        mode: _mode,
        form: _form,
        extras: _extras,
        hosts: hosts,
        projects: projects,
        options: options?.value,
        modeChanged: _modeChanged,
        errors: errors,
        onPickMode: _pickMode,
        onPickHost: _pickHost,
        onChanged: _changed,
      ),
      CreateStep.source => StepSource(
        mode: _mode,
        form: _form,
        linux: _linux,
        iso: _iso,
        host: _picked(all),
        where: _form.where,
        registries: registries,
        images: images,
        local: local,
        storage: storage,
        errors: errors,
        onPickSource: _pickSource,
        onChanged: _changed,
      ),
      CreateStep.resources => StepResources(
        mode: _mode,
        fromIso: fromIso,
        form: _form,
        linux: _linux,
        errors: errors,
        onChanged: _changed,
      ),
      CreateStep.network => StepNetwork(
        mode: _mode,
        where: _form.where,
        form: _form,
        linux: _linux,
        extras: _extras,
        options: options,
        errors: errors,
        onChanged: _changed,
      ),
      CreateStep.storage => StepStorage(
        mode: _mode,
        where: _form.where,
        form: _form,
        extras: _extras,
        options: options,
        errors: errors,
        onChanged: _changed,
      ),
      CreateStep.setup => StepSetup(
        mode: _mode,
        where: _form.where,
        form: _form,
        linux: _linux,
        errors: errors,
        onChanged: _changed,
        onSnippetBusy: (busy) {
          if (mounted) setState(() => _snippetBusy = busy);
        },
      ),
      CreateStep.advanced => StepAdvanced(
        mode: _mode,
        fromIso: fromIso,
        extras: _extras,
        errors: errors,
        onChanged: _changed,
      ),
      CreateStep.review => StepReview(
        mode: _mode,
        fromIso: fromIso,
        form: _form,
        linux: _linux,
        iso: _iso,
        extras: _extras,
        hostName: hostName,
        errors: errors,
        onJump: _goTo,
      ),
    };

    Widget stepHeader() => Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: Space.xs,
      children: [
        Text(
          'Step ${stepIndex + 1} of ${steps.length} · ${current.title(_mode)}',
          style: theme.textTheme.titleMedium,
        ),
        Text(
          current.subtitle(_mode, fromIso: fromIso),
          style: theme.textTheme.bodySmall?.copyWith(
            color: theme.colorScheme.onSurfaceVariant,
          ),
        ),
      ],
    );

    return PopScope(
      canPop: false,
      onPopInvokedWithResult: (popped, _) {
        if (!popped) context.go('/instances');
      },
      child: LayoutBuilder(
        builder: (context, box) {
          final wide = box.maxWidth >= Widths.page;
          final side = pageEdge(context);
          final low = box.maxHeight < _roomForBar;
          final isFirst = stepIndex == 0;
          final isLast = current == CreateStep.review;
          final canRun = !_busy && !_snippetBusy && ready;
          final bar = _bar(
            theme,
            errors,
            isFirst: isFirst,
            isLast: isLast,
            onBack: isFirst ? null : () => _goTo(steps[stepIndex - 1]),
            onNext: isLast ? null : () => _goTo(steps[stepIndex + 1]),
            onCreate: canRun && (isLast || _hasRequiredInputs) ? _create : null,
          );

          final body = wide && !low
              ? Row(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    SingleChildScrollView(
                      padding: EdgeInsets.fromLTRB(side, Space.sm, 0, Space.xl),
                      child: WizardStepRail(
                        steps: steps,
                        current: current,
                        mode: _mode,
                        summaries: summaries,
                        errorSteps: errorSteps,
                        completedSteps: completedSteps,
                        onSelect: _goTo,
                      ),
                    ),
                    const SizedBox(width: Space.xl),
                    Expanded(
                      child: SingleChildScrollView(
                        controller: _scroll,
                        padding: EdgeInsets.fromLTRB(
                          0,
                          Space.sm,
                          side,
                          Space.xl,
                        ),
                        child: Align(
                          alignment: Alignment.topLeft,
                          child: ConstrainedBox(
                            constraints: BoxConstraints(
                              maxWidth: contentMaxWidth,
                            ),
                            child: Column(
                              crossAxisAlignment: CrossAxisAlignment.stretch,
                              spacing: Space.lg,
                              children: [stepHeader(), stepBody()],
                            ),
                          ),
                        ),
                      ),
                    ),
                  ],
                )
              : SingleChildScrollView(
                  controller: _scroll,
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
                            constraints: BoxConstraints(
                              maxWidth: contentMaxWidth,
                            ),
                            child: Column(
                              crossAxisAlignment: CrossAxisAlignment.stretch,
                              spacing: Space.lg,
                              children: [
                                WizardStepBar(
                                  steps: steps,
                                  current: current,
                                  mode: _mode,
                                  errorSteps: errorSteps,
                                  completedSteps: completedSteps,
                                  onSelect: _goTo,
                                ),
                                Text(
                                  current.subtitle(_mode, fromIso: fromIso),
                                  style: theme.textTheme.bodySmall?.copyWith(
                                    color: theme.colorScheme.onSurfaceVariant,
                                  ),
                                ),
                                stepBody(),
                              ],
                            ),
                          ),
                        ),
                      ),
                      if (low) bar,
                    ],
                  ),
                );

          return Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              const PageHeader(title: 'Create instance'),
              Expanded(child: body),
              if (!low) bar,
            ],
          );
        },
      ),
    );
  }

  Set<CreateStep> _completedSteps(
    List<CreateStep> steps,
    Map<String, String> liveErrors,
  ) {
    final liveErrorSteps = {
      for (final key in liveErrors.keys) stepForErrorKey(key, _mode),
    };
    final done = <CreateStep>{};
    for (final step in steps) {
      if (step == CreateStep.review) continue;
      if (liveErrorSteps.contains(step)) continue;
      final isDone = switch (step) {
        CreateStep.basics => true,
        CreateStep.source => true,
        CreateStep.resources => _fromIso || _visited.contains(step),
        CreateStep.network ||
        CreateStep.storage ||
        CreateStep.setup ||
        CreateStep.advanced => _visited.contains(step),
        CreateStep.review => false,
      };
      if (isDone) done.add(step);
    }
    return done;
  }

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

  Widget _bar(
    ThemeData theme,
    Map<String, String> errors, {
    required bool isFirst,
    required bool isLast,
    required VoidCallback? onBack,
    required VoidCallback? onNext,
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
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          mainAxisSize: MainAxisSize.min,
          spacing: Space.md,
          children: [
            if (said.isNotEmpty)
              ConstrainedBox(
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
              crossAxisAlignment: WrapCrossAlignment.center,
              spacing: Space.sm,
              runSpacing: Space.sm,
              children: [
                TextButton(
                  key: const ValueKey('cancel'),
                  onPressed: () => context.go('/instances'),
                  child: const Text('Cancel'),
                ),
                if (!isFirst)
                  OutlinedButton(
                    key: const ValueKey('wizard-back'),
                    onPressed: _busy ? null : onBack,
                    child: const Text('Back'),
                  ),
                if (!isLast) ...[
                  OutlinedButton(
                    key: const ValueKey('submit'),
                    onPressed: onCreate,
                    child: const Text('Create'),
                  ),
                  FilledButton(
                    key: const ValueKey('wizard-next'),
                    onPressed: _busy ? null : onNext,
                    child: const Text('Next'),
                  ),
                ] else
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
    );
  }

  HostSummary? _picked(List<HostSummary> hosts) =>
      hosts.where((h) => h.id == _form.hostId).firstOrNull;
}
