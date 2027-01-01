import '../../../api/incus_ui_api.dart';
import '../../../core/format.dart';

extension UpdateScopeView on UpdateScope {
  /// The button that starts it.
  String get action => switch (this) {
    UpdateScope.incusUi => 'Update HaruIncus',
    UpdateScope.all => 'Update all inputs',
  };

  String get what => switch (this) {
    UpdateScope.incusUi => 'HaruIncus',
    UpdateScope.all => 'all inputs',
  };
}

extension FlakeInputView on FlakeInputStatus {
  /// `1a2b3c4 → 5d6e7f8 (2026-12-20)`.
  String get change {
    final date = latestDate == null ? '' : ' (${formatDay(latestDate!)})';
    return '${_short(currentRev)} → ${_short(latestRev)}$date';
  }

  static String _short(String? rev) => rev == null
      ? '—'
      : rev.length > 7
      ? rev.substring(0, 7)
      : rev;
}

extension HostUpdateView on HostUpdateSummary {
  bool _isIncusUi(FlakeInputStatus input) =>
      input.name == (incusUiInput ?? 'incus-ui');

  /// The HaruIncus input, if it has an update.
  FlakeInputStatus? get incusUiChange => inputs
      .where((input) => input.updateAvailable && _isIncusUi(input))
      .firstOrNull;

  /// The other inputs with an update.
  List<FlakeInputStatus> get systemChanges => [
    for (final input in inputs)
      if (input.updateAvailable && !_isIncusUi(input)) input,
  ];

  /// Whether "Update all" would take this host along.
  bool isInRollout(UpdateScope scope) =>
      online &&
      configured &&
      switch (scope) {
        UpdateScope.incusUi => incusUiUpdate,
        UpdateScope.all => anyUpdate,
      };
}

extension UpdateRunView on UpdateRunSummary {
  bool get isActive => state.isActive;

  /// While it runs.
  String get progress => state == UpdateRunState.verifying
      ? 'Checking that the new system runs…'
      : kind == UpdateRunKind.rollback
      ? 'Rolling back…'
      : 'Updating ${scope?.what ?? 'the system'}…';

  /// How it ended.
  String get outcome {
    final what = kind == UpdateRunKind.rollback
        ? 'Rollback'
        : 'Update of ${scope?.what ?? 'the system'}';
    final how = state == UpdateRunState.succeeded ? 'done' : 'failed';
    return '$what $how, ${ago(finishedAt ?? startedAt)}';
  }
}

extension UpdateRunStateView on UpdateRunState {
  bool get isActive =>
      this == UpdateRunState.running || this == UpdateRunState.verifying;
}
