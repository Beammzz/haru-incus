import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/api/incus_ui_api.dart' show InstanceSummary;
import 'package:incusui/features/instances/data/version_question.dart';

import '../../support/harness.dart';

InstanceSummary summary(
  String name, {
  String host = 'h-a',
  String? previousOf,
  String? newFor,
}) => InstanceSummary.fromJson(
  instance(host, 'alpha', name, previousOf: previousOf, newFor: newFor),
);

final old = summary('web-old', previousOf: 'web');
final renamed = summary('web-new', previousOf: 'web');
final unfinished = summary('web-new', newFor: 'web');

const rollBack = (
  'Roll web back?',
  'The version running now is kept as web-old.',
  'Roll back',
);
const newIsDeleted = (
  'Restore web?',
  'This version becomes web again. The unfinished new version that is web now '
      'is deleted, with its files outside a volume.',
  'Restore',
);
const finishRollback = (
  'Finish the rollback of web?',
  'It was cut short. The version that is web now stays, and this one is kept '
      'as web-old.',
  'Restore',
);
const stays = (
  'Restore web?',
  'An update or rollback of it was cut short. This version stays web, and an '
      'unfinished new version is deleted.',
  'Restore',
);
const missing = (
  'Restore web?',
  'It is missing. This version becomes web again, and an unfinished new '
      'version is deleted.',
  'Restore',
);
const otherComesBack = (
  'Restore web?',
  'It is missing. web-old becomes web again, and this version is kept as '
      'web-old.',
  'Restore',
);

void main() {
  final self = summary('web', previousOf: 'web');
  // The state, the other instances, the one asked from.
  final cases = [
    ('web is an ordinary container', [summary('web')], old, rollBack),
    (
      'web is the unfinished new version',
      [summary('web', newFor: 'web')],
      old,
      newIsDeleted,
    ),
    ('web is marked too, seen from web-old', [self], old, finishRollback),
    ('web is marked too, seen from web-new', [self], renamed, finishRollback),
    ('web is this instance', <InstanceSummary>[], self, stays),
    ('web is this instance, with a kept one', [old, unfinished], self, stays),
    ('web is missing', <InstanceSummary>[], old, missing),
    ('web is missing during an update', [unfinished], old, missing),
    (
      'web is missing, seen from web-new',
      <InstanceSummary>[],
      renamed,
      missing,
    ),
    ('web is missing, web-old comes first', [old], renamed, otherComesBack),
    (
      'web is missing, web-old is someone else',
      [summary('web-old')],
      renamed,
      missing,
    ),
    ('web is missing, seen from web-old', [renamed], old, missing),
    (
      'another host has a web and a web-old',
      [
        summary('web', host: 'h-b'),
        summary('web-old', host: 'h-b', previousOf: 'web'),
      ],
      renamed,
      missing,
    ),
  ];
  for (final (state, others, kept, (title, text, action)) in cases) {
    test(state, () {
      final question = restoreQuestion([...others, kept], kept);
      expect(question.target, (hostId: 'h-a', project: 'default', name: 'web'));
      expect(question.title, title);
      expect(question.text, text);
      expect(question.action, action);
    });
  }
}
