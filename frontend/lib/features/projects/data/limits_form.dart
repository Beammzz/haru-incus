import '../../../api/incus_ui_api.dart';
import '../../../core/format.dart';
import '../../create/data/compute_limits.dart' as typed;

/// What can be limited. The ranges are the hub's (`projects/limits.rs`): of an
/// instance, and up to [maxOfProject] of a project.
enum Limit {
  memory('Memory (MiB)', 64, 1048576, 16777216),
  cpus('CPUs', 1, 256, 4096),
  disk('Disk (GiB)', 1, 65536, 1048576);

  const Limit(this.label, this.min, this.max, this.maxOfProject);

  final String label;
  final int min;
  final int max;
  final int maxOfProject;
}

/// The limits of a project and its instances, as typed; empty is none.
class LimitsForm {
  LimitsForm(this.was)
    : _caps = {for (final limit in Limit.values) limit: _text(was.cap(limit))},
      _limits = {
        for (final instance in was.instances)
          for (final limit in Limit.values)
            (instance.name, limit): _text(instance.of(limit)),
      };

  /// As it is on the host.
  final ProjectLimits was;
  final Map<Limit, String> _caps;
  final Map<(String, Limit), String> _limits;

  static String _text(int? value) => value?.toString() ?? '';

  String cap(Limit limit) => _caps[limit]!;
  String limit(String name, Limit limit) => _limits[(name, limit)]!;

  void setCap(Limit limit, String text) => _caps[limit] = text;
  void setLimit(String name, Limit limit, String text) =>
      _limits[(name, limit)] = text;

  int? _capped(Limit limit) =>
      typed.wholeNumber(cap(limit), limit.min, limit.maxOfProject);

  /// One that is as it was counts, even out of the range of the form.
  int? _gets(InstanceLimits instance, Limit limit) {
    final text = this.limit(instance.name, limit);
    final had = instance.of(limit);
    if (text == _text(had)) return had;
    return typed.wholeNumber(text, limit.min, limit.max);
  }

  bool _isChanged(InstanceLimits instance, Limit limit) =>
      _gets(instance, limit) != instance.of(limit);

  /// Why this can't be the limit of the instance; null if it can.
  String? limitError(String name, Limit limit) {
    final instance = was.instances.firstWhere((i) => i.name == name);
    // Also one that is out of the range of the form.
    if (this.limit(name, limit) == _text(instance.of(limit))) return null;
    final text = this.limit(name, limit);
    if (typed.limitError(text, limit.min, limit.max) case final why?) {
      return why;
    }
    final had = instance.of(limit);
    if (limit != Limit.disk || had == null) return null;
    final gets = _gets(instance, limit);
    if (gets == null) return "A disk limit can't be taken away here.";
    return instance.vm && gets < had
        ? "The disk of a VM can't get smaller than $had."
        : null;
  }

  /// In the unit of the limit, but the disk in MiB.
  int _other(Limit limit) => switch (limit) {
    Limit.memory => 0,
    Limit.cpus => was.keptCpus,
    Limit.disk => was.otherDiskMib,
  };

  /// What is given out, in the unit of [_other].
  int _sum(Limit limit) => was.instances.fold(_other(limit), (sum, instance) {
    return sum + _inUnit(limit, _gets(instance, limit) ?? 0);
  });

  static int _inUnit(Limit limit, int value) =>
      limit == Limit.disk ? value * 1024 : value;

  static String _amount(Limit limit, int value) => switch (limit) {
    Limit.memory => '$value MiB',
    Limit.cpus => value == 1 ? '1 CPU' : '$value CPUs',
    Limit.disk => formatBytes(value << 20),
  };

  /// `2048 of 3072 MiB given out.`, and what else counts.
  String given(Limit limit) {
    final sum = _sum(limit);
    final cap = switch (_capped(limit)) {
      null => null,
      final cap => _inUnit(limit, cap),
    };
    final other = _other(limit);
    final first = cap == null
        ? _amount(limit, sum)
        : limit == Limit.disk
        ? '${_amount(limit, sum)} of ${_amount(limit, cap)}'
        : '$sum of ${_amount(limit, cap)}';
    final what = switch (limit) {
      _ when other == 0 => '',
      Limit.memory => '',
      Limit.cpus => ', $other of them to versions kept by updates',
      Limit.disk =>
        ', ${_amount(limit, other)} of it to volumes, kept versions and the '
            'state of VMs',
    };
    final update = limit == Limit.cpus && cap != null && sum >= cap
        ? ' An image update needs one more while it runs.'
        : '';
    return '$first given out$what.$update';
  }

  /// Why the project can't have this limit; null if it can.
  String? capError(Limit limit) {
    final range = typed.limitError(cap(limit), limit.min, limit.maxOfProject);
    if (range != null) return range;
    final capped = _capped(limit);
    if (capped == null) return null;
    final without = [
      for (final instance in was.instances)
        if (_gets(instance, limit) == null) instance.name,
    ];
    switch (without) {
      case []:
        break;
      case [final one]:
        return '$one needs a limit too.';
      case [...final first, final last]:
        return '${first.join(', ')} and $last need a limit too.';
    }
    final sum = _sum(limit);
    final over = sum - _inUnit(limit, capped);
    if (over <= 0) return null;
    return '${_amount(limit, sum)} given out, '
        '${_amount(limit, over)} too many.';
  }

  bool get isValid =>
      Limit.values.every((limit) => capError(limit) == null) &&
      was.instances.every((i) => isValidOf(i.name));

  /// Of one instance only, without the caps.
  bool isValidOf(String name) =>
      Limit.values.every((limit) => limitError(name, limit) == null);

  /// Only for a form that [isValid].
  SetProjectLimits toProject() => SetProjectLimits(
    memoryMib: _capped(Limit.memory),
    cpus: _capped(Limit.cpus),
    diskGib: _capped(Limit.disk),
    instances: [
      for (final instance in was.instances)
        if (Limit.values.any((limit) => _isChanged(instance, limit)))
          ChangeInstance(
            name: instance.name,
            memoryMib: _change(instance, Limit.memory),
            cpus: _change(instance, Limit.cpus),
            diskGib: _change(instance, Limit.disk),
          ),
    ],
  );

  SetInstanceLimits toInstance(String name) {
    final instance = was.instances.firstWhere((i) => i.name == name);
    return SetInstanceLimits(
      memoryMib: _change(instance, Limit.memory),
      cpus: _change(instance, Limit.cpus),
    );
  }

  /// Null if it stays, 0 to take it away.
  int? _change(InstanceLimits instance, Limit limit) =>
      _isChanged(instance, limit) ? _gets(instance, limit) ?? 0 : null;
}

extension on ProjectLimits {
  int? cap(Limit limit) => switch (limit) {
    Limit.memory => memoryMib,
    Limit.cpus => cpus,
    Limit.disk => diskGib,
  };
}

extension on InstanceLimits {
  int? of(Limit limit) => switch (limit) {
    Limit.memory => memoryMib,
    Limit.cpus => cpus,
    Limit.disk => diskGib,
  };
}
