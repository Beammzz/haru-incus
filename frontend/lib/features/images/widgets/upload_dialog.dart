import 'dart:async';

import 'package:dio/dio.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/app_messenger.dart';
import '../../../core/form_fields.dart';
import '../../../core/format.dart';
import '../../../core/jobs.dart';
import '../../../core/reauth.dart';
import '../../../core/tokens.dart';
import '../../files/data/device_files.dart';
import '../../files/widgets/transfer_dialog.dart';
import '../../instances/data/instance_view.dart' show defaultProject;
import '../../projects/providers/projects_provider.dart';
import '../../storage/data/storage_view.dart' show uploadTime;
import '../../updates/widgets/start_from_dialog.dart' show Problem;
import '../data/image_view.dart';
import '../providers/images_provider.dart';

/// Sends an image of one of [hosts] from this device: one file, or its
/// metadata and its disk. The app stays open until the hub has all of it; then
/// the host makes the image, which can be left to Tasks.
class UploadImageDialog extends ConsumerStatefulWidget {
  const UploadImageDialog(this.hosts, {super.key});

  final List<HostSummary> hosts;

  @override
  ConsumerState<UploadImageDialog> createState() => _UploadImageDialogState();
}

enum _Step { form, sending, making }

class _UploadImageDialogState extends ConsumerState<UploadImageDialog> {
  late String _host = widget.hosts.first.id;
  String _project = defaultProject;
  String _name = '';
  String _description = '';
  bool _two = false;
  DeviceFile? _file;
  DeviceFile? _metadata;
  DeviceFile? _disk;

  /// Of two files: whether the second is a VM's disk. Null: as its name says.
  bool? _vm;

  /// Errors show once Upload was pressed.
  bool _tried = false;
  _Step _step = _Step.form;

  /// Why the last upload, or the job after it, failed.
  Object? _problem;

  bool get _isVm =>
      _vm ?? (_disk?.name.contains(RegExp(r'\.(qcow2|img|raw)$')) ?? false);

  List<DeviceFile>? get _files => _two
      ? switch ((_metadata, _disk)) {
          (final metadata?, final disk?) => [metadata, disk],
          _ => null,
        }
      : switch (_file) {
          final file? => [file],
          null => null,
        };

  Future<void> _choose(void Function(DeviceFile file) take) async {
    final picked = await ref.read(deviceFilesProvider).pick();
    if (!mounted || picked.isEmpty) return;
    setState(() {
      take(picked.first);
      _problem = null;
    });
  }

  String? _nameError(List<LocalImage> images) {
    final name = _name.trim();
    if (aliasError(name) case final why?) return why;
    final taken = images.any(
      (image) => image.project == _project && image.aliases.contains(name),
    );
    return taken ? 'There is already an image with this name.' : null;
  }

  String? get _filesError =>
      _files == null ? (_two ? 'Pick both files.' : 'Pick a file.') : null;

  String _endpoint() {
    final description = _description.trim();
    final query = {
      if (_project != defaultProject) 'project': _project,
      if (description.isNotEmpty) 'description': description,
      if (_two) 'vm': '$_isVm',
      if (_two) 'metadata_size': '${_metadata!.size}',
    };
    return '/api/v1/hosts/${Uri.encodeComponent(_host)}/local-image-uploads/'
        '${Uri.encodeComponent(_name.trim())}'
        '${query.isEmpty ? '' : '?${Uri(queryParameters: query).query}'}';
  }

