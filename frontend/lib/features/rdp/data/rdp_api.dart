import 'package:dio/dio.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../core/api.dart';

class RdpTokenSummary {
  const RdpTokenSummary({
    required this.id,
    required this.label,
    required this.port,
    required this.targetUuid,
    required this.createdAt,
    this.expiresAt,
    this.lastUsedAt,
  });

  factory RdpTokenSummary.fromJson(Map<String, Object?> json) =>
      RdpTokenSummary(
        id: (json['id'] as num).toInt(),
        label: json['label'] as String,
        port: (json['port'] as num).toInt(),
        targetUuid: json['target_uuid'] as String,
        createdAt: (json['created_at'] as num).toInt(),
        expiresAt: (json['expires_at'] as num?)?.toInt(),
        lastUsedAt: (json['last_used_at'] as num?)?.toInt(),
      );

  final int id;
  final String label;
  final int port;
  final String targetUuid;
  final int createdAt;
  final int? expiresAt;
  final int? lastUsedAt;
}

class QuickConnectResult {
  const QuickConnectResult({
    required this.rdpFile,
    required this.filename,
    required this.expiresAt,
  });

  factory QuickConnectResult.fromJson(Map<String, Object?> json) =>
      QuickConnectResult(
        rdpFile: json['rdp_file'] as String,
        filename: json['filename'] as String,
        expiresAt: (json['expires_at'] as num).toInt(),
      );

  final String rdpFile;
  final String filename;
  final int expiresAt;
}

class CreateRdpTokenResult {
  const CreateRdpTokenResult({
    required this.token,
    required this.rdpFile,
    required this.filename,
  });

  factory CreateRdpTokenResult.fromJson(Map<String, Object?> json) =>
      CreateRdpTokenResult(
        token: RdpTokenSummary.fromJson(
          json['token'] as Map<String, Object?>,
        ),
        rdpFile: json['rdp_file'] as String,
        filename: json['filename'] as String,
      );

  final RdpTokenSummary token;
  final String rdpFile;
  final String filename;
}

class RdpApi {
  const RdpApi(this._dio);

  final Dio _dio;

  Map<String, Object?>? _projectQuery(String project) =>
      project == 'default' ? null : {'project': project};

  String _base(String hostId, String instance) =>
      '/api/v1/hosts/${Uri.encodeComponent(hostId)}/instances/${Uri.encodeComponent(instance)}/rdp';

  Future<QuickConnectResult> quickConnect({
    required String hostId,
    required String project,
    required String instance,
    int? port,
    String? username,
  }) async {
    final res = await _dio.post<Map<String, Object?>>(
      '${_base(hostId, instance)}/connect',
      queryParameters: _projectQuery(project),
      data: {
        if (port != null) 'port': port,
        if (username != null && username.isNotEmpty) 'username': username,
      },
    );
    return QuickConnectResult.fromJson(res.data!);
  }

  Future<List<RdpTokenSummary>> listTokens({
    required String hostId,
    required String project,
    required String instance,
  }) async {
    final res = await _dio.get<List<Object?>>(
      '${_base(hostId, instance)}/tokens',
      queryParameters: _projectQuery(project),
    );
    return [
      for (final item in res.data ?? const [])
        RdpTokenSummary.fromJson(item as Map<String, Object?>),
    ];
  }

  Future<CreateRdpTokenResult> createToken({
    required String hostId,
    required String project,
    required String instance,
    required String label,
    int? port,
    String? username,
    int? expiresInDays,
  }) async {
    final res = await _dio.post<Map<String, Object?>>(
      '${_base(hostId, instance)}/tokens',
      queryParameters: _projectQuery(project),
      data: {
        'label': label,
        if (port != null) 'port': port,
        if (username != null && username.isNotEmpty) 'username': username,
        if (expiresInDays != null) 'expires_in_days': expiresInDays,
      },
    );
    return CreateRdpTokenResult.fromJson(res.data!);
  }

  Future<void> deleteToken({
    required String hostId,
    required String project,
    required String instance,
    required int id,
  }) async {
    await _dio.delete<void>(
      '${_base(hostId, instance)}/tokens/$id',
      queryParameters: _projectQuery(project),
    );
  }
}

final rdpApiProvider = Provider<RdpApi>(
  (ref) => RdpApi(ref.watch(dioProvider)),
);
