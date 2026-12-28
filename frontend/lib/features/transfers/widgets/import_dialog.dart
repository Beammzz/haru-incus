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
import '../../create/providers/create_provider.dart' show hostOptionsProvider;
import '../../files/data/device_files.dart';
import '../../files/widgets/transfer_dialog.dart';
import '../../instances/data/instance_view.dart';
import '../../instances/providers/instances_provider.dart';
import '../../projects/providers/projects_provider.dart';
import '../../storage/data/storage_view.dart' show uploadTime;
import '../../updates/widgets/start_from_dialog.dart' show Problem;
import '../data/transfer_form.dart';

/// Makes an instance on one of [hosts] of an exported one on this device. The
/// app stays open until the hub has all of it; then the host makes the
/// instance, which can be left to Tasks.
class ImportDialog extends ConsumerStatefulWidget {
  const ImportDialog(this.hosts, {super.key});

  final List<HostSummary> hosts;

  @override
  ConsumerState<ImportDialog> createState() => _ImportDialogState();
}

enum _Step { form, sending, making }

class _ImportDialogState extends ConsumerState<ImportDialog> {
  late String _host = widget.hosts.first.id;
  String _project = defaultProject;
  String _name = '';

  /// The picked one; else, or once it isn't offered, the first.
  String? _pool;
  DeviceFile? _file;

  /// Errors show once Import was pressed.
  bool _tried = false;
  _Step _step = _Step.form;

  /// Why the last upload, or the job after it, failed.
  Object? _problem;

  Future<void> _choose() async {
    final picked = await ref.read(deviceFilesProvider).pick();
    if (!mounted || picked.isEmpty) return;
    setState(() {
      _file = picked.first;
      _problem = null;
    });
  }

  /// The hub checks it too, but a browser that is still sending can lose that.
  String? _nameError() {
    final name = _name.trim();
    if (instanceNameError(name) case final why?) return why;
    final there = (hostId: _host, project: _project, name: name);
    final listed = ref.read(instancesProvider).value ?? const [];
    return listed.any((i) => i.ref == there)
        ? 'There is already an instance with this name.'
        : null;
  }

  Future<void> _import(String? pool) async {
    if (_step != _Step.form) return;
    final file = _file;
    setState(() {
      _tried = true;
      _problem = null;
    });
    if (_nameError() != null || pool == null || file == null) return;
    final name = _name.trim();
    final device = ref.read(deviceFilesProvider);
    // Alive before the upload, so its `job.updated` isn't missed.
    final jobs = ref.read(jobsProvider.notifier);
    final messenger = ScaffoldMessenger.of(context);
    final say = failureSayer(context);
    final route = ModalRoute.of(context)!;
    final endpoint = importEndpoint((
      hostId: _host,
      project: _project,
      name: name,
    ), pool);
    var sentAll = false;
    var sent = false;
    Object? answer;
    setState(() => _step = _Step.sending);
    try {
      // Asked before gigabytes go out: the hub refuses at once, and a browser
      // that is still sending may not hear why.
      final fresh = await ensureFresh(
        context,
        ref,
        reason: 'A file can carry any setting, so importing one needs a code.',
      );
      if (fresh && mounted) {
        final send = device.sendParts(
          [file],
          endpoint,
          onAnswer: (it) => answer = it,
        );
        sent = await runTransfer(
          context,
          'Uploading $name',
          (onProgress, cancel) => send((done, total) {
            if (total > 0 && done >= total) sentAll = true;
            onProgress(done, total);
          }, cancel),
          ask: true,
        );
      }
    } on Object catch (error) {
      if (mounted) {
        setState(() {
          _step = _Step.form;
          _problem = _whyNot(error, sentAll: sentAll);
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
                'you import it again.',
          );
        }
      });
      return;
    }
    // Not one that is closing: a pop then would take the page with it.
    void done() {
      if (route.isCurrent) {
        route.navigator!.pop();
      } else if (route.isActive) {
        route.navigator!.removeRoute(route);
      }
      messenger.showSnackBar(SnackBar(content: Text('Imported $name.')));
    }