  Future<void> _upload() async {
    if (_step != _Step.form) return;
    final images = ref.read(imagesProvider(_host)).value ?? const [];
    setState(() {
      _tried = true;
      _problem = null;
    });
    if (_nameError(images) != null ||
        descriptionError(_description.trim()) != null ||
        _filesError != null) {
      return;
    }
    final name = _name.trim();
    final device = ref.read(deviceFilesProvider);
    final auth = ref.read(apiProvider).auth;
    // Alive before the upload, so its `job.updated` isn't missed.
    final jobs = ref.read(jobsProvider.notifier);
    final messenger = ScaffoldMessenger.of(context);
    final say = failureSayer(context);
    final route = ModalRoute.of(context)!;
    final files = _files!;
    final endpoint = _endpoint();
    var started = false;
    var sentAll = false;
    var sent = false;
    Object? answer;
    setState(() => _step = _Step.sending);
    try {
      await withFreshCode(context, ref, () async {
        // Asked before gigabytes go out: the hub refuses at once, and a
        // browser that is still sending may not hear why.
        final me = await auth.getMe();
        if (!me.fresh) {
          throw const HubError('reauth_required', 'Enter a new code first.');
        }
        if (!mounted) return;
        final send = device.sendParts(
          files,
          endpoint,
          onAnswer: (it) => answer = it,
        );
        started = true;
        sent = await runTransfer(
          context,
          'Uploading $name',
          (onProgress, cancel) => send((done, total) {
            if (total > 0 && done >= total) sentAll = true;
            onProgress(done, total);
          }, cancel),
          ask: true,
        );
      }, reason: 'An image can hold anything, so uploading one needs a code.');
    } on Object catch (error) {
      if (mounted) {
        setState(() {
          _step = _Step.form;
          _problem = started ? _whyNot(error, sentAll: sentAll) : error;
        });
      }
      return;
    }
    if (!mounted) return;
    if (!sent) {
      setState(() {
        _step = _Step.form;
        // Stopped, but the host may have had all of it by then.
        if (sentAll) {
          _problem = const HubError(
            'stopped',
            'Stopped after the whole file was sent. Look in the list before '
                'you upload it again.',
          );
        }
      });
      return;
    }
    // Not one that is closing: a pop then would take the page with it.
    void close() {
      if (route.isCurrent) {
        route.navigator!.pop();
      } else if (route.isActive) {
        route.navigator!.removeRoute(route);
      }
    }

    void done() =>
        messenger.showSnackBar(SnackBar(content: Text('Uploaded $name.')));

    final jobId = switch (answer) {
      {'job_id': final String id} => id,
      _ => null,
    };
    if (jobId == null) {
      close();
      done();
      return;
    }
    setState(() => _step = _Step.making);
    try {
      await jobs.follow(jobId);
      close();
      done();
    } on Object catch (error) {
      if (mounted && route.isActive) {
        setState(() {
          _step = _Step.form;
          _problem = error;
        });
      } else {
        say('Upload $name: ${errorMessage(error)}');
      }
    }
  }

