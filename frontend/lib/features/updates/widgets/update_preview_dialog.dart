import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/ansi.dart';
import '../../../core/api.dart';
import '../../../core/reauth.dart';
import '../data/update_view.dart';
import '../providers/updates_provider.dart';
import 'input_changes.dart';
import 'log_box.dart';

/// Shows what an update of [host] would change, build and download, and then
/// offers to start it, unless [previewOnly].
Future<void> showUpdatePreviewDialog(
  BuildContext context,
  WidgetRef ref,
  HostUpdateSummary host,
  UpdateScope scope, {
  bool previewOnly = false,
}) => showDialog<void>(
  context: context,
  builder: (_) => _PreviewDialog(
    host: host,
    scope: scope,
    previewOnly: previewOnly,
    // Read here, so that a kept one is there from the first frame on.
    known: ref.read(
      updatePreviewCacheProvider,
    )[(hostId: host.hostId, scope: scope)],
  ),
);

class _PreviewDialog extends ConsumerStatefulWidget {
  const _PreviewDialog({
    required this.host,
    required this.scope,
    required this.previewOnly,
    required this.known,
  });

  final HostUpdateSummary host;
  final UpdateScope scope;
  final bool previewOnly;
  final UpdatePreview? known;

  @override
  ConsumerState<_PreviewDialog> createState() => _PreviewDialogState();
}

class _PreviewDialogState extends ConsumerState<_PreviewDialog> {
  late UpdatePreview? _preview = widget.known;
  Object? _error;

  bool _starting = false;
  Object? _startError;

  @override
  void initState() {
    super.initState();
    if (_preview == null) _load();
  }

  Future<void> _load() async {
    setState(() => _error = _startError = null);
    try {
      final preview = await ref.read(updatePreviewCacheProvider.notifier).load((
        hostId: widget.host.hostId,
        scope: widget.scope,
      ));
      if (mounted) setState(() => _preview = preview);
    } on Object catch (error) {
      if (mounted) setState(() => _error = error);
    }
  }

  Future<void> _start() async {
    final host = widget.host;
    final updates = ref.read(updatesProvider.notifier);
    setState(() {
      _starting = true;
      _startError = null;
    });
    var started = false;
    Object? failure;
    try {
      started = await withFreshCode(
        context,
        ref,
        () => updates.start(host.hostId, widget.scope),
        reason: 'An update rebuilds ${host.hostName} and switches it over.',
      );
    } on Object catch (error) {
      failure = error;
    }
    if (!mounted) return;
    if (started) return Navigator.pop(context);
    setState(() {
      _starting = false;
      _startError = failure;
    });
  }

  @override
  Widget build(BuildContext context) {
    final preview = _preview;
    final error = _error;
    final name = widget.host.hostName;
    return PopScope(
      // Else nobody hears why it didn't start.
      canPop: !_starting,
      child: AlertDialog(
        title: Text(
          widget.previewOnly
              ? 'Preview of ${widget.scope.what} on $name'
              : '${widget.scope.action} on $name?',
        ),
        scrollable: true,
        content: SizedBox(
          width: 560,
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            spacing: 12,
            children: [
              if (preview != null)
                _Preview(preview)
              else if (error != null) ...[
                const Text("Couldn't find out what the update would do:"),
                _Problem(error),
              ] else ...[
                const Text(
                  'Looking up what would be built and downloaded. This can '
                  'take a few minutes.',
                ),
                const LinearProgressIndicator(),
              ],
              if (_startError case final error?) _Problem(error),
            ],
          ),
        ),
        actions: [
          TextButton(
            key: const ValueKey('close-preview'),
            onPressed: _starting ? null : () => Navigator.pop(context),
            child: Text(widget.previewOnly ? 'Close' : 'Cancel'),
          ),
          if (error != null)
            TextButton(
              key: const ValueKey('retry-preview'),
              onPressed: _starting ? null : _load,
              child: const Text('Retry'),
            ),
          if (!widget.previewOnly)
            if (error != null)
              FilledButton(
                key: const ValueKey('proceed-anyway'),
                onPressed: _starting ? null : _start,
                child: const Text('Proceed anyway'),
              )
            else if (preview != null)
              FilledButton(
                key: const ValueKey('confirm-update'),
                onPressed: _starting ? null : _start,
                child: Text(widget.scope.action),
              ),
        ],
      ),
    );
  }
}

class _Problem extends StatelessWidget {
  const _Problem(this.error);

  final Object error;

  @override
  Widget build(BuildContext context) => Semantics(
    liveRegion: true,
    child: Text(
      errorMessage(error),
      style: TextStyle(color: Theme.of(context).colorScheme.error),
    ),
  );
}

class _Preview extends StatelessWidget {
  const _Preview(this.preview);

  final UpdatePreview preview;

  /// More than this start folded.
  static const _few = 20;

  @override
  Widget build(BuildContext context) {
    final inputs = [
      for (final input in preview.inputs)
        if (input.updateAvailable) input,
    ];
    final build = preview.toBuild;
    final fetch = preview.toFetch;
    final sizes = [
      ?preview.downloadSize,
      if (preview.unpackedSize case final size?) '$size unpacked',
    ];
    final output = stripAnsi(preview.rawOutput).trimRight();
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 8,
      children: [
        if (inputs.isEmpty)
          const Text('No input changes.')
        else
          InputChanges(inputs),
        if (build.isEmpty)
          const Text('Nothing to build on the host.')
        else
          _Fold(
            title: 'To build on the host (${build.length})',
            open: build.length <= _few,
            child: SelectableText(build.join('\n')),
          ),
        if (fetch.isEmpty)
          const Text('Nothing to download.')
        else
          _Fold(
            title: 'To download (${fetch.length})',
            subtitle: sizes.isEmpty ? null : sizes.join(', '),
            child: SelectableText(fetch.join('\n')),
          ),
        if (output.isNotEmpty)
          _Fold(title: 'Full output', child: LogText(output)),
      ],
    );
  }
}

/// A heading that shows [child] when tapped.
class _Fold extends StatelessWidget {
  const _Fold({
    required this.title,
    this.subtitle,
    this.open = false,
    required this.child,
  });

  final String title;
  final String? subtitle;
  final bool open;
  final Widget child;

  @override
  Widget build(BuildContext context) => ExpansionTile(
    title: Text(title),
    subtitle: subtitle == null ? null : Text(subtitle!),
    initiallyExpanded: open,
    tilePadding: EdgeInsets.zero,
    childrenPadding: const EdgeInsets.only(bottom: 8),
    expandedCrossAxisAlignment: CrossAxisAlignment.stretch,
    shape: const Border(),
    children: [child],
  );
}
