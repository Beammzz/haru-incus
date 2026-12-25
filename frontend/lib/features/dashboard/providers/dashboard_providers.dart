import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/session.dart';

/// What the Dashboard shows, as last chosen.
class DashboardView {
  const DashboardView({
    this.range = HostMetricsRange.field24h,
    this.hostId,
    this.table = false,
    this.allHosts = false,
    this.byMemory = false,
  });

  final HostMetricsRange range;

  /// Only this host.
  final String? hostId;

  /// Numbers instead of graphs.
  final bool table;

  /// Every host rather than the busiest ones.
  final bool allHosts;

  /// The top instances by memory rather than by CPU.
  final bool byMemory;

  DashboardView copyWith({
    HostMetricsRange? range,
    String? Function()? hostId,
    bool? table,
    bool? allHosts,
    bool? byMemory,
  }) => DashboardView(
    range: range ?? this.range,
    hostId: hostId == null ? this.hostId : hostId(),
    table: table ?? this.table,
    allHosts: allHosts ?? this.allHosts,
    byMemory: byMemory ?? this.byMemory,
  );
}

/// Kept while the app is open, so that a look at a host leads back to the same.
class DashboardViewController extends Notifier<DashboardView> {
  @override
  DashboardView build() {
    ref.watch(sessionEpochProvider);
    return const DashboardView();
  }

  void change(DashboardView Function(DashboardView) f) => state = f(state);
}

final dashboardViewProvider =
    NotifierProvider<DashboardViewController, DashboardView>(
      DashboardViewController.new,
    );

/// What the hosts used over a range. The page reads it again.
final hostMetricsProvider = FutureProvider.autoDispose
    .family<MetricsHistory, HostMetricsRange>((ref, range) {
      ref.watch(sessionEpochProvider);
      return ref.read(apiProvider).metrics.hostMetrics(range: range);
    });

/// What the running instances use now.
final instanceMetricsProvider = FutureProvider.autoDispose<List<InstanceUsage>>(
  (ref) {
    ref.watch(sessionEpochProvider);
    return ref.read(apiProvider).metrics.instanceMetrics();
  },
);

/// How long the history is kept, and the export for Prometheus.
class MetricsSettingsController extends AsyncNotifier<MetricsSettings> {
  @override
  Future<MetricsSettings> build() {
    ref.watch(sessionEpochProvider);
    return _api.metricsSettings();
  }

  MetricsClient get _api => ref.read(apiProvider).metrics;

  Future<void> change({int? keepDays, bool? export}) async {
    final next = await _api.updateMetricsSettings(
      body: UpdateMetricsSettings(keepDays: keepDays, prometheus: export),
    );
    if (ref.mounted) state = AsyncData(next);
  }

  /// A new token, shown once; the one before ends.
  Future<String> newToken() async {
    final reply = await _api.newMetricsToken();
    if (ref.mounted) ref.invalidateSelf();
    return reply.token;
  }
}

final metricsSettingsProvider =
    AsyncNotifierProvider.autoDispose<
      MetricsSettingsController,
      MetricsSettings
    >(MetricsSettingsController.new);
