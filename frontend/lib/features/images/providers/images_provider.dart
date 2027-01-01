import 'package:dio/dio.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/host_read.dart';

/// The images one host keeps, of every project.
class ImagesController extends HostReadController<List<LocalImage>> {
  ImagesController(super.hostId);

  @override
  Future<List<LocalImage>> read() async {
    try {
      return await ref.read(apiProvider).images.listLocalImages(host: hostId);
    } on DioException catch (error) {
      if (error.response?.statusCode != 404) rethrow;
      throw const HubError(
        'hub_too_old',
        'Update HaruIncus on the hub first: it is from before images.',
      );
    }
  }

  @override
  bool changes(AppEvent event) => switch (event) {
    AppEventLocalImagesChanged() => event.hostId == hostId,
    // However it ended: Incus says nothing of a delete while another project
    // has the image too, nor of a publish whose name it couldn't give.
    AppEventJobUpdated(:final job) =>
      job.hostId == hostId &&
          job.state != JobState.running &&
          job.kind.startsWith('image.'),
    _ => false,
  };
}

final imagesProvider = AsyncNotifierProvider.autoDispose
    .family<ImagesController, List<LocalImage>, String>(ImagesController.new);
