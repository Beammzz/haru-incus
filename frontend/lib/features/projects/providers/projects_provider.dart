import 'package:dio/dio.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/host_read.dart';
import '../../instances/data/instance_view.dart';
import '../../instances/providers/instances_provider.dart';

/// The Projects page, of [host] or of all hosts.
String projectsPath({String? host}) => Uri(
  path: '/projects',
  queryParameters: host == null ? null : {'host': host},
).toString();

/// The projects of one host, `default` first.
class ProjectsController extends HostReadController<List<ProjectInfo>> {
  ProjectsController(super.hostId);

  @override
  Future<List<ProjectInfo>> read() async {
    try {
      return await ref.read(apiProvider).projects.listProjects(host: hostId);
    } on DioException catch (error) {
      if (error.response?.statusCode != 404) rethrow;
      throw const HubError(
        'hub_too_old',
        'Update HaruIncus on the hub first: it is from before projects.',
      );
    }
  }

  @override
  bool changes(AppEvent event) => switch (event) {
    AppEventProjectsChanged() => event.hostId == hostId,
    // The event of the change can get lost.
    AppEventJobUpdated(:final job) =>
      job.hostId == hostId &&
          job.state != JobState.running &&
          (job.kind.startsWith('project.') ||
              const {'instance.move', 'instance.limits'}.contains(job.kind)),
    _ => false,
  };
}

final projectsProvider = AsyncNotifierProvider.autoDispose
    .family<ProjectsController, List<ProjectInfo>, String>(
      ProjectsController.new,
    );

/// The limits of a project and its instances, for a form.
final projectLimitsProvider = FutureProvider.autoDispose
    .family<ProjectLimits, ProjectRef>(
      (ref, of) => ref
          .watch(apiProvider)
          .projects
          .getProjectLimits(host: of.hostId, project: of.project),
    );

/// The projects of a host to pick from: also the empty ones, once they are
/// read; until then, or from an older hub, those of its instances.
final pickableProjectsProvider = Provider.autoDispose
    .family<List<String>, String>((ref, hostId) {
      final read = ref.watch(projectsProvider(hostId)).value;
      if (read == null) return ref.watch(projectNamesProvider(hostId));
      return [
        defaultProject,
        for (final project in read)
          if (project.name != defaultProject) project.name,
      ];
    });
