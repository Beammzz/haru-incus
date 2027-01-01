import 'package:dio/dio.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/host_read.dart';

/// The Profiles page, of [host] or of all hosts.
String profilesPath({String? host}) => Uri(
  path: '/profiles',
  queryParameters: host == null ? null : {'host': host},
).toString();

/// The profiles of one host, of every project.
class ProfilesController extends HostReadController<List<ProfileSummary>> {
  ProfilesController(super.hostId);

  @override
  Future<List<ProfileSummary>> read() async {
    try {
      return await ref.read(apiProvider).profiles.listProfiles(host: hostId);
    } on DioException catch (error) {
      if (error.response?.statusCode != 404) rethrow;
      throw const HubError(
        'hub_too_old',
        'Update HaruIncus on the hub first: it is from before profiles.',
      );
    }
  }

  @override
  bool changes(AppEvent event) => switch (event) {
    AppEventProfilesChanged() => event.hostId == hostId,
    // The event of the change can get lost.
    AppEventJobUpdated(:final job) =>
      job.hostId == hostId &&
          job.state != JobState.running &&
          job.kind.startsWith('profile.'),
    _ => false,
  };
}

final profilesProvider = AsyncNotifierProvider.autoDispose
    .family<ProfilesController, List<ProfileSummary>, String>(
      ProfilesController.new,
    );