  /// The hub's reason, unless the line broke or the hub gave up waiting.
  static Object _whyNot(Object error, {required bool sentAll}) {
    final status = error is DioException ? error.response?.statusCode : null;
    if (errorCode(error) != null && status != 408) return error;
    return HubError(
      'stopped',
      sentAll
          ? 'The connection was lost after the whole file was sent. Look in '
                'the list before you upload it again.'
          // A browser can lose a refusal it got while it was still sending.
          : 'The upload stopped. Nothing was kept. The host may have too '
                'little room for it, or its agent may be too old.',
    );
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final muted = TextStyle(color: theme.colorScheme.onSurfaceVariant);
    final images =
        ref.watch(imagesProvider(_host)).value ?? const <LocalImage>[];
    final separate = [
      for (final project
          in ref.watch(projectsProvider(_host)).value ?? const <ProjectInfo>[])
        if (project.separate) project.name,
    ];
    // What is uploaded to another lands in `default`.
    final projects = {
      defaultProject,
      for (final image in images) image.project,
      ...separate,
      _project,
    };
    final enabled = _step == _Step.form;
    final files = _files;
    final size = (_two ? [_metadata, _disk] : [_file]).nonNulls.fold(
      0,
      (sum, file) => sum + file.size,
    );
    // Not while it goes: its own name is then soon taken.
    final nameError = (_tried || _name.isNotEmpty) && enabled
        ? _nameError(images)
        : null;
    return PopScope(
      canPop: _step != _Step.sending,
      child: AlertDialog(
        title: const Text('Upload image'),
        scrollable: true,
        content: SizedBox(
          width: Widths.dialog,
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            spacing: Space.md,
            children: [
              DropdownButtonFormField<String>(
                key: const ValueKey('image-host'),
                initialValue: _host,
                isExpanded: true,
                decoration: fieldDecoration('Host', null),
                items: [
                  for (final host in widget.hosts)
                    DropdownMenuItem(
                      value: host.id,
                      child: Text(host.name, overflow: TextOverflow.ellipsis),
                    ),
                ],
                onChanged: enabled
                    ? (id) => setState(() {
                        _host = id!;
                        _project = defaultProject;
                        _problem = null;
                      })
                    : null,
              ),
              if (projects.length > 1)
                DropdownButtonFormField<String>(
                  key: ValueKey('image-project:$_host'),
                  initialValue: _project,
                  isExpanded: true,
                  decoration: fieldDecoration('Project', null),
                  items: [
                    for (final name in projects)
                      DropdownMenuItem(
                        value: name,
                        child: Text(name, overflow: TextOverflow.ellipsis),
                      ),
                  ],
                  onChanged: enabled
                      ? (name) => setState(() => _project = name!)
                      : null,
                ),
              SegmentedButton<bool>(
                key: const ValueKey('image-form'),
                showSelectedIcon: false,
                segments: const [
                  ButtonSegment(value: false, label: Text('One file')),
                  ButtonSegment(value: true, label: Text('Two files')),
                ],
                selected: {_two},
                onSelectionChanged: enabled
                    ? (two) => setState(() {
                        _two = two.single;
                        _tried = false;
                        _problem = null;
                      })
                    : null,
              ),
              if (_two) ...[
                ..._pick(
                  'image-metadata',
                  'Choose metadata file',
                  _metadata,
                  enabled,
                  (file) => _metadata = file,
                ),
                ..._pick(
                  'image-disk',
                  'Choose root file system or VM disk',
                  _disk,
                  enabled,
                  (file) => _disk = file,
                ),
                SegmentedButton<bool>(
                  key: const ValueKey('image-disk-kind'),
                  showSelectedIcon: false,
                  segments: const [
                    ButtonSegment(value: false, label: Text('Container')),
                    ButtonSegment(value: true, label: Text('VM')),
                  ],
                  selected: {_isVm},
                  onSelectionChanged: enabled
                      ? (vm) => setState(() => _vm = vm.single)
                      : null,
                ),
              ] else
                ..._pick(
                  'image-file',
                  'Choose file',
                  _file,
                  enabled,
                  (file) => _file = file,
                ),
              if (_tried && enabled)
                if (_filesError case final why?)
                  Text(why, style: TextStyle(color: theme.colorScheme.error)),
              if (files != null) Text(uploadTime(size), style: muted),
              Text('It has to stay open.', style: muted),
              TextFormField(
                key: const ValueKey('image-name'),
                enabled: enabled,
                autocorrect: false,
                enableSuggestions: false,
                decoration: fieldDecoration('Name', nameError),
                onChanged: (text) => setState(() => _name = text),
              ),
              TextFormField(
                key: const ValueKey('image-description'),
                enabled: enabled,
                decoration: fieldDecoration(
                  'Description',
                  descriptionError(_description.trim()),
                ),
                onChanged: (text) => setState(() => _description = text),
              ),
              if (_problem case final problem?) Problem(problem),
              if (_step == _Step.making) ...[
                const Text(
                  'The host is making the image. You can close this; Tasks '
                  'says how it ends.',
                ),
                const LinearProgressIndicator(),
              ],
            ],
          ),
        ),
        actions: [
          TextButton(
            onPressed: _step == _Step.sending
                ? null
                : () => Navigator.pop(context),
            child: Text(_step == _Step.making ? 'Close' : 'Cancel'),
          ),
          FilledButton(
            key: const ValueKey('confirm'),
            onPressed: enabled ? _upload : null,
            child: const Text('Upload'),
          ),
        ],
      ),
    );
  }

  List<Widget> _pick(
    String key,
    String label,
    DeviceFile? file,
    bool enabled,
    void Function(DeviceFile file) take,
  ) => [
    Align(
      alignment: Alignment.centerLeft,
      child: OutlinedButton(
        key: ValueKey(key),
        onPressed: enabled ? () => unawaited(_choose(take)) : null,
        child: Text(label),
      ),
    ),
    if (file != null)
      Text('${file.name} · ${formatBytes(file.size)}', style: codeStyle),
  ];
}
