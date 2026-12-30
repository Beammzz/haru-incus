import 'dart:math';

import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/device_store.dart';
import '../../../core/status_label.dart';
import '../../../core/theme.dart';
import '../../../core/tokens.dart';
import '../../hosts/providers/hosts_provider.dart';
import '../../instances/providers/instances_provider.dart';
import '../../instances/widgets/project_label.dart';
import '../data/task_view.dart';
import '../providers/local_tasks_provider.dart';
import '../providers/tasks_provider.dart';

/// What people did on the hosts, at the bottom of the frame. Folded it is a
/// line with the latest. On a wide screen the device keeps whether it is open.
class TasksBar extends ConsumerStatefulWidget {
  const TasksBar({super.key, required this.wide});

  final bool wide;

  @override
  ConsumerState<TasksBar> createState() => _TasksBarState();
}

class _TasksBarState extends ConsumerState<TasksBar> {
  bool _openOnPhone = false;

  static const _listHeight = 130.0;
  static const _listHeightPhone = 240.0;

  void _toggle() => widget.wide
      ? ref.read(openPartProvider('tasks').notifier).toggle()
      : setState(() => _openOnPhone = !_openOnPhone);

  @override
  Widget build(BuildContext context) {
    final wide = widget.wide;
    final tasks = ref.watch(tasksProvider);
    final local = ref.watch(localTasksProvider);
    final loaded = tasks.value;
    // A hub without a history, or nothing to say yet on a small screen.
    if (tasks.hasValue && loaded == null) return const SizedBox.shrink();
    final combined = mergeTasks(loaded?.tasks ?? const [], local);
    final latest = combined.firstOrNull;
    if (!wide && latest == null) return const SizedBox.shrink();

    final open = wide ? ref.watch(openPartProvider('tasks')) : _openOnPhone;
    final theme = Theme.of(context);
    final showLatest = latest != null && !(wide && open);
    return Material(
      color: theme.colorScheme.surfaceContainer,
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          const Divider(),
          Semantics(
            expanded: open,
            button: true,
            child: InkWell(
              key: const ValueKey('tasks'),
              onTap: _toggle,
              child: SizedBox(
                height: isDense(context) ? Sizes.controlDense : Sizes.control,
                child: Padding(
                  padding: const EdgeInsets.symmetric(horizontal: Space.lg),
                  child: Row(
                    spacing: Space.md,
                    children: [
                      if (wide)
                        const Text(
                          'Tasks',
                          style: TextStyle(fontWeight: Weights.heading),
                        ),
                      Expanded(
                        child: showLatest
                            ? _Latest(latest, wide: wide)
                            : const SizedBox.shrink(),
                      ),
                      Icon(
                        open ? Icons.expand_more : Icons.expand_less,
                        semanticLabel: wide ? null : 'Tasks',
                        size: Sizes.iconSmall,
                      ),
                    ],
                  ),
                ),
              ),
            ),
          ),
          if (open) ...[
            const Divider(),
            SizedBox(
              height: wide
                  ? _listHeight
                  // Not all of a phone on its side.
                  : min(
                      _listHeightPhone,
                      MediaQuery.sizeOf(context).height / 3,
                    ),
              child: _List(tasks: tasks, local: local, wide: wide),
            ),
          ],
        ],
      ),
    );
  }
}

/// What it was done to: what its job names, or a whole host.
class _Target extends ConsumerWidget {
  const _Target(this.task, {this.after});

  final Task task;

  /// Before it, on the same line.
  final String? after;

  @override
  Widget build(BuildContext context, WidgetRef ref) =>
      NameWithProject(project: task.project, name: _text(context, ref));

  Widget _text(BuildContext context, WidgetRef ref) => Text.rich(
    TextSpan(
      children: [
        if (after != null) TextSpan(text: '$after '),
        TextSpan(
          text:
              task.shownTarget ??
              (task.namesHost ? _hostName(ref, task) : 'an instance'),
          style: codeStyle,
        ),
      ],
    ),
    maxLines: 1,
    overflow: TextOverflow.ellipsis,
  );
}

/// The name it has now, or had when it was there.
String _hostName(WidgetRef ref, Task task) =>
    ref.watch(hostsByIdProvider)[task.hostId]?.name ??
    (task.hostName.isEmpty ? task.hostId : task.hostName);

class _Latest extends StatelessWidget {
  const _Latest(this.task, {required this.wide});

  final Task task;
  final bool wide;

  @override
  Widget build(BuildContext context) => Row(
    spacing: Space.md,
    children: [
      if (wide) _Grey(task.when()),
      Flexible(child: _Target(task, after: task.title)),
      _State(task),
    ],
  );
}

class _State extends StatelessWidget {
  const _State(this.task);

  final Task task;

