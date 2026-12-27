import '../../../api/incus_ui_api.dart';
import '../../../core/jobs.dart';
import '../../instances/data/instance_view.dart';

/// Whether [error] is of a write that was made all the same: Incus saves a
/// profile before it updates the instances, and fails the job naming those that
/// couldn't take it.
bool savedAnyway(Object error) =>
    error is ActionFailed &&
    error.message.contains('profile change still saved');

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

  /// The instances that a write changes besides, as they are now: the person
  /// is asked first.
  Future<List<String>> affected();

  Future<Editable> read();
  Future<String> settings(SettingsUpdate update);
  Future<String> setDevice(String name, DeviceUpdate update);
  Future<String> removeDevice(String name, String version);
  Future<YamlDocument> readYaml();
  Future<String> writeYaml(YamlDocument document);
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
          const {'instance.update', 'instance.rollback'}.contains(job.kind),
    _ => false,
  };

  @override
  Future<List<String>> affected() async => const [];

  String get _name => instance.name;
  String? get _project => instance.queryProject;

  @override
  Future<Editable> read() =>
      _api.getEditableInstance(host: hostId, project: _project, name: _name);

  @override
  Future<String> settings(SettingsUpdate update) async =>
      (await _api.updateInstanceSettings(
        host: hostId,
        project: _project,
        name: _name,
        body: update,
      )).jobId;

  @override
  Future<String> setDevice(String name, DeviceUpdate update) async =>
      (await _api.setInstanceDevice(
        host: hostId,
        project: _project,
        name: _name,
        device: name,
        body: update,
      )).jobId;

  @override
  Future<String> removeDevice(String name, String version) async =>
      (await _api.removeInstanceDevice(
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
  Future<String> writeYaml(YamlDocument document) async =>
      (await _api.setInstanceYaml(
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
