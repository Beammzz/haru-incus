import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../core/api.dart';
import '../../../core/confirm.dart';
import '../../../core/jobs.dart';
import '../../../core/reauth.dart';
import '../providers/updates_provider.dart';

/// Asks for confirmation and a fresh code, then schedules a reboot on [hostId]
/// and follows its job. Returns once the snackbar has been shown (or the user
/// cancelled).
Future<void> confirmAndRebootHost(
  BuildContext context,
  WidgetRef ref, {
  required String hostId,
  required String hostName,
}) => _runPowerAction(
  context,
  ref,
  title: 'Reboot $hostName?',
  text: 'Everything on it is down until it is back.',
  action: 'Reboot',
  reason: 'A reboot stops everything on $hostName.',
  sent: '$hostName is rebooting.',
  verb: 'Reboot $hostName',
  send: (updates) => updates.reboot(hostId),
);

/// Asks for confirmation and a fresh code, then schedules a shutdown on
/// [hostId] and follows its job. Returns once the snackbar has been shown (or
/// the user cancelled).
Future<void> confirmAndShutdownHost(
  BuildContext context,
  WidgetRef ref, {
  required String hostId,
  required String hostName,
}) => _runPowerAction(
  context,
  ref,
  title: 'Shut down $hostName?',
  text:
      'Everything on it stops and it stays off until it is powered back on '
      'by hand.',
  action: 'Shut down',
  reason: 'A shutdown turns off $hostName and everything on it.',
  sent: '$hostName is shutting down.',
  verb: 'Shut down $hostName',
  send: (updates) => updates.shutdown(hostId),
);

Future<void> _runPowerAction(
  BuildContext context,
  WidgetRef ref, {
  required String title,
  required String text,
  required String action,
  required String reason,
  required String sent,
  required String verb,
  required Future<String> Function(UpdatesController updates) send,
}) async {
  final sure = await confirm(context, title: title, text: text, action: action);
  if (!sure || !context.mounted) return;
  final messenger = ScaffoldMessenger.of(context);
  final updates = ref.read(updatesProvider.notifier);
  final jobs = ref.read(jobsProvider.notifier);
  String? said;
  try {
    String? job;
    await withFreshCode(
      context,
      ref,
      () async => job = await send(updates),
      reason: reason,
    );
    if (job case final job?) {
      await jobs.follow(job);
      said = sent;
    }
  } on ActionOutcomeUnknown {
    // The hub went down with its own host, or was away meanwhile.
    said = '$verb: sent, result unknown';
  } on ActionFailed catch (error) {
    said = '$verb: $error';
  } on Object catch (error) {
    said = '$verb: ${errorMessage(error)}';
  }
  if (said != null) {
    messenger.showSnackBar(SnackBar(content: Text(said)));
  }
}
