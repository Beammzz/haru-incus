import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/features/cloud_init/data/settings.dart';
import 'package:incusui/features/cloud_init/data/cloud_target.dart';
import 'package:material_ui/material_ui.dart';

import 'cloud_init_editor_test.dart' hide main, press;

const header = '#cloud-config\n';

CloudTarget image(String os) =>
    (os: os, release: '1', version: null, arch: 'x86_64');

/// Also where the page has to be scrolled for it.
Future<void> press(WidgetTester tester, String key) async {
  await tester.ensureVisible(field(key));
  await tap(tester, key);
}

Future<void> openList(WidgetTester tester) => press(tester, 'ci-add-setting');

Future<void> add(WidgetTester tester, String key) async {
  await openList(tester);
  await type(tester, 'setting-search', key);
  await tap(tester, 'setting-$key');
}

/// The keys in the open list.
List<String> listed(WidgetTester tester) => [
  for (final setting in settings)
    if (field('setting-${setting.key}').evaluate().isNotEmpty) setting.key,
];

bool canAdd(WidgetTester tester, String key) =>
    tester.widget<ListTile>(field('setting-$key')).enabled;

SwitchListTile onOff(WidgetTester tester, String key) =>
    tester.widget<SwitchListTile>(field('ci-$key'));

void main() {
  testWidgets('search_by_label_and_key', (tester) async {
    await open(tester, header, target: image('Debian'));
    await openList(tester);
    expect(find.text('Users and SSH'), findsOneWidget);
    expect(field('setting-timezone'), findsOneWidget);
    for (final (query, found) in [
      ('time zone', ['timezone']),
      ('TIMEZONE', ['timezone']),
      ('first boot', ['runcmd']),
      ('host resolv', <String>[]),
    ]) {
      await type(tester, 'setting-search', query);
      expect(listed(tester), found, reason: query);
    }
    expect(find.text('No setting found.'), findsOneWidget);
    // Only groups with something in them.
    await type(tester, 'setting-search', 'timezone');
    expect(find.text('System'), findsOneWidget);
    expect(find.text('Users and SSH'), findsNothing);
    await tap(tester, 'setting-close');
    expect(field('setting-search'), findsNothing);
    expect(yaml(tester), header);
  });

  testWidgets('the_list_works_from_the_keyboard', (tester) async {
    final page = await open(tester, '${header}ssh_import_id: ["gh:a"]\n');
    await openList(tester);
    expect(hasFocus(tester, 'setting-search'), isTrue);
    // To the first one that can be added.
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(page.text, contains('ssh_pwauth: true\n'));

    await openList(tester);
    await type(tester, 'setting-search', 'timezone');
    await tester.testTextInput.receiveAction(TextInputAction.search);
    await tester.pumpAndSettle();
    expect(hasFocus(tester, 'ci-timezone'), isTrue);

    // Not one that is there.
    await openList(tester);
    await type(tester, 'setting-search', 'timezone');
    await tester.testTextInput.receiveAction(TextInputAction.search);
    await tester.pumpAndSettle();
    expect(field('setting-search'), findsOneWidget);
    await tester.showKeyboard(field('setting-search'));
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
    await tester.pumpAndSettle();
    expect(hasFocus(tester, 'setting-search'), isTrue);
  });

  testWidgets('on_off_adds_a_switch_and_the_key', (tester) async {
    final page = await open(tester, header);
    await add(tester, 'package_upgrade');
    expect(page.text, '${header}package_upgrade: true\n');
    expect(onOff(tester, 'package_upgrade').value, isTrue);
    await tap(tester, 'ci-package_upgrade');
    expect(page.text, '${header}package_upgrade: false\n');
    expect(onOff(tester, 'package_upgrade').value, isFalse);
    await type(tester, 'ci-yaml', '${header}package_upgrade: yes # all\n');
    expect(onOff(tester, 'package_upgrade').value, isTrue);
    await tap(tester, 'ci-package_upgrade');
    expect(page.text, '${header}package_upgrade: false # all\n');

    await tap(tester, 'ci-package_upgrade-remove');
    expect(page.text, header);
    expect(field('ci-package_upgrade'), findsNothing);
  });

  testWidgets('a_choice_is_written_as_cloud_init_wants_it', (tester) async {
    final page = await open(tester, header);
    await add(tester, 'resize_rootfs');
    expect(page.text, '${header}resize_rootfs: true\n');
    for (final choice in ['noblock', 'false']) {
      await tap(tester, 'ci-resize_rootfs');
      await tester.tap(find.text(choice).last);
      await tester.pumpAndSettle();
      expect(page.text, '${header}resize_rootfs: $choice\n');
    }
    // A text, not the boolean.
    await type(tester, 'ci-yaml', '${header}resize_rootfs: "true"\n');
    expect(find.text(otherForm), findsOneWidget);
  });

  testWidgets('a_text_is_written_when_it_is_typed', (tester) async {
    final page = await open(tester, header);
    await add(tester, 'timezone');
    expect(page.text, header);
    expect(hasFocus(tester, 'ci-timezone'), isTrue);
    await type(tester, 'ci-timezone', 'Asia/Bangkok');
    expect(page.text, '${header}timezone: Asia/Bangkok\n');

    // Emptied, it stays, and gets its place and comments back.
    const text = '${header}timezone: UTC # home\nlocale: C\n';
    await type(tester, 'ci-yaml', text);
    await type(tester, 'ci-timezone', '');
    expect(page.text, '${header}locale: C\n');
    expect(field('ci-timezone'), findsOneWidget);
    await type(tester, 'ci-timezone', 'GMT');
    expect(page.text, text.replaceFirst('UTC', 'GMT'));

    // Taken out of the YAML, it goes. Back again, it leaves the focus there.
    await tester.showKeyboard(field('ci-yaml'));
    await type(tester, 'ci-yaml', header);
    expect(field('ci-timezone'), findsNothing);
    await type(tester, 'ci-yaml', text);
    expect(field('ci-timezone'), findsOneWidget);
    expect(hasFocus(tester, 'ci-yaml'), isTrue);
  });

  testWidgets('an_example_ends_the_memory_of_an_emptied_field', (tester) async {
    final page = await open(tester, '${header}timezone: UTC\n');
    await type(tester, 'ci-timezone', '');
    await add(tester, 'swap');
    await type(tester, 'ci-timezone', 'GMT');
    expect(page.text, contains('swap:'));
    expect(page.text, endsWith('timezone: GMT\n'));
  });

  testWidgets('a_message_keeps_its_line_breaks', (tester) async {
    const text =
        '${header}final_message: |\n  done\n  bye\nlocale: |\n  C\n  D\n';
    final page = await open(tester, text);
    await type(tester, 'ci-final_message', 'done\nbye now\n');
    expect(page.text, text.replaceFirst('bye', 'bye now'));
    // Enter behind the first line, to go on.
    await type(tester, 'ci-final_message', 'done\n');
    expect(shown(tester, 'ci-final_message'), 'done\n');
    await type(tester, 'ci-final_message', 'done\nbye\n');
    expect(page.text, text);
    // A field of one line would lose them.
    expect(isOpen(tester, 'ci-locale'), isFalse);
  });

  testWidgets('a_list_starts_with_a_row', (tester) async {
    final page = await open(tester, header);
    await add(tester, 'ssh_import_id');
    expect(hasFocus(tester, 'ci-ssh_import_id.0'), isTrue);
    await type(tester, 'ci-ssh_import_id.0', 'gh:alice');
    expect(page.text, '${header}ssh_import_id:\n  - "gh:alice"\n');
    await type(tester, 'ci-ssh_import_id.0', '');
    expect(page.text, header);
    expect(field('ci-ssh_import_id.0'), findsOneWidget);
  });

  testWidgets('an_example_lands_in_the_yaml_selected', (tester) async {
    final ntp = settings.singleWhere((s) => s.key == 'ntp').example!;
    for (final width in [wide, phone]) {
      final page = await open(tester, '${header}timezone: UTC', width: width);
      await add(tester, 'ntp');
      expect(page.text, '${header}timezone: UTC\n\n$ntp');
      expect(yaml(tester), page.text);
      expect(field('ci-yaml'), findsOneWidget);
      expect(hasFocus(tester, 'ci-yaml'), isTrue);
      final selection = typing(tester, 'ci-yaml').selection;
      expect(selection.textInside(page.text), ntp.trimRight());
      await tester.pumpWidget(const SizedBox());
    }
  });

  testWidgets('a_long_yaml_scrolls_to_the_example', (tester) async {
    final text = '${header}write_files:\n${'  - path: /a\n' * 60}';
    for (final width in [wide, phone]) {
      await open(tester, text, width: width);
      await add(tester, 'ntp');
      final state = tester.state<EditableTextState>(
        find.descendant(
          of: field('ci-yaml'),
          matching: find.byType(EditableText),
        ),
      );
      final selection = state.textEditingValue.selection;
      for (final offset in [selection.start, selection.end]) {
        final box = state.renderEditable;
        final caret = box.getLocalRectForCaret(TextPosition(offset: offset));
        final y = box.localToGlobal(caret.center).dy;
        expect(y, inInclusiveRange(0, 900), reason: '$width');
      }
      await tester.pumpWidget(const SizedBox());
    }
  });

  testWidgets('undo_takes_an_example_out', (tester) async {
    const text = '${header}timezone: UTC\n';
    final page = await open(tester, text);
    await tester.pump(pause);
    await add(tester, 'ntp');
    await tester.pump(pause);
    await tester.sendKeyDownEvent(LogicalKeyboardKey.control);
    await tester.sendKeyEvent(LogicalKeyboardKey.keyZ);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.control);
    await tester.pumpAndSettle();
    expect(page.text, text);
    expect(yaml(tester), text);
  });

  testWidgets('an_example_that_does_not_fit_is_refused', (tester) async {
    const text = '#cloud-config\n{timezone: UTC}\n';
    final page = await open(tester, text, width: phone);
    await add(tester, 'ntp');
    expect(page.text, text);
    expect(find.textContaining("can't be added here"), findsAtLeastNWidgets(1));
    expect(field('ci-timezone'), findsOneWidget);
  });

  testWidgets('a_setting_in_the_yaml_shows_its_field', (tester) async {
    await open(tester, header);
    expect(field('ci-timezone'), findsNothing);
    await type(tester, 'ci-yaml', '${header}timezone: UTC\nssh_pwauth: off\n');
    expect(shown(tester, 'ci-timezone'), 'UTC');
    expect(onOff(tester, 'ssh_pwauth').value, isFalse);
    // It isn't one of those without a field.
    expect(find.textContaining('in the YAML:'), findsNothing);

    await type(tester, 'ci-yaml', '${header}timezone: [UTC]\n');
    expect(isOpen(tester, 'ci-timezone'), isFalse);
    expect(find.text(otherForm), findsOneWidget);
    expect(field('ci-ssh_pwauth'), findsNothing);
  });

  testWidgets('broken_yaml_locks_them_all', (tester) async {
    const text = '''
#cloud-config
package_upgrade: true
timezone: UTC
runcmd: [ls]
resize_rootfs: true
write_files:
  - path: /a
''';
    final page = await open(tester, text);
    await type(tester, 'ci-yaml', '$text"');
    expect(onOff(tester, 'package_upgrade').onChanged, isNull);
    for (final key in [
      'ci-timezone',
      'ci-runcmd.0',
      'ci-write_files.0.path',
      'ci-write_files.0.content',
    ]) {
      expect(isOpen(tester, key), isFalse, reason: key);
    }
    for (final key in ['ci-timezone-remove', 'ci-runcmd-remove']) {
      expect(tester.widget<IconButton>(field(key)).onPressed, isNull);
    }
    await openList(tester);
    expect(field('setting-search'), findsNothing);
    expect(page.text, '$text"');
  });

  testWidgets('a_refused_change_puts_the_field_back', (tester) async {
    const text = '''
#cloud-config
package_upgrade: &on true
package_update: *on
resize_rootfs: true
timezone: UTC
write_files:
  - path: /a
''';
    final page = await open(tester, text);
    Future<void> refused(Future<void> Function() change) async {
      await change();
      expect(find.textContaining('alias'), findsAtLeastNWidgets(1));
      expect(page.text, text);
      expect(onOff(tester, 'package_upgrade').value, isTrue);
      expect(find.text('true'), findsOneWidget);
      expect(shown(tester, 'ci-timezone'), 'UTC');
      expect(shown(tester, 'ci-write_files.0.path'), '/a');
      expect(shown(tester, 'ci-write_files.0.content'), '');
      expect(field('ci-ssh_pwauth'), findsNothing);
    }

    await refused(() => press(tester, 'ci-package_upgrade'));
    await refused(() async {
      await press(tester, 'ci-resize_rootfs');
      await tester.tap(find.text('noblock').last);
      await tester.pumpAndSettle();
    });
    await refused(() => type(tester, 'ci-timezone', 'GMT'));
    await refused(() => type(tester, 'ci-write_files.0.path', '/b'));
    await refused(() => type(tester, 'ci-write_files.0.content', 'x'));
    await refused(() => press(tester, 'ci-timezone-remove'));
    await refused(() => add(tester, 'ssh_pwauth'));
  });

  testWidgets('apt_is_hidden_for_alpine', (tester) async {
    for (final (os, has, hasNot) in [
      ('Alpine', ['apk_repos', 'resolv_conf'], ['apt', 'wireguard']),
      (
        'Debian',
        ['apt', 'ssh_import_id'],
        ['apk_repos', 'snap', 'wireguard', 'ansible'],
      ),
      ('Ubuntu', ['apt', 'snap', 'wireguard'], ['resolv_conf']),
      ('Fedora', ['yum_repos'], ['ubuntu_pro', 'ssh_import_id']),
    ]) {
      await open(tester, header, target: image(os));
      await openList(tester);
      expect(listed(tester), containsAll(has), reason: os);
      expect(listed(tester).toSet().intersection({...hasNot}), isEmpty);
      expect(find.textContaining('Only for'), findsNothing);
      await tester.pumpWidget(const SizedBox());
    }
  });

  testWidgets('without_an_image_systems_are_named', (tester) async {
    await open(tester, header);
    await openList(tester);
    expect(listed(tester), [for (final setting in settings) setting.key]);
    Finder named(String key, String systems) => find.descendant(
      of: field('setting-$key'),
      matching: find.textContaining(' $systems.'),
    );
    expect(
      named('apt', 'Only for Debian, Devuan, Kali, Mint, Ubuntu'),
      findsOneWidget,
    );
    expect(named('apk_repos', 'Only for Alpine'), findsOneWidget);
    // The shorter way to say it.
    expect(named('ntp', 'Not for Archlinux, Cachyos'), findsOneWidget);
  });

  testWidgets('a_system_the_app_does_not_know_is_like_no_image', (
    tester,
  ) async {
    await open(
      tester,
      '${header}manage_resolv_conf: true\n',
      target: image('Newlinux'),
    );
    expect(find.text('Only for Alpine.'), findsOneWidget);
    await openList(tester);
    expect(listed(tester), [for (final setting in settings) setting.key]);
    expect(find.textContaining('Cloud-init skips this'), findsNothing);
  });

  testWidgets('a_key_without_a_field_says_it_above_the_yaml', (tester) async {
    const text =
        '${header}wireguard: {}\nansible: {}\nswap: {}\n'
        'manage_resolv_conf: true\n';
    Finder above(String line) => find.descendant(
      of: find.byKey(const ValueKey('ci-skipped')),
      matching: find.text(line),
    );
    await open(tester, text, target: image('Debian'));
    // The last one has a field, which says it.
    expect(
      above(
        '`wireguard`: Cloud-init skips this on Debian.\n'
        '`ansible`: Cloud-init skips this on Debian.',
      ),
      findsOneWidget,
    );
    await tester.pumpWidget(const SizedBox());

    await open(tester, '${header}wireguard: {}\n');
    expect(above('`wireguard`: Only for Mint, Ubuntu.'), findsOneWidget);
    await tester.pumpWidget(const SizedBox());

    await open(tester, text, target: image('Ubuntu'));
    expect(field('ci-skipped'), findsNothing);
  });

  testWidgets('a_field_says_where_cloud_init_skips_it', (tester) async {
    const text =
        '${header}ssh_import_id: ["gh:a"]\nmanage_resolv_conf: true\n'
        'timezone: UTC\n';
    for (final (target, notes) in [
      (image('Debian'), ['Cloud-init skips this on Debian.']),
      (image('Alpine'), <String>[]),
      (
        null,
        [
          'Only for Debian, Devuan, Kali, Mint, Ubuntu, Alpine.',
          'Only for Alpine.',
        ],
      ),
    ]) {
      await open(tester, text, target: target);
      expect(onOff(tester, 'manage_resolv_conf').onChanged, isNotNull);
      final shown = find.textContaining(RegExp('^(Cloud-init skips|Only for)'));
      expect([
        for (final note in tester.widgetList<Text>(shown)) note.data,
      ], notes);
      await tester.pumpWidget(const SizedBox());
    }
  });

  testWidgets('used_settings_cannot_be_added_twice', (tester) async {
    final page = await open(tester, '${header}timezone: UTC\nntp: {}\n');
    await openList(tester);
    for (final key in ['timezone', 'ntp']) {
      expect(canAdd(tester, key), isFalse, reason: key);
    }
    expect(canAdd(tester, 'hostname'), isTrue);
    expect(find.textContaining('Already added.'), findsNWidgets(2));
    await type(tester, 'setting-search', 'timezone');
    await tap(tester, 'setting-timezone');
    expect(field('setting-search'), findsOneWidget);
    await tap(tester, 'setting-close');

    // Also while it is still empty.
    await add(tester, 'hostname');
    expect(page.text, isNot(contains('hostname')));
    await openList(tester);
    expect(canAdd(tester, 'hostname'), isFalse);
  });

  testWidgets('remove_asks_only_for_more_than_one_value', (tester) async {
    final page = await open(
      tester,
      '${header}runcmd:\n  # one\n  - ls\n  - df\nbootcmd: [ls]\n',
    );
    await press(tester, 'ci-bootcmd-remove');
    expect(page.text, '${header}runcmd:\n  # one\n  - ls\n  - df\n');

    await press(tester, 'ci-runcmd-remove');
    expect(find.text('Remove 2 values?'), findsOneWidget);
    await tester.tap(find.text('Cancel'));
    await tester.pumpAndSettle();
    expect(page.text, contains('- ls\n  - df\n'));
    await press(tester, 'ci-runcmd-remove');
    await tap(tester, 'confirm');
    // Comments stay, as with the other fields.
    expect(page.text, '$header  # one\n');
    expect(field('ci-runcmd-add'), findsNothing);

    // One that isn't in the YAML yet. The focus doesn't jump elsewhere.
    await tester.showKeyboard(field('ci-user'));
    await add(tester, 'timezone');
    await press(tester, 'ci-timezone-remove');
    expect(field('ci-timezone'), findsNothing);
    expect(hasFocus(tester, 'ci-user'), isFalse);
  });

  testWidgets('commands_and_files_round_trip', (tester) async {
    final page = await open(tester, header);
    await add(tester, 'runcmd');
    expect(hasFocus(tester, 'ci-runcmd.0'), isTrue);
    await type(tester, 'ci-runcmd.0', 'echo "a: b" > /etc/a # no comment');
    await press(tester, 'ci-runcmd-add');
    await type(tester, 'ci-runcmd.1', 'true');
    const commands =
        'runcmd:\n'
        '  - "echo \\"a: b\\" > /etc/a # no comment"\n'
        '  - "true"\n';
    expect(page.text, '$header$commands');

    await add(tester, 'write_files');
    expect(hasFocus(tester, 'ci-write_files.0.path'), isTrue);
    expect(page.text, '$header$commands');
    await type(tester, 'ci-write_files.0.path', '/etc/motd');
    const script = '#!/bin/sh\n\n  echo hi  \n';
    await type(tester, 'ci-write_files.0.content', script);
    const file =
        'write_files:\n'
        '  - path: /etc/motd\n'
        '    content: |\n'
        '      #!/bin/sh\n'
        '\n'
        '        echo hi  \n';
    // Without permissions it is 0644 for cloud-init.
    expect(page.text, '$header$commands$file');
    await type(tester, 'ci-write_files.0.permissions', '0755');
    expect(page.text, '$header$commands$file    permissions: "0755"\n');
    expect(shown(tester, 'ci-write_files.0.content'), script);

    // Back from the YAML.
    await type(
      tester,
      'ci-yaml',
      page.text
          .replaceFirst('/etc/motd', '/etc/issue')
          .replaceFirst('content: |', 'content: |-')
          .replaceFirst('"0755"', '0600')
          .replaceFirst('- "true"', '- "false"'),
    );
    expect(shown(tester, 'ci-write_files.0.path'), '/etc/issue');
    expect(
      shown(tester, 'ci-write_files.0.content'),
      script.substring(0, script.length - 1),
    );
    expect(shown(tester, 'ci-write_files.0.permissions'), '0600');
    expect(shown(tester, 'ci-runcmd.1'), 'false');
  });

  testWidgets('a_command_as_a_list_is_locked', (tester) async {
    const text = '''
#cloud-config
runcmd:
  - [ls, -l] # all
  - df
  - |
    if true; then
      df
    fi
''';
    final page = await open(tester, text);
    expect(shown(tester, 'ci-runcmd.0'), 'ls -l');
    expect(isOpen(tester, 'ci-runcmd.0'), isFalse);
    expect(isOpen(tester, 'ci-runcmd.1'), isTrue);
    await type(tester, 'ci-runcmd.1', 'df -h');
    expect(page.text, text.replaceFirst('- df', '- df -h'));

    // Several lines stay one command.
    await type(tester, 'ci-runcmd.2', 'if true; then\n  du\nfi\n');
    final edited = text
        .replaceFirst('- df', '- df -h')
        .replaceFirst('  df\n', '  du\n');
    expect(page.text, edited);
    await press(tester, 'ci-runcmd.0.remove');
    expect(page.text, edited.replaceFirst('  - [ls, -l] # all\n', ''));
    expect(isOpen(tester, 'ci-runcmd.0'), isTrue);
  });

  testWidgets('a_file_changes_key_by_key', (tester) async {
    const text = '''
#cloud-config
write_files:
  # the first
  - content: a # one
    owner: www-data
    path: /a # where
    permissions: 0600
  - path: /b
    encoding: b64
    content: Yg==
  - /c
  - path: /d
''';
    final page = await open(tester, text);
    await type(tester, 'ci-write_files.0.path', '/aa');
    expect(page.text, text.replaceFirst('/a #', '/aa #'));
    // Its key goes, and comes back with its comment.
    await type(tester, 'ci-write_files.0.path', '');
    expect(page.text, text.replaceFirst('    path: /a # where\n', ''));
    expect(find.text('Cloud-init needs a path.'), findsOneWidget);
    await type(tester, 'ci-write_files.0.path', '/a');
    expect(page.text, text);

    // Encoded, and not a file at all.
    expect(isOpen(tester, 'ci-write_files.1.content'), isFalse);
    expect(isOpen(tester, 'ci-write_files.1.path'), isTrue);
    expect(field('ci-write_files.2.path'), findsNothing);

    await type(tester, 'ci-write_files.3.content', 'd');
    expect(page.text, '$text    content: d\n');
    await type(tester, 'ci-write_files.3.content', '');
    await type(tester, 'ci-write_files.3.path', '');
    expect(page.text, text.replaceFirst('  - path: /d\n', ''));
    // The row stays, to type in again.
    await type(tester, 'ci-write_files.3.path', '/d');
    expect(page.text, text);
    await press(tester, 'ci-write_files.2.remove');
    expect(page.text, text.replaceFirst('  - /c\n', ''));
  });

  testWidgets('spaces_around_a_content_count', (tester) async {
    const text = '${header}write_files:\n  - path: /a\n    content: x\n';
    final page = await open(tester, text);
    await type(tester, 'ci-yaml', text.replaceFirst('x', '"  x "'));
    expect(shown(tester, 'ci-write_files.0.content'), '  x ');
    await type(tester, 'ci-write_files.0.content', '  xy ');
    expect(page.text, text.replaceFirst('x', '"  xy "'));
  });

  testWidgets('a_screen_reader_tells_rows_apart', (tester) async {
    final semantics = tester.ensureSemantics();
    await open(tester, '''
#cloud-config
runcmd: [ls, df]
write_files:
  - path: /a
  - path: /b
''');
    for (final label in [
      'Command 2',
      'Path, file 1',
      'Path, file 2',
      'Content, file 2',
      'Permissions, file 2',
    ]) {
      expect(find.bySemanticsLabel(RegExp('^$label')), findsOneWidget);
    }
    for (final what in ['Command 1', 'Command 2', 'File 1', 'File 2']) {
      expect(find.byTooltip('Remove $what'), findsOneWidget);
    }
    semantics.dispose();
  });

  testWidgets('an_unknown_key_warns_and_can_be_sent', (tester) async {
    final page = await open(tester, header);
    await tester.showKeyboard(field('ci-yaml'));
    await type(tester, 'ci-yaml', '${header}pakages: [git]\n');
    const one = "`pakages` isn't a cloud-init setting.";
    expect(find.text(one), findsOneWidget);
    expect(page.text, '${header}pakages: [git]\n');
    expect(hasFocus(tester, 'ci-yaml'), isTrue);
    await type(tester, 'ci-yaml', '${header}packages: [git]\n');
    expect(find.textContaining("isn't a cloud-init"), findsNothing);
    // Not for a word that is half-typed.
    await type(tester, 'ci-yaml', '${header}packages: [git]\ntimez');
    expect(find.textContaining("isn't a cloud-init"), findsNothing);

    await type(tester, 'ci-yaml', '${header}a: 1\nb: 1\napt_update: true\n');
    expect(find.text("`a`, `b` aren't cloud-init settings."), findsOneWidget);
  });

  testWidgets('a_phone_with_large_text_fits', (tester) async {
    tester.platformDispatcher.textScaleFactorTestValue = 2;
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    await open(tester, '''
#cloud-config
package_reboot_if_required: true
resize_rootfs: noblock
password: a
runcmd: [[ls, -l], df]
write_files:
  - path: /etc/motd
    content: hi
  - 1
''', width: phone);
    await openList(tester);
    expect(listed(tester), isNotEmpty);
    expect(tester.takeException(), isNull);
  });

  testWidgets('write_files_tab_goes_from_path_to_content_not_remove', (
    tester,
  ) async {
    await open(tester, header);
    await add(tester, 'write_files');
    expect(hasFocus(tester, 'ci-write_files.0.path'), isTrue);
    await type(tester, 'ci-write_files.0.path', '/etc/motd');
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.pump();
    expect(hasFocus(tester, 'ci-write_files.0.content'), isTrue);
  });
}
