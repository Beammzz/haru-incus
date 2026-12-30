import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/session.dart';

/// Interactive sessions and controls started in this app (shells, consoles,
/// VM screens/VNC, and Short/Long RDP connections), shown alongside hub jobs
/// in the bottom Tasks bar.
class LocalTasks extends Notifier<List<Task>> {
  static const _maxEntries = 50;
  int _seq = 0;

  @override
  List<Task> build() {
    ref.watch(sessionEpochProvider);
    return const [];
  }

  int _now() => DateTime.now().millisecondsSinceEpoch ~/ 1000;

  /// Records a session that is currently running and returns its local task id.
  String start({
    required String kind,
    required String hostId,
    String? project,
    String? target,
    String? message,
  }) {
    final id = 'local:${++_seq}';
    if (!ref.mounted) return id;
    final task = Task(
      id: id,
      kind: kind,
      hostId: hostId,
      hostName: '',
      project: project,
      target: target,
      state: TaskState.running,
      message: message,
      startedAt: _now(),
    );
    state = [task, ...state].take(_maxEntries).toList(growable: false);
    return id;
  }

  /// Marks an active session task as finished.
  void finish(String id, {required TaskState state, String? message}) {
    if (!ref.mounted) return;
    final now = _now();
    this.state = [
      for (final task in this.state)
        if (task.id == id)
          Task(
            id: task.id,
            kind: task.kind,
            action: task.action,
            hostId: task.hostId,
            hostName: task.hostName,
            project: task.project,
            target: task.target,
            state: state,
            message: message ?? task.message,
            startedAt: task.startedAt,
            finishedAt: now,
          )
        else
          task,
    ];
  }

  /// Records a completed control action (e.g. Short RDP / Long RDP).
  void record({
    required String kind,
    required String hostId,
    String? project,
    String? target,
    String? message,
  }) {
    if (!ref.mounted) return;
    final now = _now();
    final task = Task(
      id: 'local:${++_seq}',
      kind: kind,
      hostId: hostId,
      hostName: '',
      project: project,
      target: target,
      state: TaskState.success,
      message: message,
      startedAt: now,
      finishedAt: now,
    );
    state = [task, ...state].take(_maxEntries).toList(growable: false);
  }
}

final localTasksProvider = NotifierProvider<LocalTasks, List<Task>>(
  LocalTasks.new,
);
