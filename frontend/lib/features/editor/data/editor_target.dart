import '../../../api/incus_ui_api.dart';
import '../../../core/jobs.dart';
import '../../instances/data/instance_view.dart';

/// Whether [error] is of a write that was made all the same: Incus saves a
/// profile before it updates the instances, and fails the job naming those that
/// couldn't take it.
bool savedAnyway(Object error) =>
    error is ActionFailed &&
    error.message.contains('profile change still saved');

/// Whether [error] is of a write that may have been made: the agent gave up on
/// Incus, which doesn't say whether it had saved the profile by then.
bool maybeSaved(Object error) =>
    error is ActionFailed &&
    error.message.contains('may not have the change yet');

/// The instances that a write changes besides, as they were read to ask about,
/// and what goes with the write to say that these were the ones.
typedef Affected = ({List<String> instances, String? usedByDigest});

/// What the editor changes. The writes give the id of the job that makes them.
/// Two targets are equal when they name the same thing: what was read of it is
/// kept by it.
abstract interface class EditorTarget {
  String get hostId;

  /// Where its networks are.
  String get project;

  /// Said where a fresh code is asked for.
  String get codeReason;

  /// The app route of its YAML.
  String get yamlPath;

  /// Whether [event] says that it was changed from elsewhere in the app.
  bool changedBy(AppEvent event);

  /// What a write changes besides, as it is now: the person is asked first.
  Future<Affected> affected();

  // The writes take the `usedByDigest` of the [affected] that was asked
  // about.
  Future<Editable> read();
  Future<String> settings(SettingsUpdate update, {String? usedByDigest});
  Future<String> setDevice(
    String name,
    DeviceUpdate update, {
    String? usedByDigest,
  });
  Future<String> removeDevice(
    String name,
    String version, {
    String? usedByDigest,
  });
  Future<YamlDocument> readYaml();
  Future<String> writeYaml(YamlDocument document, {String? usedByDigest});
}

class InstanceTarget implements EditorTarget {
  const InstanceTarget(this._api, this.instance);

  final InstancesClient _api;
  final InstanceRef instance;

  @override
  String get hostId => instance.hostId;

  @override
  String get project => instance.project;

  @override
  String get codeReason => 'This gives the instance more access to the host.';

  @override
  String get yamlPath => instanceYamlPath(instance);

  /// Jobs that change what can be edited. What the editor writes is read again
  /// by `EditorActions.changed`.
  @override
  bool changedBy(AppEvent event) => switch (event) {
    // The event of the change can get lost.
    AppEventJobUpdated(:final job) =>
      job.hostId == hostId &&
          job.state != JobState.running &&
          const {
            'instance.update',
            'instance.rollback',
            'instance.rebuild',
          }.contains(job.kind),
    _ => false,
  };

  @override
  Future<Affected> affected() async =>
      (instances: const <String>[], usedByDigest: null);

  String get _name => instance.name;
  String? get _project => instance.queryProject;

  @override
  Future<Editable> read() =>
      _api.getEditableInstance(host: hostId, project: _project, name: _name);

  @override
  Future<String> settings(
    SettingsUpdate update, {
    String? usedByDigest,
  }) async => (await _api.updateInstanceSettings(
    host: hostId,
    project: _project,
    name: _name,
    body: update,
  )).jobId;

  @override
  Future<String> setDevice(
    String name,
    DeviceUpdate update, {
    String? usedByDigest,
  }) async => (await _api.setInstanceDevice(
    host: hostId,
    project: _project,
    name: _name,
    device: name,
    body: update,
  )).jobId;

  @override
  Future<String> removeDevice(
    String name,
    String version, {
    String? usedByDigest,
  }) async => (await _api.removeInstanceDevice(
    host: hostId,
    project: _project,
    name: _name,
    device: name,
    version: version,
  )).jobId;

  @override
  Future<YamlDocument> readYaml() =>
      _api.getInstanceYaml(host: hostId, project: _project, name: _name);

  @override
  Future<String> writeYaml(
    YamlDocument document, {
    String? usedByDigest,
  }) async => (await _api.setInstanceYaml(
    host: hostId,
    project: _project,
    name: _name,
    body: document,
  )).jobId;

  @override
  bool operator ==(Object other) =>
      other is InstanceTarget && other.instance == instance;

  @override
  int get hashCode => instance.hashCode;
}
