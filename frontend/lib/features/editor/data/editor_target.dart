import '../../../api/incus_ui_api.dart';
import '../../instances/data/instance_view.dart';

/// What the editor changes. The writes give the id of the job that makes them.
/// Two targets are equal when they name the same thing: what was read of it is
/// kept by it.
abstract interface class EditorTarget {
  String get hostId;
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
