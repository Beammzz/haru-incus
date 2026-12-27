import '../../../api/incus_ui_api.dart';
import '../../editor/data/editor_target.dart';
import '../../instances/data/instance_view.dart';
import '../../storage/data/storage_view.dart' show nameInProject;

/// Which profile: names are only unique in their host's project. Its field
/// isn't `name`, which would make it the same type as an `InstanceRef`.
typedef ProfileRef = ({String hostId, String project, String profile});

extension ProfileRefQuery on ProfileRef {
  /// The `project` of a request about it.
  String? get queryProject => project == defaultProject ? null : project;
}

/// The app route of a profile's page.
String profilePath(ProfileRef profile) => _path(profile, '');

/// The one of its YAML.
String profileYamlPath(ProfileRef profile) => _path(profile, '/yaml');

String _path(ProfileRef profile, String below) {
  final project = switch (profile.queryProject) {
    final project? => '?project=${Uri.encodeQueryComponent(project)}',
    null => '',
  };
  return '/hosts/${Uri.encodeComponent(profile.hostId)}'
      '/profiles/${Uri.encodeComponent(profile.profile)}$below$project';
}

/// A profile as the editor changes it.
class ProfileTarget implements EditorTarget {
  const ProfileTarget(this._api, this.profile);

  final ProfilesClient _api;
  final ProfileRef profile;

  @override
  String get hostId => profile.hostId;

  @override
  String get project => profile.project;

  String get _name => profile.profile;
  String? get _query => profile.queryProject;

  @override
  String get codeReason => 'This gives more access to the host.';

  @override
  String get yamlPath => profileYamlPath(profile);

  @override
  bool changedBy(AppEvent event) => switch (event) {
    AppEventProfilesChanged() => event.hostId == hostId,
    // The event of the change can get lost.
    AppEventJobUpdated(:final job) =>
      job.hostId == hostId &&
          job.state != JobState.running &&
          job.kind.startsWith('profile.'),
    _ => false,
  };

  Future<ProfileDetail> _detail() =>
      _api.getProfile(host: hostId, project: _query, profile: _name);

  @override
  Future<Affected> affected() async {
    final detail = await _detail();
    return (
      instances: [
        for (final user in detail.usedBy)
          nameInProject(user.project, user.name),
      ],
      usedByDigest: detail.usedByDigest,
    );
  }

  @override
  Future<Editable> read() async => (await _detail()).editable;

  @override
  Future<String> settings(
    SettingsUpdate update, {
    String? usedByDigest,
  }) async => (await _api.updateProfileSettings(
    host: hostId,
    project: _query,
    profile: _name,
    usedByDigest: usedByDigest,
    body: update,
  )).jobId;

  @override
  Future<String> setDevice(
    String name,
    DeviceUpdate update, {
    String? usedByDigest,
  }) async => (await _api.setProfileDevice(
    host: hostId,
    project: _query,
    profile: _name,
    device: name,
    usedByDigest: usedByDigest,
    body: update,
  )).jobId;

  @override
  Future<String> removeDevice(
    String name,
    String version, {
    String? usedByDigest,
  }) async => (await _api.removeProfileDevice(
    host: hostId,
    project: _query,
    profile: _name,
    device: name,
    version: version,
    usedByDigest: usedByDigest,
  )).jobId;

  @override
  Future<YamlDocument> readYaml() =>
      _api.getProfileYaml(host: hostId, project: _query, profile: _name);

  @override
  Future<String> writeYaml(
    YamlDocument document, {
    String? usedByDigest,
  }) async => (await _api.setProfileYaml(
    host: hostId,
    project: _query,
    profile: _name,
    usedByDigest: usedByDigest,
    body: document,
  )).jobId;

  @override
  bool operator ==(Object other) =>
      other is ProfileTarget && other.profile == profile;

  @override
  int get hashCode => profile.hashCode;
}