  @override
  Widget build(BuildContext context) => Row(
    mainAxisSize: MainAxisSize.min,
    spacing: Space.sm,
    children: [
      SizedBox.square(
        dimension: Sizes.iconSmall,
        child: Center(
          child: switch (task.state) {
            TaskState.running => const Icon(
              Icons.more_horiz,
              size: Sizes.iconSmall,
            ),
            TaskState.success => const StatusMark(StatusTone.running),
            TaskState.failure => const StatusMark(StatusTone.error),
            TaskState.interrupted => const StatusMark(StatusTone.offline),
          },
        ),
      ),
      Flexible(
        child: Text(
          task.stateText,
          maxLines: 1,
          overflow: TextOverflow.ellipsis,
        ),
      ),
    ],
  );
}

class _Grey extends StatelessWidget {
  const _Grey(this.text, {this.whole = false});

  final String text;

  /// Not cut to one line.
  final bool whole;

  @override
  Widget build(BuildContext context) => Text(
    text,
    maxLines: whole ? null : 1,
    overflow: whole ? null : TextOverflow.ellipsis,
    style: TextStyle(color: Theme.of(context).colorScheme.onSurfaceVariant),
  );
}

class _List extends ConsumerWidget {
  const _List({required this.tasks, required this.local, required this.wide});

  final AsyncValue<TasksState?> tasks;
  final List<Task> local;
  final bool wide;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final loaded = tasks.value;
    if (loaded == null && local.isEmpty) {
      if (tasks.isLoading) {
        return const Center(child: CircularProgressIndicator());
      }
      return Center(
        child: Row(
          mainAxisSize: MainAxisSize.min,
          spacing: Space.md,
          children: [
            Flexible(
              child: Text(
                "Couldn't load the tasks: ${errorMessage(tasks.error!)}",
              ),
            ),
            OutlinedButton(
              onPressed: () => ref.invalidate(tasksProvider),
              child: const Text('Retry'),
            ),
          ],
        ),
      );
    }
    final combined = mergeTasks(loaded?.tasks ?? const [], local);
    if (combined.isEmpty) {
      return const Center(child: _Grey('No tasks yet.'));
    }
    final hosts = ref.watch(hostsProvider).value ?? const <HostSummary>[];
    final instances =
        ref.watch(instancesProvider).value ?? const <InstanceSummary>[];
    final more = loaded?.next != null;
    return ListView.separated(
      itemCount: combined.length + (more ? 1 : 0),
      separatorBuilder: (_, _) => const Divider(),
      itemBuilder: (context, i) {
        if (i == combined.length) {
          return _Older(loaded!);
        }
        final task = combined[i];
        final path = task.path(hosts, instances);
        return InkWell(
          key: ValueKey('task:${task.id}'),
          onTap: path == null ? null : () => context.go(path),
          child: wide ? _Row(task) : _PhoneRow(task),
        );
      },
    );
  }
}

class _Older extends ConsumerWidget {
  const _Older(this.state);

  final TasksState state;

  @override
  Widget build(BuildContext context, WidgetRef ref) => Padding(
    padding: const EdgeInsets.symmetric(horizontal: Space.sm),
    child: Row(
      spacing: Space.sm,
      children: [
        TextButton(
          key: const ValueKey('tasks-older'),
          onPressed: state.loadingOlder
              ? null
              : ref.read(tasksProvider.notifier).older,
          child: Text(state.loadingOlder ? 'Loading…' : 'Show older'),
        ),
        if (state.olderError case final error?)
          Expanded(child: _Grey(errorMessage(error))),
      ],
    ),
  );
}

class _Row extends ConsumerWidget {
  const _Row(this.task);

  final Task task;

  static const _time = 128.0;
  static const _state = 96.0;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final message = task.message ?? '';
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: Space.lg),
      child: ConstrainedBox(
        constraints: BoxConstraints(
          minHeight: isDense(context) ? Sizes.controlDense : Sizes.control,
        ),
        child: Row(
          spacing: Space.md,
          children: [
            SizedBox(width: _time, child: _Grey(task.when())),
            Expanded(
              flex: 3,
              child: Text(
                task.title,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
              ),
            ),
            Expanded(flex: 3, child: _Target(task)),
            Expanded(
              flex: 2,
              child: Text(
                _hostName(ref, task),
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
              ),
            ),
            SizedBox(width: _state, child: _State(task)),
            Expanded(
              flex: 5,
              child: Tooltip(message: message, child: _Grey(message)),
            ),
          ],
        ),
      ),
    );
  }
}

class _PhoneRow extends StatelessWidget {
  const _PhoneRow(this.task);

  final Task task;

  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.symmetric(
      horizontal: Space.lg,
      vertical: Space.sm,
    ),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: Space.xs,
      children: [
        Row(
          spacing: Space.md,
          children: [
            Expanded(child: _Target(task, after: task.title)),
            _State(task),
          ],
        ),
        _Grey(
          [task.when(), ?task.message].join('  '),
          // These can end with what was done to S3, which has to be read.
          whole:
              task.state == TaskState.failure &&
              (task.kind == 's3.set' || task.kind.startsWith('network.')),
        ),
      ],
    ),
  );
}
