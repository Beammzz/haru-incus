import 'dart:async';

import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/events.dart';
import '../../../core/session.dart';
import '../../hosts/providers/hosts_provider.dart';
import '../data/task_view.dart';

class TasksState {
  const TasksState({
    required this.tasks,
    this.next,
    this.loadingOlder = false,
    this.olderError,
  });

  /// Newest first.
  final List<Task> tasks;

  /// Where the older ones go on; null once all are here.
  final String? next;
  final bool loadingOlder;

  /// Why the older ones couldn't be read.
  final Object? olderError;

  TasksState withTasks(List<Task> tasks) => TasksState(
    tasks: tasks,
    next: next,
    loadingOlder: loadingOlder,
    olderError: olderError,
  );
}

/// What people did, from the hub's history and live. What an API key started
/// is no task: it is under Settings, API keys, Activity. Null for a hub from
/// before it kept a history.
class TasksController extends AsyncNotifier<TasksState?> {
  /// Those of events since the first page was last asked for: the reply may be
  /// from before them.
  final _since = <Task>[];

  /// Counts the reads of the first page: only the latest one counts.
  int _round = 0;

  @override
  Future<TasksState?> build() async {
    ref.watch(sessionEpochProvider);
    _round++;
    final events = ref.watch(appEventsProvider).listen(_onEvent);
    ref.onDispose(events.cancel);
    _since.clear();
    try {
      final page = await _api.listTasks();
      return TasksState(tasks: mergeTasks(page.tasks, _since), next: page.next);
    } on Object catch (error) {
      if (errorCode(error) == 'not_found') return null;
      rethrow;
    }
  }

  JobsClient get _api => ref.read(apiProvider).jobs;

  void _onEvent(AppEvent event) {
    switch (event) {
      case AppEventJobUpdated(:final job):
        if (job.byKey ?? false) return;
        _put(_ofJob(job, _hostName(job.hostId)));
      case AppEventUpdateRun(:final run):
        if (run.byKey ?? false) return;
        _put(_ofRun(run, _hostName(run.hostId)));
      case AppEventResync():
        unawaited(_catchUp());
      default:
        break;
    }
  }

  /// An event has only the id. Empty if the hosts aren't read yet.
  String _hostName(String id) => ref.read(hostsByIdProvider)[id]?.name ?? '';

  void _put(Task task) {
    _since.add(task);
    final now = state.value;
    if (now != null) {
      state = AsyncData(now.withTasks(mergeTasks(now.tasks, [task])));
    }
  }

  /// Events were missed: read the first page again, and keep the older ones if
  /// nothing can be missing between them.
  Future<void> _catchUp() async {
    if (state.value == null) {
      if (!state.isLoading) ref.invalidateSelf();
      return;
    }
    final round = ++_round;
    _since.clear();
    final TaskPage page;
    try {
      page = await _api.listTasks();
    } on Object {
      return; // the next connection tries again
    }
    if (!ref.mounted || round != _round) return;
    final now = state.value;
    if (now == null) return;
    final fresh = {for (final task in page.tasks) task.id};
    final joined =
        page.next == null ||
        now.tasks.any((t) => fresh.contains(t.id)) &&
            now.tasks.every(
              (t) => t.state != TaskState.running || fresh.contains(t.id),
            );
    state = AsyncData(
      joined
          ? TasksState(
              tasks: mergeTasks(now.tasks, page.tasks),
              next: page.next == null ? null : now.next,
            )
          : TasksState(tasks: mergeTasks(page.tasks, _since), next: page.next),
    );
  }

  Future<void> older() async {
    final before = state.value;
    if (before == null || before.next == null || before.loadingOlder) return;
    state = AsyncData(
      TasksState(tasks: before.tasks, next: before.next, loadingOlder: true),
    );
    TaskPage? page;
    Object? failed;
    try {
      page = await _api.listTasks(before: before.next);
    } on Object catch (error) {
      failed = error;
    }
    if (!ref.mounted) return;
    final now = state.value;
    // The list was read afresh meanwhile: this page doesn't belong to it.
    if (now == null || now.next != before.next) return;
    state = AsyncData(
      TasksState(
        tasks: mergeTasks(now.tasks, page?.tasks ?? const []),
        next: page == null ? now.next : page.next,
        olderError: failed,
      ),
    );
  }
}

Task _ofJob(Job job, String hostName) => Task(
  id: job.id,
  kind: job.kind,
  action: job.action,
  hostId: job.hostId,
  hostName: hostName,
  project: job.project,
  target: job.target,
  state: switch (job.state) {
    JobState.running => TaskState.running,
    JobState.success => TaskState.success,
    JobState.failure => TaskState.failure,
  },
  // A running job has no message: how far it is goes there.
  message: job.message ?? formatProgress(job.progress),
  startedAt: job.startedAt ?? DateTime.now().millisecondsSinceEpoch ~/ 1000,
  finishedAt: job.finishedAt,
);

Task _ofRun(UpdateRunSummary run, String hostName) => Task(
  id: run.id,
  kind: run.kind == UpdateRunKind.rollback ? 'host.rollback' : 'host.update',
  action: run.scope?.toJson(),
  hostId: run.hostId,
  hostName: hostName,
  state: switch (run.state) {
    UpdateRunState.running || UpdateRunState.verifying => TaskState.running,
    UpdateRunState.succeeded => TaskState.success,
    UpdateRunState.failed => TaskState.failure,
  },
  message: run.message,
  startedAt: run.startedAt,
  finishedAt: run.finishedAt,
);

final tasksProvider =
    AsyncNotifierProvider.autoDispose<TasksController, TasksState?>(
      TasksController.new,
    );
