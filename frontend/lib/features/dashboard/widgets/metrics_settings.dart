import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/choice.dart';
import '../../../core/confirm.dart';
import '../../../core/format.dart';
import '../../../core/reauth.dart';
import '../../../core/session.dart';
import '../../../core/token_dialog.dart';
import '../../../core/tokens.dart';
import '../data/scrape_config.dart';
import '../providers/dashboard_providers.dart';

/// How long the history of the graphs is kept, and the export for Prometheus:
/// what is in the box "Metrics" of the settings.
class MetricsSettingsRows extends ConsumerStatefulWidget {
  const MetricsSettingsRows({super.key});

  @override
  ConsumerState<MetricsSettingsRows> createState() =>
      _MetricsSettingsRowsState();
}

class _MetricsSettingsRowsState extends ConsumerState<MetricsSettingsRows> {
  bool _busy = false;

  MetricsSettingsController get _settings =>
      ref.read(metricsSettingsProvider.notifier);

  void _say(String text) {
    if (!mounted) return;
    ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(text)));
  }

  /// One thing at a time; a failure is said, and nothing has changed then.
  Future<void> _do(Future<void> Function() body) async {
    if (_busy) return;
    setState(() => _busy = true);
    try {
      await body();
    } on Object catch (error) {
      _say('Not changed: ${errorMessage(error)}');
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _keep(MetricsSettings now, int days) => _do(() async {
    if (days == now.keepDays) return;
    if (days < now.keepDays &&
        !await confirm(
          context,
          title: 'Keep only $days days?',
          text: 'What is older is deleted now.',
          action: 'Delete it',
        )) {
      return;
    }
    await _settings.change(keepDays: days);
  });

  Future<void> _export(MetricsSettings now, bool on) => _do(() async {
    final done = await withFreshCode(
      context,
      ref,
      () => _settings.change(export: on),
      reason: 'Whoever has the token can read the names and use of every host.',
    );
    if (done && on && !now.hasToken) await _makeToken();
  });

  Future<void> _newToken() => _do(() async {
    final sure = await confirm(
      context,
      title: 'Make a new token?',
      text: 'The one Prometheus uses now stops working.',
      action: 'New token',
    );
    if (sure) await _makeToken();
  });

  Future<void> _makeToken() async {
    if (!mounted) return;
    String? token;
    await withFreshCode(
      context,
      ref,
      () async => token = await _settings.newToken(),
    );
    if (token != null && mounted) {
      await showToken(context, token!, title: 'Token for Prometheus');
    }
  }

  Future<void> _copyConfig() async {
    final hub = Uri.parse(
      ref.read(sessionProvider).serverUrl ?? ref.read(webOriginProvider),
    );
    await Clipboard.setData(ClipboardData(text: scrapeConfig(hub)));
    _say('Copied. Put the token in it.');
  }

  @override
  Widget build(BuildContext context) {
    final settings = ref.watch(metricsSettingsProvider);
    final now = settings.value;
    if (now == null) {
      return ListTile(
        title: Text(
          settings.hasError
              ? "Couldn't load: ${errorMessage(settings.error!)}"
              : 'Loading…',
        ),
      );
    }
    final lastRead = now.lastReadAt;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        ListTile(
          leading: const Icon(Icons.history),
          title: const Text('Keep history'),
          subtitle: const Text(
            'Every 15 seconds for a day, then averages and highest values of '
            '5 minutes',
          ),
          trailing: SizedBox(
            width: _choiceWidth,
            child: Choice<int>(
              key: const ValueKey('keep-days'),
              value: now.keepDays,
              items: {
                for (final days in {7, 30, 90, now.keepDays})
                  days: '$days days',
              },
              onChanged: (days) => _keep(now, days),
            ),
          ),
        ),
        const Divider(),
        SwitchListTile(
          key: const ValueKey('metrics-export'),
          secondary: const Icon(Icons.output),
          title: const Text('Prometheus export'),
          subtitle: Text(
            !now.prometheus
                ? 'The Dashboard works without it'
                : lastRead == null
                ? 'At /metrics, not read since the hub started'
                : 'At /metrics, last read ${ago(lastRead)}',
          ),
          value: now.prometheus,
          onChanged: _busy ? null : (on) => _export(now, on),
        ),
        if (now.prometheus)
          Padding(
            padding: const EdgeInsets.fromLTRB(Space.lg, 0, Space.lg, Space.lg),
            child: Wrap(
              spacing: Space.sm,
              runSpacing: Space.sm,
              children: [
                OutlinedButton.icon(
                  onPressed: _copyConfig,
                  icon: const Icon(Icons.copy),
                  label: const Text('Copy scrape config'),
                ),
                OutlinedButton.icon(
                  onPressed: _busy ? null : _newToken,
                  icon: const Icon(Icons.key_outlined),
                  label: const Text('New token'),
                ),
              ],
            ),
          ),
      ],
    );
  }

  static const _choiceWidth = 112.0;
}
