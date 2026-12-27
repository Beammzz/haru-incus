import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../core/ansi.dart';
import '../../../../core/api.dart';
import '../../../../core/theme.dart';
import '../../../../core/tokens.dart';
import '../../data/instance_view.dart';
import 'detail_placeholder.dart';

/// The console log. Read when opened and on Refresh only, never on events:
/// reading a log can raise an event itself, and that would loop.
class LogTab extends ConsumerStatefulWidget {
  const LogTab({super.key, required this.instance, required this.online});

  final InstanceRef instance;

  /// Whether the host is.
  final bool online;

  @override
  ConsumerState<LogTab> createState() => _LogTabState();
}

class _LogTabState extends ConsumerState<LogTab> {
  String? _text;
  bool _truncated = false;
  Object? _error;
  bool _loading = false;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    if (_loading) return;
    setState(() {
      _loading = true;
      _error = null;
    });
    try {
      final log = await ref
          .read(apiProvider)
          .instances
          .getInstanceLog(
            host: widget.instance.hostId,
            project: widget.instance.queryProject,
            name: widget.instance.name,
          );
      if (!mounted) return;
      setState(() {
        _text = stripAnsi(log.text).trimRight();
        _truncated = log.truncated;
      });
    } on Object catch (error) {
      if (mounted) setState(() => _error = error);
    } finally {
      if (mounted) setState(() => _loading = false);
    }
  }

  Future<void> _copy(String text) async {
    final messenger = ScaffoldMessenger.of(context);
    await Clipboard.setData(ClipboardData(text: text));
    messenger.showSnackBar(const SnackBar(content: Text('Copied')));
  }

  @override
  Widget build(BuildContext context) {
    final text = _text;
    if (text == null) {
      return DetailPlaceholder(
        what: 'Logs',
        online: widget.online || _loading,
        error: _error,
        onRetry: _load,
      );
    }
    final muted = TextStyle(
      color: Theme.of(context).colorScheme.onSurfaceVariant,
    );
    return Padding(
      padding: EdgeInsets.fromLTRB(
        pageEdge(context),
        Space.sm,
        pageEdge(context),
        pageEdge(context),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Row(
            children: [
              Expanded(
                child: Text(
                  _error != null
                      ? errorMessage(_error!)
                      : _truncated
                      ? 'Only the last 256 KiB.'
                      : '',
                  style: muted,
                ),
              ),
              IconButton(
                key: const ValueKey('log-copy'),
                tooltip: 'Copy',
                icon: const Icon(Icons.copy),
                onPressed: text.isEmpty ? null : () => _copy(text),
              ),
              IconButton(
                key: const ValueKey('log-refresh'),
                tooltip: 'Refresh',
                icon: const Icon(Icons.refresh),
                onPressed: widget.online && !_loading ? _load : null,
              ),
            ],
          ),
          Expanded(
            child: Card(
              color: Console.background,
              child: text.isEmpty
                  ? const Center(
                      child: Text(
                        'The log is empty.',
                        style: TextStyle(color: Console.text),
                      ),
                    )
                  : _Lines(text.split('\n')),
            ),
          ),
        ],
      ),
    );
  }
}

/// The lines, scrolled to the end; only those on screen are laid out.
class _Lines extends StatelessWidget {
  const _Lines(this.lines);

  final List<String> lines;

  @override
  Widget build(BuildContext context) => Align(
    alignment: Alignment.topLeft,
    child: SelectionArea(
      child: ListView.builder(
        // Built from the end, so it starts there.
        reverse: true,
        shrinkWrap: true,
        padding: const EdgeInsets.all(Space.md),
        itemCount: lines.length,
        itemBuilder: (_, i) => Text(
          lines[lines.length - 1 - i],
          style: codeStyle.copyWith(color: Console.text),
        ),
      ),
    ),
  );
}