    setState(() => _step = _Step.making);
    try {
      if (answer case {'job_id': final String id}) await jobs.follow(id);
      done();
    } on Object catch (error) {
      if (mounted && route.isActive) {
        setState(() {
          _step = _Step.form;
          _problem = error;
        });
      } else {
        say('Import $name: ${errorMessage(error)}');
      }
    }
  }

  /// The hub's reason, unless the line broke or the hub gave up waiting.
  static Object _whyNot(Object error, {required bool sentAll}) {
    if (error is! DioException) return error;
    final status = error.response?.statusCode;
    if (errorCode(error) != null && status != 408) return error;
    return HubError(
      'stopped',
      sentAll
          ? 'The connection was lost after the whole file was sent. Look in '
                'the list before you import it again.'
          // A browser can lose a refusal it got while it was still sending.
          : 'The upload stopped. Nothing was kept. The host may have too '
                'little room for it, or its agent may be too old.',
    );
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final muted = TextStyle(color: theme.colorScheme.onSurfaceVariant);
    ref.watch(instancesProvider);
    final projects = [
      for (final project
          in ref.watch(projectsProvider(_host)).value ?? const <ProjectInfo>[])
        project.name,
    ];
    final options = ref.watch(
      hostOptionsProvider((hostId: _host, project: _project)),
    );
    final pools = options.value?.pools ?? const <String>[];
    final pool = pools.contains(_pool) ? _pool : pools.firstOrNull;
    final enabled = _step == _Step.form;
    final file = _file;
    return PopScope(
      canPop: _step != _Step.sending,
      child: AlertDialog(
        title: const Text('Import instance'),
        scrollable: true,
        content: SizedBox(
          width: Widths.dialog,
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            spacing: Space.md,
            children: [
              DropdownButtonFormField<String>(
                key: const ValueKey('import-host'),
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
                  key: ValueKey('import-project:$_host'),
                  initialValue: _project,
                  isExpanded: true,
                  decoration: fieldDecoration('Project', null),
                  items: [
                    for (final name in projects)
                      DropdownMenuItem(value: name, child: Text(name)),
                  ],
                  onChanged: enabled
                      ? (name) => setState(() => _project = name!)
                      : null,
                ),
              Align(
                alignment: Alignment.centerLeft,
                child: OutlinedButton(
                  key: const ValueKey('import-file'),
                  onPressed: enabled ? () => unawaited(_choose()) : null,
                  child: const Text('Choose file'),
                ),
              ),
              if (file != null)
                Text(
                  '${file.name} · ${formatBytes(file.size)}',
                  style: codeStyle,
                ),
              if (_tried && enabled && file == null)
                Text(
                  'Pick a file.',
                  style: TextStyle(color: theme.colorScheme.error),
                ),
              if (file != null) Text(uploadTime(file.size), style: muted),
              Text('It has to stay open.', style: muted),
              TextFormField(
                key: const ValueKey('import-name'),
                enabled: enabled,
                autocorrect: false,
                enableSuggestions: false,
                decoration: fieldDecoration(
                  'Name',
                  // Not while it goes: the name is then soon taken.
                  enabled && (_tried || _name.isNotEmpty) ? _nameError() : null,
                ),
                onChanged: (text) => setState(() => _name = text),
              ),
              DropdownButtonFormField<String>(
                key: ValueKey('import-pool:$_host:$_project:$pool'),
                initialValue: pool,
                isExpanded: true,
                decoration: fieldDecoration('Pool', null),
                items: [
                  for (final name in pools)
                    DropdownMenuItem(value: name, child: Text(name)),
                ],
                onChanged: enabled
                    ? (name) => setState(() => _pool = name)
                    : null,
              ),
              const Text(
                'Volumes and host ports named in the file are used shared with '
                'whatever already uses them. The instance is left stopped, with '
                'its autostart off. The host needs the space twice for a '
                'moment.',
              ),
              if (options.error case final error? when !options.isLoading)
                Problem(error),
              if (_problem case final problem?) Problem(problem),
              if (_step == _Step.making) ...[
                const Text(
                  'The host is making the instance. You can close this; Tasks '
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
            onPressed: enabled ? () => _import(pool) : null,
            child: const Text('Import'),
          ),
        ],
      ),
    );
  }
}
