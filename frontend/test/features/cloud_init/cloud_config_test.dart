import 'dart:async';

import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/features/cloud_init/data/cloud_config.dart';
import 'package:incusui/features/cloud_init/data/user_data.dart';
import 'package:incusui/features/cloud_init/data/yaml_comments.dart';

const sample = '''
#cloud-config
# my notes
packages: # tools
  - git   # vcs
  - htop

# clock
timezone: UTC
runcmd:
  - [ls, -l]
  - |
    echo a
    echo b
''';

/// The text after one write to [text].
String edit(String text, List<String> path, Object? value) =>
    CloudConfig.parse(text).write(path, value).text;

/// The text after a write to one row of a list.
String editItem(
  String text,
  List<String> path,
  int index,
  Object? value, {
  bool insert = false,
}) =>
    CloudConfig.parse(text).writeItem(path, index, value, insert: insert).text;

/// Refused, with a message that has nothing of the text.
Matcher refuses({List<String> without = const []}) => throwsA(
  isA<CloudEditRefused>().having(
    (e) => without.where('${e.message}$e'.contains),
    'text in the message',
    isEmpty,
  ),
);

void main() {
  test('comments_and_order_stay', () {
    // Add.
    expect(
      edit(sample, ['packages'], ['git', 'htop', 'curl']),
      sample.replaceFirst('  - htop\n', '  - htop\n  - curl\n'),
    );
    expect(
      edit(sample, ['user', 'name'], 'harumi'),
      '${sample}user:\n  name: harumi\n',
    );
    // Change.
    expect(
      edit(sample, ['packages'], ['vim', 'htop']),
      sample.replaceFirst('- git ', '- vim '),
    );
    expect(
      edit(sample, ['timezone'], 'Asia/Bangkok'),
      sample.replaceFirst('UTC', 'Asia/Bangkok'),
    );
    // Remove.
    expect(
      edit(sample, ['packages'], ['git']),
      sample.replaceFirst('  - htop\n', ''),
    );
    expect(
      edit(sample, ['packages'], ['htop']),
      sample.replaceFirst('  - git   # vcs\n', ''),
    );
    expect(
      edit(sample, ['timezone'], null),
      sample.replaceFirst('timezone: UTC\n', ''),
    );

    const user = '''
#cloud-config
user:
  # who
  name: harumi # me
  # what
  shell: /bin/bash

timezone: UTC
''';
    expect(
      edit(user, ['user', 'name'], 'mika'),
      user.replaceFirst('harumi', 'mika'),
    );
    expect(
      edit(user, ['user', 'name'], ''),
      user.replaceFirst('  name: harumi # me\n', ''),
    );
    expect(
      edit(user, ['user', 'gecos'], 'H'),
      user.replaceFirst('bash\n', 'bash\n  gecos: H\n'),
    );
  });

  test('comments_stay_when_their_setting_is_removed', () {
    var config = CloudConfig.parse('''
#cloud-config
packages: # list
  # tools
  - git # vcs
  # - htop
  # - vim
timezone: UTC
  # - not Bangkok
''');
    config = config.write(['packages'], <String>[]);
    expect(config.text, '''
#cloud-config
  # tools
  # - htop
  # - vim
timezone: UTC
  # - not Bangkok
''');
    config = config.write(['timezone'], '');
    expect(config.text, '''
#cloud-config
  # tools
  # - htop
  # - vim
  # - not Bangkok
''');
    config = config.write(['packages'], ['curl']);
    expect(config.text, '''
#cloud-config
  # tools
  # - htop
  # - vim
  # - not Bangkok
packages:
  - curl
''');

    const flat = '''
#cloud-config
packages:
- git

  # next
- htop
user:
  # who
  name: x

  # sh
''';
    expect(
      edit(flat, ['packages'], ['htop']),
      flat.replaceFirst('- git\n', ''),
    );
    expect(
      edit(flat, ['user', 'name'], null),
      flat.replaceFirst('user:\n', '').replaceFirst('  name: x\n', ''),
    );
  });

  test('comments_inside_a_removed_value_stay', () {
    expect(
      edit(
        '#cloud-config\na: [\n  [x, # x\n   # in\n   y], # y\n  z\n]\n',
        ['a'],
        ['w', 'z'],
      ),
      '#cloud-config\na: [\n   # in\n  w, # y\n  z\n]\n',
    );
    expect(
      edit(
        '#cloud-config\na:\n  - [x, # x\n    # in\n    y] # y\n',
        ['a'],
        ['w\nw\n'],
      ),
      '#cloud-config\na:\n    # in\n  - | # y\n    w\n    w\n',
    );
    expect(
      edit('#cloud-config\na:\n  - b: |\n    # in\n    c: 1\nd: 1\n', [
        'a',
      ], null),
      '#cloud-config\n    # in\nd: 1\n',
    );
  });

  test('a_comment_left_behind_a_block_does_not_get_into_it', () {
    const text = '''
#cloud-config
final_message: |
  done
packages:
  # tools
  - |
    # not a comment
  # - htop
# clock
timezone: UTC
''';
    expect(
      edit(text, ['packages'], null),
      '#cloud-config\nfinal_message: |\n  done\n# tools\n# - htop\n'
      '# clock\ntimezone: UTC\n',
    );
    // One inside brackets.
    const list =
        '#cloud-config\nruncmd:\n  - |\n    x\n'
        '  - [ls, # l\n    # in\n    -l] # a\n';
    for (final (value, written) in [
      ('ls', 'ls # a\n'),
      ('ls\n', '| # a\n    ls\n'),
    ]) {
      expect(
        editItem(list, ['runcmd'], 1, value),
        '#cloud-config\nruncmd:\n  - |\n    x\n# in\n  - $written',
      );
    }
  });

  test('a_hyphen_in_a_comment_is_no_dash', () {
    const rows = '''
#cloud-config
write_files:
  - # auto-update
    path: /a
    content: x
  - # web - "b: [c]"
    # own-line - here
    path: /b
''';
    const a = {'path': '/a', 'content': 'x'};
    const b = {'path': '/b'};
    const c = {'path': '/c'};
    String files(List<Object> files) => edit(rows, ['write_files'], files);
    expect(
      files([b]),
      rows.replaceFirst(
        '  - # auto-update\n    path: /a\n    content: x\n',
        '',
      ),
    );
    expect(
      files([a]),
      rows
          .replaceFirst('  - # web - "b: [c]"\n', '')
          .replaceFirst('    path: /b\n', ''),
    );
    expect(files([a, b, c]), '$rows  - path: /c\n');
    expect(
      files([a, c, b]),
      rows.replaceFirst('  - # web', '  - path: /c\n  - # web'),
    );
    expect(
      files([
        a,
        {'path': '/z'},
      ]),
      rows.replaceFirst('/b', '/z'),
    );

    const texts = '''
#cloud-config
runcmd:
- # a-b
  # - c-d
  one
-
  # e-f
- - # g-h
    x
  # - i-j
  - y
''';
    const list = ['x', 'y'];
    String run(List<Object> rows) => edit(texts, ['runcmd'], rows);
    expect(
      run(['two', '-', list]),
      texts.replaceFirst('one', 'two').replaceFirst('-\n', '- "-"\n'),
    );
    expect(
      run(['1\n2\n', '-', list]),
      texts
          .replaceFirst('  one\n', '  |\n  1\n  2\n')
          .replaceFirst('-\n', '- "-"\n'),
    );
    expect(run(['one', list]), texts.replaceFirst('-\n', ''));
    expect(
      run([
        'one',
        '-',
        ['y'],
      ]),
      texts
          .replaceFirst('-\n', '- "-"\n')
          .replaceFirst(
            '- - # g-h\n    x\n  # - i-j\n  - y',
            '-\n  # - i-j\n  - y',
          ),
    );
    // With an anchor, the list starts before its first dash.
    expect(
      edit('#cloud-config\na: &x # a-b\n  # - c\n  - d\n  - e\n', ['a'], ['e']),
      '#cloud-config\na: &x # a-b\n  # - c\n  - e\n',
    );
    expect(
      edit('#cloud-config\na: &x\n  !!seq # - b\n  - d\n', ['a'], ['d', 'e']),
      '#cloud-config\na: &x\n  !!seq # - b\n  - d\n  - e\n',
    );
  });

  test('a_row_is_changed_by_its_place', () {
    // Each entry of a list is a row: equal ones first, in the middle and last.
    for (final (head, rows, tail) in [
      (
        'runcmd: # list\n',
        [
          '  # own\n  - a # 1\n',
          '  - a # 2\n',
          '\n  # own\n  - b # 3\n',
          '  - a\n',
          '  - "a" # 5\n',
          '  # own\n  - a # 6\n',
        ],
        '# end\nhostname: a\n',
      ),
      (
        'runcmd: [ # list\n',
        [
          '  # own\n  a, # 1\n',
          '  b, # 2\n',
          '  # own\n  a, # 3\n',
          '  a, # 4\n',
        ],
        '] # end\n',
      ),
    ]) {
      final start = '#cloud-config\n$head';
      final text = '$start${rows.join()}$tail';
      String changed(int index, String row) =>
          '$start${([...rows]..[index] = row).join()}$tail';
      for (final (i, row) in rows.indexed) {
        expect(
          editItem(text, ['runcmd'], i, 'z'),
          changed(i, row.replaceFirst(RegExp(r'"a"|\b[ab]\b'), 'z')),
        );
        // All but its last line.
        final rest = row.substring(
          0,
          row.lastIndexOf('\n', row.length - 2) + 1,
        );
        for (final empty in [null, '']) {
          expect(editItem(text, ['runcmd'], i, empty), changed(i, rest));
        }
        final value = row.contains('b') ? 'b' : 'a';
        expect(editItem(text, ['runcmd'], i, value), text);
      }
      for (var i = 0; i <= rows.length; i++) {
        // The comment lines above a row are its own: a new row goes above them.
        final row = head.contains('[') ? '  a,\n' : '  - a\n';
        expect(
          editItem(text, ['runcmd'], i, 'a', insert: true),
          '$start${([...rows]..insert(i, row)).join()}$tail',
        );
        for (final empty in [null, '']) {
          expect(editItem(text, ['runcmd'], i, empty, insert: true), text);
        }
      }
      expect(
        editItem(text, ['runcmd'], rows.length, 'a'),
        editItem(text, ['runcmd'], rows.length, 'a', insert: true),
      );
      expect(editItem(text, ['runcmd'], rows.length, ''), text);
      for (final index in [-1, rows.length + 1]) {
        for (final insert in [true, false]) {
          expect(
            () => editItem(text, ['runcmd'], index, 'z', insert: insert),
            throwsRangeError,
          );
        }
      }
    }
  });

  test('rows_are_inserted_in_other_forms', () {
    String insert(String list, int index, [Object value = 'x']) => editItem(
      '#cloud-config\n$list',
      ['a'],
      index,
      value,
      insert: true,
    ).replaceFirst('#cloud-config\n', '');
    const line = 'a: [b, c] # n\n';
    expect(insert(line, 0), 'a: [x, b, c] # n\n');
    expect(insert(line, 1), 'a: [b, x, c] # n\n');
    expect(insert(line, 2), 'a: [b, c, x] # n\n');
    const tight = 'a: [ b # b, b\n     , # n\n     # own\n     c ]\n';
    expect(insert(tight, 0), tight.replaceFirst('b', 'x, b'));
    expect(insert(tight, 1), tight.replaceFirst(', # n\n', ', # n\n     x,\n'));

    const files = 'a:\n- |\n  # text\n# own\n- - b # b\n  - c\n-\n# own\n- d\n';
    expect(insert(files, 1), files.replaceFirst('# own', '- x\n# own'));
    expect(insert(files, 2), files.replaceFirst('-\n', '- x\n-\n'));
    expect(insert(files, 3), files.replaceFirst('-\n#', '-\n- x\n#'));
    expect(
      insert(files, 0, {'path': 'p', 'content': 'c\nd\n'}),
      files.replaceFirst('- |', '- path: p\n  content: |\n    c\n    d\n- |'),
    );
    expect(insert('', 0), 'a:\n  - x\n');
    expect(insert('a: [] # n\n', 0), 'a: # n\n  - x\n');
  });

  test('a_row_is_typed_beside_an_equal_one', () {
    const text =
        '#cloud-config\npackages:\n  - vi # mine\n  - vim # 2\n'
        '  - git\n  # own\n  - vim\n';
    var config = CloudConfig.parse(text);
    for (final typed in ['vim', 'vi', 'v', 'vi', 'vim', 'vimx']) {
      config = config.writeItem(['packages'], 0, typed);
      expect(config.text, text.replaceFirst('vi ', '$typed '));
    }
    // Cleared, and typed again in the blank row that is left on the screen.
    for (final (index, row) in [
      (0, '  - vi # mine\n'),
      (1, '  - vim # 2\n'),
      (2, '  - git\n'),
    ]) {
      config = CloudConfig.parse(text).writeItem(['packages'], index, '');
      expect(config.text, text.replaceFirst(row, ''));
      for (final typed in ['v', 'vi', 'vim']) {
        config = config.writeItem(
          ['packages'],
          index,
          typed,
          insert: typed == 'v',
        );
        expect(config.text, text.replaceFirst(row, '  - $typed\n'));
      }
    }
  });

  test('equal_rows_of_other_kinds', () {
    const blank = '#cloud-config\na:\n  - # 1\n  - # 2\n  -\n  - "" # 4\n';
    expect(
      editItem(blank, ['a'], 1, 'x'),
      blank.replaceFirst('- # 2', '- x # 2'),
    );
    expect(editItem(blank, ['a'], 0, ''), blank.replaceFirst('  - # 1\n', ''));
    expect(editItem(blank, ['a'], 3, 'x'), blank.replaceFirst('""', 'x'));
    // Another kind of value leaves the comment of its row too.
    expect(
      editItem(blank, ['a'], 1, {'path': '/a'}),
      blank.replaceFirst('- # 2', '- # 2\n    path: /a'),
    );
    expect(
      editItem(blank, ['a'], 2, {'path': '/a'}),
      blank.replaceFirst('  -\n', '  - path: /a\n'),
    );

    const file = '  - path: /a # p\n    content: x # c\n    defer: yes\n';
    const files = '#cloud-config\nwrite_files:\n$file  # own\n$file$file';
    final item = {'path': '/a', 'content': 'x', 'defer': true};
    for (final (i, before) in [
      (0, ''),
      (1, '$file  # own\n'),
      (2, '$file  # own\n$file'),
    ]) {
      final start = '#cloud-config\nwrite_files:\n$before';
      String at(String row) =>
          files.replaceRange(start.length, start.length + file.length, row);
      expect(editItem(files, ['write_files'], i, item), files);
      expect(editItem(files, ['write_files'], i, null), at(''));
      expect(
        editItem(files, ['write_files'], i, {...item, 'content': 'y\nz\n'}),
        at(file.replaceFirst('x # c', '| # c\n      y\n      z')),
      );
      expect(
        editItem(files, ['write_files'], i, {...item}..remove('content')),
        at(file.replaceFirst('    content: x # c\n', '')),
      );
    }

    const lists =
        '#cloud-config\nruncmd:\n  - [ls, -l] # 1\n  - [ls, -l] # 2\n';
    expect(
      editItem(lists, ['runcmd'], 1, ['ls', '-a']),
      lists.replaceFirst('-l] # 2', '"-a"] # 2'),
    );
    expect(
      editItem(lists, ['runcmd'], 0, 'ls\n'),
      lists.replaceFirst('[ls, -l] # 1', '| # 1\n    ls'),
    );
    const nested =
        '#cloud-config\na:\n  # own\n  - - b\n    - c\n  # d\n  - d\n';
    expect(
      editItem(nested, ['a'], 0, 'x'),
      nested.replaceFirst('- - b\n    - c\n', '- x\n'),
    );
    // The new row is the same as a removed line, but for its indent.
    expect(
      editItem('#cloud-config\na:\n  - - b\n    - c # c\n', ['a'], 0, 'c'),
      '#cloud-config\na:\n  - c\n',
    );
  });

  test('the_first_and_the_last_row', () {
    for (final (text, first) in [
      ('', 'a:\n  - x\n'),
      ('a:\n', 'a:\n  - x\n'),
      ('a: [] # none\n', 'a: # none\n  - x\n'),
    ]) {
      expect(
        editItem('#cloud-config\n$text', ['a'], 0, 'x'),
        '#cloud-config\n$first',
      );
      expect(
        editItem('#cloud-config\n$text', ['a'], 0, null),
        '#cloud-config\n$text',
      );
      expect(
        () => editItem('#cloud-config\n$text', ['a'], 1, 'x'),
        throwsRangeError,
      );
    }
    const keys = '#cloud-config\nuser:\n  keys:\n    # own\n    - x # x\n';
    expect(
      editItem('#cloud-config\n', ['user', 'keys'], 0, 'x'),
      '#cloud-config\nuser:\n  keys:\n    - x\n',
    );
    expect(
      editItem(keys, ['user', 'keys'], 0, ''),
      '#cloud-config\n    # own\n',
    );
    // What isn't a list, and what `write` refuses too.
    for (final (text, path) in [
      ('a: hunter2\n', ['a']),
      ('a: hunter2\n', ['a', 'b']),
      ('a: {hunter2: b}\n', ['a']),
      ('a: &hunter2 [x]\nb: *hunter2\n', ['a']),
      ('a: "hunter2\n', ['a']),
    ]) {
      expect(
        () => editItem('#cloud-config\n$text', path, 0, 'x2'),
        refuses(without: ['hunter2']),
      );
    }
  });

  test('a_whole_list_changes_as_little_as_it_can', () {
    const reload = 'systemctl daemon-reload', start = 'systemctl start a';
    const text = '#cloud-config\nruncmd:\n  - $reload\n  - $start # web\n';
    const both = '$text  - $reload\n';
    expect(
      edit(both, ['runcmd'], ['systemctl', start, reload]),
      both.replaceFirst(reload, 'systemctl'),
    );
    expect(
      edit(both, ['runcmd'], [start, reload]),
      both.replaceFirst('  - $reload\n', ''),
    );
    expect(edit(both, ['runcmd'], [reload, start]), text);
    const rows = '#cloud-config\na:\n  - a\n  - b\n  - a # n\n';
    expect(edit(rows, ['a'], ['z', 'b', 'a']), rows.replaceFirst('- a', '- z'));
  });

  test('lost_and_changed_comments_are_noticed', () {
    const text = '''
# top
a: # list
  # in
  - x # same
  - y # same
  - "z # text" # z
b: | # head
  # text
c: 1
''';
    bool keeps(String from, String to) =>
        keepsComments(text, text.replaceFirst(from, to));
    expect(keeps('', ''), isTrue);
    // The comment goes with its entry, or stays when only the value changes.
    expect(keeps('  - x # same\n', ''), isTrue);
    expect(keeps('  - y # same\n', ''), isTrue);
    expect(keeps('- x', '- w'), isTrue);
    expect(keeps('b: | # head\n  # text\n', ''), isTrue);
    // What is in a text is no comment.
    expect(keeps('z # text', 'z'), isTrue);
    expect(keeps('  # text\n', '  text\n'), isTrue);

    expect(keeps('# top\n', ''), isFalse);
    expect(keeps('  # in\n', ''), isFalse);
    expect(keeps(' # same', ''), isFalse);
    expect(keeps(' # head', ''), isFalse);
    expect(keeps('# in', '# i'), isFalse);
    expect(keeps('c: 1', 'c: 1 # new'), isFalse);
    expect(keeps('  # in\n  - x # same', '  - x # same\n  # in'), isFalse);
    expect(keeps(' # list\n  # in\n', ' # in\n  # list\n'), isFalse);
    // The one that was found in review.
    expect(
      keepsComments(
        'a:\n  - # auto-update\n    b: 1\n  - # web\n    b: 2\n',
        'a:\n  - # auto- # web\n    b: 2\n',
      ),
      isFalse,
    );
  });

  test('the_first_key_of_a_row_is_removed', () {
    String rest(String row) => edit(
      '#cloud-config\nwrite_files:\n$row',
      ['write_files'],
      [
        {'content': 'x'},
      ],
    ).replaceFirst('#cloud-config\nwrite_files:\n', '');
    expect(
      rest('  - path: /a # p\n    content: x # c\n'),
      '  - content: x # c\n',
    );
    expect(
      rest('  - path: /a # p\n      # in\n    content: x\n'),
      '  -\n      # in\n    content: x\n',
    );
  });

  test('a_new_key_goes_last_and_not_under_the_comment_of_another', () {
    const text = '''
#cloud-config
# clock
timezone: UTC
user:
  # the shell
  shell: /bin/sh
  # - commented out
''';
    expect(edit(text, ['packages'], ['git']), '${text}packages:\n  - git\n');
    expect(edit(text, ['user', 'name'], 'x'), '$text  name: x\n');
  });

  test('first_key_keeps_the_header', () {
    expect(emptyCloudConfig, '#cloud-config\n');
    expect(
      edit(emptyCloudConfig, ['packages'], ['git', 'htop']),
      '#cloud-config\npackages:\n  - git\n  - htop\n',
    );
    expect(
      edit('#cloud-config\n# my notes\n', ['user', 'name'], 'harumi'),
      '#cloud-config\n# my notes\nuser:\n  name: harumi\n',
    );
    expect(
      edit('#cloud-config', ['package_upgrade'], true),
      '#cloud-config\npackage_upgrade: true\n',
    );
    expect(
      edit('#cloud-config\n---\n', ['timezone'], 'UTC'),
      '#cloud-config\n---\ntimezone: UTC\n',
    );
  });

  test('last_key_leaves_the_header', () {
    const text = '#cloud-config\n# my notes\ntimezone: UTC # here\n# end\n';
    expect(
      edit(text, ['timezone'], null),
      '#cloud-config\n# my notes\n# end\n',
    );
    expect(
      edit('#cloud-config\nuser:\n  name: x\n', ['user', 'name'], null),
      emptyCloudConfig,
    );
    expect(
      edit('#cloud-config\n{timezone: UTC}\n', ['timezone'], null).trim(),
      '#cloud-config',
    );
  });

  test('last_item_removes_the_key', () {
    expect(
      edit(sample, ['packages'], <String>[]),
      '#cloud-config\n# my notes\n\n${sample.substring(sample.indexOf('# clock'))}',
    );
    expect(
      edit('#cloud-config\npackages: [git]\n', ['packages'], <String>[]),
      emptyCloudConfig,
    );
    // Not in the text: nothing to remove.
    expect(edit(sample, ['ssh_authorized_keys'], <String>[]), sample);
  });

  test('strings_stay_strings', () {
    const quoted = [
      'yes', 'On', 'n', 'NO', 'false', '012', '12', '-3', '1.5', '.5', '1e3', //
      '0x1F', '0o7', '1_000', '.inf', '1:30', '~', 'null', '2026-12-23', '=',
      '<<', '#1', 'a: b', 'a #b', ' x', 'x ', '- x', '{a}', '*a', '@x', '%x',
      "'x", 'x:', 'a?b', 'libc6:i386',
    ];
    const bare = [
      'ไทย', '日本', 'Asia/Bangkok', 'python3.13', 'g++', 'sed s/a\\/b/', //
      'ssh-ed25519 AAAAC3Nz harumi@pc',
    ];
    for (final value in [...quoted, ...bare]) {
      final written = quoted.contains(value) ? '"$value"' : value;
      final one = CloudConfig.parse(sample).write(['hostname'], value);
      expect(one.text, '${sample}hostname: $written\n');
      expect(one.read(['hostname']), value);

      final changed = CloudConfig.parse(sample).write(['timezone'], value);
      expect(changed.text, contains('\ntimezone: $written\n'));

      final item = CloudConfig.parse(sample)
          .write(['packages'], ['git', 'htop', value]);
      expect(item.text, contains('  - htop\n  - $written\n'));
      expect(item.read(['packages']), ['git', 'htop', value]);
    }

    // Older PyYAML doesn't know \/, and none takes a raw control character.
    expect(
      edit(emptyCloudConfig, ['a'], '#!/bin/sh\n\techo "\\" \x01\u0085'),
      '#cloud-config\na: "#!/bin/sh\\n\\techo \\"\\\\\\" \\x01\\x85"\n',
    );
    for (final value in ['a\nb\n', '\n', '  a\n\nb  ', 'a\r\nb', '\u2028🎉']) {
      final config = CloudConfig.parse(sample).write(['hostname'], value);
      expect(config.read(['hostname']), value);
      expect(CloudConfig.parse(config.text).read(['hostname']), value);
    }
  });

  test('values_are_read_as_cloud_init_reads_them', () {
    final config = CloudConfig.parse('''
#cloud-config
a: yes
b: Off
c: "yes"
d: 0644
e: 12
f: 1:30
g: true
s: !!str yes
h:
''');
    expect(config.read(['a']), true);
    expect(config.read(['b']), false);
    expect(config.read(['c']), 'yes');
    // Not a number that all YAML versions agree on: as it is written.
    expect(config.read(['d']), '0644');
    expect(config.read(['e']), 12);
    expect(config.read(['f']), '1:30');
    expect(config.read(['g']), true);
    expect(config.read(['s']), 'yes');
    expect(config.read(['h']), null);
    expect(config.read(['x', 'y']), null);
    expect(config.read(['a', 'y']), null);

    expect(config.write(['a'], true).text, config.text);
    expect(config.write(['a'], false).text, contains('\na: false\n'));
    expect(config.write(['a'], 'yes').text, contains('\na: "yes"\n'));
    expect(config.write(['h'], null).text, isNot(contains('h:')));
  });

  test('windows_line_breaks', () {
    final text = sample.replaceAll('\n', '\r\n');
    String windows(String text) => text.replaceAll('\n', '\r\n');

    expect(CloudConfig.parse(text).problem, isNull);
    expect(
      edit(text, ['packages'], ['git', 'htop', 'curl']),
      windows(sample.replaceFirst('  - htop\n', '  - htop\n  - curl\n')),
    );
    expect(
      edit(text, ['timezone'], 'Asia/Bangkok'),
      windows(sample.replaceFirst('UTC', 'Asia/Bangkok')),
    );
    expect(
      edit(text, ['timezone'], null),
      windows(sample.replaceFirst('timezone: UTC\n', '')),
    );
    expect(
      edit(text, ['user', 'name'], 'x'),
      windows('${sample}user:\n  name: x\n'),
    );
    expect(
      edit('#cloud-config\r\n', ['packages'], ['git']),
      '#cloud-config\r\npackages:\r\n  - git\r\n',
    );
    expect(
      edit('#cloud-config\r\ntimezone: UTC\r\n', ['timezone'], null),
      '#cloud-config\r\n',
    );
  });

  test('an_unchanged_value_leaves_the_text_alone', () {
    const text =
        '#cloud-config\npackages: [ "git",  htop ]\ntimezone:   "UTC"\n\n\n# end';
    final config = CloudConfig.parse(text);
    expect(config.write(['packages'], ['git', 'htop']).text, text);
    expect(config.write(['timezone'], 'UTC').text, text);
    expect(config.write(['hostname'], '').text, text);
  });

  test('a_text_without_a_last_line_break', () {
    const text = '#cloud-config\nruncmd:\n  - |\n    echo a';
    expect(edit(text, ['timezone'], 'UTC'), '$text\ntimezone: UTC\n');
    expect(
      edit('#cloud-config\npackages:\n  - git', ['packages'], ['git', 'vim']),
      '#cloud-config\npackages:\n  - git\n  - vim\n',
    );
  });

  test('lists_in_other_forms', () {
    expect(
      edit(
        '#cloud-config\npackages: [git, htop] # x\n',
        ['packages'],
        ['git', 'a, b'],
      ),
      '#cloud-config\npackages: [git, "a, b"] # x\n',
    );
    const flat = '#cloud-config\npackages:\n- git\n- htop\ntimezone: UTC\n';
    expect(
      edit(flat, ['packages'], ['git', 'htop', 'vim']),
      flat.replaceFirst('- htop\n', '- htop\n- vim\n'),
    );
    expect(
      edit(flat, ['packages'], ['git']),
      flat.replaceFirst('- htop\n', ''),
    );
    // A key or an item that has no value yet.
    expect(
      edit('#cloud-config\npackages:\ntimezone: UTC\n', ['packages'], ['git']),
      '#cloud-config\npackages:\n  - git\ntimezone: UTC\n',
    );
    expect(
      edit(
        '#cloud-config\npackages:\n  - git\n  -\n',
        ['packages'],
        ['git', 'vim'],
      ),
      '#cloud-config\npackages:\n  - git\n  - vim\n',
    );
  });

  test('other_indents_and_blocks_that_keep_blank_lines', () {
    const wide = '''
#cloud-config
write_files:
    -   path: /a
        content: a
final_message: |+
    done


''';
    expect(edit(wide, ['timezone'], 'UTC'), '${wide}timezone: UTC\n');
    expect(
      edit(
        wide,
        ['write_files'],
        [
          {'path': '/a', 'content': 'a'},
          {'path': '/b', 'content': 'b'},
        ],
      ),
      wide.replaceFirst(
        'content: a\n',
        'content: a\n    - path: /b\n      content: b\n',
      ),
    );
    // In the place of a row that is only a dash.
    expect(
      edit(
        wide.replaceFirst('content: a\n', 'content: a\n    -\n'),
        ['write_files'],
        [
          {'path': '/a', 'content': 'a'},
          {'path': '/b', 'content': 'b'},
        ],
      ),
      wide.replaceFirst(
        'content: a\n',
        'content: a\n    - path: /b\n      content: b\n',
      ),
    );
    expect(
      edit(wide, ['final_message'], null),
      '#cloud-config\nwrite_files:\n    -   path: /a\n        content: a\n',
    );
  });

  test('items_from_read_are_passed_back_untouched', () {
    const text = '''
#cloud-config
packages:
  - git # vcs
  - [nginx, 1.24.0]   # pinned
  - snap: [ {name: x}, [ "y", --classic ] ]
runcmd:
  - [ls, -l]
  - echo a
  - |
    echo b
  - [ touch, 0644 ]
''';
    final config = CloudConfig.parse(text);
    final commands = config.read(['runcmd'])! as List<Object?>;
    expect(commands, [
      ['ls', '-l'],
      'echo a',
      'echo b\n',
      ['touch', '0644'],
    ]);
    List<Object> rows(String key) => [
      ...(config.read([key])! as List<Object?>).cast<Object>(),
    ];

    expect(
      config.write(['runcmd'], rows('runcmd')..[1] = 'echo z').text,
      text.replaceFirst('echo a', 'echo z'),
    );
    expect(
      config.write(['runcmd'], [...rows('runcmd'), 'date']).text,
      '$text  - date\n',
    );
    expect(
      config.write(['runcmd'], rows('runcmd')..removeAt(1)).text,
      text.replaceFirst('  - echo a\n', ''),
    );
    expect(
      config.write(['packages'], rows('packages')..removeAt(0)).text,
      text.replaceFirst('  - git # vcs\n', ''),
    );
    // Several at once: what stays is still not touched.
    expect(
      config
          .write(['runcmd'], [rows('runcmd')[0], 'new', rows('runcmd')[3]])
          .text,
      text.replaceFirst('  - echo a\n  - |\n    echo b\n', '  - new\n'),
    );
  });

  test('files_change_key_by_key', () {
    const text = '''
#cloud-config
write_files:
  - path: /etc/a # first
    content: |
      one
      two
    permissions: 0644
    defer: yes
  # second
  - content: b
    path: /etc/b
''';
    final config = CloudConfig.parse(text);
    final files = (config.read(['write_files'])! as List<Object?>)
        .cast<Map<Object?, Object?>>();
    expect(files[0], {
      'path': '/etc/a',
      'content': 'one\ntwo\n',
      'permissions': '0644',
      'defer': true,
    });

    expect(
      config
          .write(
            ['write_files'],
            [
              {...files[0], 'content': 'three\n'},
              files[1],
            ],
          )
          .text,
      text.replaceFirst('      one\n      two\n', '      three\n'),
    );
    expect(
      config
          .write(
            ['write_files'],
            [
              files[0],
              {...files[1], 'permissions': '0600'},
            ],
          )
          .text,
      '$text    permissions: "0600"\n',
    );
    expect(
      config
          .write(
            ['write_files'],
            [
              {...files[0]}..remove('path'),
              files[1],
            ],
          )
          .read(['write_files']),
      [
        {...files[0]}..remove('path'),
        files[1],
      ],
    );
    final added = config.write(
      ['write_files'],
      [
        ...files,
        {'path': '/etc/c', 'content': 'c', 'permissions': '0755'},
      ],
    );
    expect(
      added.text,
      '$text  - path: /etc/c\n    content: c\n    permissions: "0755"\n',
    );
  });

  test('texts_with_line_breaks_are_blocks', () {
    const text = '#cloud-config\na: x # c\nruncmd:\n  - ls\n# end\n';
    for (final (value, a, item) in [
      ('one\n  two\n', '| # c\n  one\n    two', '|\n    one\n      two'),
      ('one\n\ntwo', '|- # c\n  one\n\n  two', '|-\n    one\n\n    two'),
      ('one\n\n', '|+ # c\n  one\n', '|+\n    one\n'),
      ('\n\tone: #1\n', '| # c\n\n  \tone: #1', '|\n\n    \tone: #1'),
      ('#!/bin/sh\nx\n', '| # c\n  #!/bin/sh\n  x', '|\n    #!/bin/sh\n    x'),
    ]) {
      expect(edit(text, ['a'], value), text.replaceFirst('x # c', a));
      expect(
        edit(text, ['runcmd'], ['ls', value]),
        text.replaceFirst('ls\n', 'ls\n  - $item\n'),
      );
      expect(
        edit(emptyCloudConfig, ['user', 'name'], value),
        '#cloud-config\nuser:\n  name: $item\n',
      );
      final windows = CloudConfig.parse(text.replaceAll('\n', '\r\n'))
          .write(['a'], value);
      expect(
        windows.text,
        text.replaceFirst('x # c', a).replaceAll('\n', '\r\n'),
      );
      expect(windows.read(['a']), value);
    }

    // No block can hold these, or not in this place.
    for (final (value, written) in [
      (' one\ntwo\n', r'" one\ntwo\n"'),
      ('\n one\n', r'"\n one\n"'),
      ('\n\n', r'"\n\n"'),
      ('one\r\ntwo\n', r'"one\r\ntwo\n"'),
      (
        'one\n\x1b\u0085\u2028\u2029\ufeff',
        r'"one\n\x1b\x85\u2028\u2029\ufeff"',
      ),
    ]) {
      expect(edit(text, ['a'], value), text.replaceFirst('x', written));
    }
    expect(
      edit('#cloud-config\nruncmd: [ls]\n', ['runcmd'], ['ls', 'a\nb\n']),
      '#cloud-config\nruncmd: [ls, "a\\nb\\n"]\n',
    );
    // A blank line behind it can't be told from those in the value.
    const blank = '#cloud-config\na: |\n   one\n\nb: 1\n';
    final more = blank.replaceFirst('|', '|+');
    expect(edit(blank, ['a'], 'one\n\n'), more);
    expect(edit(more, ['a'], 'one\n'), blank);
  });

  test('a_block_stays_a_block', () {
    const text = '''
#cloud-config
write_files:
  - content: |+ # the script
        one
          two

    path: /a
last: 1
''';
    CloudConfig content(String value) => CloudConfig.parse(text).write(
      ['write_files'],
      [
        {'content': value, 'path': '/a'},
      ],
    );
    const old = '|+ # the script\n        one\n          two\n\n';
    for (final (value, written) in [
      ('one\n  twos\n\n', '|+ # the script\n        one\n          twos\n\n'),
      ('one\n  two\n', '| # the script\n        one\n          two\n\n'),
      ('one\n\ntwo', '|- # the script\n        one\n\n        two\n\n'),
      ('one', 'one # the script\n\n'),
      (' one\n', '" one\\n" # the script\n\n'),
    ]) {
      expect(content(value).text, text.replaceFirst(old, written));
      expect(
        content(value).write(['last'], null).text,
        isNot(contains('last')),
      );
    }
    // A folded text can't stay folded: its breaks aren't the ones in the text.
    expect(
      edit('#cloud-config\na: >-\n  one\n  two\nb: 1\n', ['a'], 'one\ntwo\n'),
      '#cloud-config\na: |\n  one\n  two\nb: 1\n',
    );
  });

  test('a_script_goes_into_an_empty_or_other_value_as_a_block', () {
    const script = '#!/bin/sh\nls\n';
    for (final (old, written) in [
      ('a:\n', 'a: |\n  #!/bin/sh\n  ls\n'),
      ('a: # note\n', 'a: | # note\n  #!/bin/sh\n  ls\n'),
      ('a: ~\n', 'a: |\n  #!/bin/sh\n  ls\n'),
      ('a: |\n', 'a: |\n  #!/bin/sh\n  ls\n'),
      ('a: |- # note\n', 'a: | # note\n  #!/bin/sh\n  ls\n'),
      ('a: # note\n  x # y\n', 'a: # note\n  | # y\n  #!/bin/sh\n  ls\n'),
      ('a: [x, y] # note\n', 'a: | # note\n  #!/bin/sh\n  ls\n'),
      ('a:\n  # in\n  - x\n', 'a: |\n  #!/bin/sh\n  ls\n  # in\n'),
    ]) {
      final result = edit('#cloud-config\n${old}b: 1\n', ['a'], script);
      if (old.contains('# in')) {
        // The comment is moved to the left, out of the block.
        expect(result, contains('  ls\n# in\nb: 1\n'));
      } else {
        expect(result, '#cloud-config\n${written}b: 1\n');
      }
    }

    const rows = '#cloud-config\nruncmd:\n  - [ls, -l] # c\n  -\n  - x\n';
    expect(
      edit(
        rows,
        ['runcmd'],
        [
          script,
          ['ls', '-l'],
          'x',
        ],
      ),
      '#cloud-config\nruncmd:\n  - |\n    #!/bin/sh\n    ls\n'
      '  - [ls, -l] # c\n  - x\n',
    );
    expect(
      edit(
        '#cloud-config\nruncmd:\n  - [ls, -l] # c\n  -\n',
        ['runcmd'],
        [script, 'y\nz'],
      ),
      '#cloud-config\nruncmd:\n  - | # c\n    #!/bin/sh\n    ls\n'
      '  - |-\n    y\n    z\n',
    );

    // A half-typed block with the next key right below.
    const file = '''
#cloud-config
write_files:
  - path: /a
    content: |
    permissions: "0644"
''';
    for (final (value, written) in [
      (script, '|\n      #!/bin/sh\n      ls'),
      ('x', 'x'),
    ]) {
      expect(
        edit(
          file,
          ['write_files'],
          [
            {'path': '/a', 'content': value, 'permissions': '0644'},
          ],
        ),
        file.replaceFirst('|', written),
      );
    }
    expect(
      edit(
        file,
        ['write_files'],
        [
          {'path': '/a', 'permissions': '0644'},
        ],
      ),
      file.replaceFirst('    content: |\n', ''),
    );
    expect(
      edit('#cloud-config\na: |\nb: 1\n', ['a'], null),
      '#cloud-config\nb: 1\n',
    );
  });

  test('an_empty_list_can_be_filled', () {
    String fill(String list) => edit(
      '#cloud-config\n${list}b: 1\n',
      ['a'],
      ['x', 'y\nz\n'],
    ).replaceFirst('#cloud-config\n', '').replaceFirst('b: 1\n', '');
    const items = '  - x\n  - |\n    y\n    z\n';
    expect(fill('a: []\n'), 'a:\n$items');
    expect(fill('a: [ ] # none\n'), 'a: # none\n$items');
    expect(fill('a: [\n  # none\n]\n'), 'a: [\n  # none\nx, "y\\nz\\n"]\n');
    expect(
      edit('#cloud-config\n{a: [], b: {}}\n', ['a'], ['x', 'w']),
      '#cloud-config\n{a: [x, w], b: {}}\n',
    );
    for (final (user, written) in [
      ('{}', '{name: x}'),
      ('{ } # me', '{ name: x} # me'),
    ]) {
      expect(
        edit('#cloud-config\nuser: $user\n', ['user', 'name'], 'x'),
        '#cloud-config\nuser: $written\n',
      );
    }
  });

  test('comments_stay_in_lists_in_brackets', () {
    const head = '#cloud-config\n';
    String keys(String text, List<String> keys) =>
        edit('$head$text', ['a'], keys).substring(head.length);

    const lines =
        'a: [\n  A, # laptop\n  # old\n  B, # phone\n  C # pad\n] # k\n';
    expect(keys(lines, ['B', 'C']), lines.replaceFirst('  A, # laptop\n', ''));
    expect(keys(lines, ['A', 'C']), lines.replaceFirst('  B, # phone\n', ''));
    expect(keys(lines, ['A', 'B']), lines.replaceFirst('  C # pad\n', ''));
    expect(keys(lines, ['A', 'X', 'C']), lines.replaceFirst('B', 'X'));
    expect(
      keys(lines, ['A', 'B', 'C', 'D']),
      lines.replaceFirst('C # pad\n', 'C, # pad\n  D\n'),
    );
    expect(
      keys(lines, ['A', 'D', 'B', 'C']),
      lines.replaceFirst('  # old', '  D,\n  # old'),
    );

    const tight = 'a: [ A, # laptop\n     B, # phone\n     C ] # k\n';
    expect(keys(tight, ['B', 'C']), tight.replaceFirst('A, # laptop', ''));
    expect(
      keys(tight, ['A', 'C']),
      tight.replaceFirst('     B, # phone\n', ''),
    );
    expect(keys(tight, ['A', 'B']), tight.replaceFirst('C', ''));
    expect(keys(tight, ['A', 'B', 'C', 'D']), tight.replaceFirst('C', 'C, D'));

    // Whose comment is it?
    expect(
      () => keys('a: [A, B, # both\n  C]\n', ['A', 'C']),
      refuses(without: ['both']),
    );

    const user = '#cloud-config\nuser: { name: x, # me\n  shell: y, # sh\n}\n';
    expect(
      edit(user, ['user', 'name'], null),
      user.replaceFirst('name: x, # me', ''),
    );
    expect(
      edit(user, ['user', 'gecos'], 'g'),
      user.replaceFirst('# sh\n', '# sh\n  gecos: g,\n'),
    );
    expect(
      edit('#cloud-config\nuser: {name: x, shell: y}\n', ['user', 'name'], ''),
      '#cloud-config\nuser: {shell: y}\n',
    );
  });

  test('a_comma_at_the_end_of_a_list', () {
    String add(String list) => edit(
      '#cloud-config\na: $list\n',
      ['a'],
      ['git', 'htop', 'vim'],
    ).replaceFirst('#cloud-config\na: ', '').trimRight();
    expect(add('[git, htop,]'), '[git, htop, vim,]');
    expect(add('[ git, htop , ]'), '[ git, htop , vim, ]');
    expect(add('[\n  git,\n  htop,\n]'), '[\n  git,\n  htop,\n  vim,\n]');
    expect(
      add('[\n  git,\n  htop, # top\n  # end\n]'),
      '[\n  git,\n  htop, # top\n  vim,\n  # end\n]',
    );
    expect(add('[git, htop, # top\n]'), '[git, htop, # top\nvim]');
    expect(
      edit('#cloud-config\na: [git, htop,]\n', ['a'], ['git']),
      '#cloud-config\na: [git,]\n',
    );
  });

  test('aliases_refuse_the_edit_and_keep_the_text', () {
    const text = '''
#cloud-config
packages: &tools
  - hunter2
runcmd: *tools
timezone: UTC
''';
    final config = CloudConfig.parse(text);
    expect(config.problem, isNull);
    expect(config.read(['runcmd']), ['hunter2']);
    for (final (path, value) in [
      (['packages'], ['hunter2', 'git']),
      (['packages'], null),
      (['runcmd'], null),
      (['runcmd'], ['hunter2', 'x']),
      (['hostname'], 'x'),
    ]) {
      expect(
        () => config.write(path, value),
        refuses(without: ['hunter2', 'tools']),
      );
      expect(config.text, text);
    }

    // Small to write, endless to walk through.
    final bomb = StringBuffer('#cloud-config\na0: &a0 [x, x]\n');
    for (var i = 1; i < 60; i++) {
      bomb.writeln('a$i: &a$i [*a${i - 1}, *a${i - 1}]');
    }
    final endless = CloudConfig.parse('$bomb');
    expect(endless.problem, isNotNull);
    expect(endless.text, '$bomb');
  });

  test('another_form_refuses_the_edit', () {
    final config = CloudConfig.parse('#cloud-config\nuser: hunter2\n');
    expect(config.read(['user', 'name']), isNull);
    expect(
      () => config.write(['user', 'name'], 'x'),
      refuses(without: ['hunter2']),
    );
    expect(
      () => CloudConfig.parse('timezone: UTC').write(['timezone'], 'x'),
      refuses(),
    );
    // After the end of the document there is no place for a key.
    expect(
      () =>
          CloudConfig.parse('#cloud-config\n---\n...\n')
              .write(['timezone'], 'x'),
      refuses(),
    );
  });

  test('doubled_key_is_a_problem', () {
    final config = CloudConfig.parse(
      '#cloud-config\nhunter2: 1\ntimezone: UTC\nhunter2: 2\n',
    );
    expect(config.problem!.line, 4);
    expect(config.problem!.message, 'Line 4: this key is there twice.');
    expect(config.keys, isEmpty);
    expect(config.read(['timezone']), isNull);
    expect(() => config.write(['timezone'], 'x'), refuses());
  });

  test('deep_nesting_is_a_problem', () {
    // The parser alone would take half a minute for the brackets.
    final time = Stopwatch()..start();
    for (final nested in [
      '[' * 60000,
      'a: ${'[' * 60000}${']' * 60000}',
      '{a: ' * 60000,
      '- ' * 60000,
      'a: ${'[' * 900}',
    ]) {
      final text = '#cloud-config\n$nested';
      final config = CloudConfig.parse(text);
      expect(config.problem, isNotNull);
      expect(config.text, text);
      expect(() => config.write(['timezone'], 'x'), refuses());
    }
    expect(time.elapsed, lessThan(const Duration(seconds: 10)));
  });

  test('half_typed_line_is_a_problem_with_its_line', () {
    for (final (text, line) in [
      ('#cloud-config\nhunter2', 2),
      ('#cloud-config\ntimezone: UTC\nhunter2', 3),
      ('#cloud-config\ntimezone: UTC\nhunter2\n\n', 3),
      ('#cloud-config\nhunter2\ntimezone: UTC\n', 2),
      ('#cloud-config\ntimezone: UTC\nhunter2\npackages: [git]\n', 3),
      ('#cloud-config\na: "hunter2\nb: c\n', 2),
      ('#cloud-config\npackages: [hunter2,\n', 2),
      ('#cloud-config\na: hunter2: b\n', 2),
      ('#cloud-config\na:\n\t- hunter2\n', 3),
      ('#cloud-config\na: *hunter2\n', 2),
      ('#cloud-config\n- hunter2\n', 2),
      ('#cloud-config\na: 1\n---\nb: hunter2\n', 3),
      ('#cloud-config\na: 1\nb: "hunter2\n${'c: 1\n' * 300}', 3),
      ('#cloud-config\na: [1,\n  2]\nb: [hunter2,\nc: 1\n', 4),
    ]) {
      final config = CloudConfig.parse(text);
      expect(config.problem, isNotNull, reason: text);
      expect(config.problem!.line, line, reason: text);
      expect(config.problem!.message, startsWith('Line $line: '));
      expect(config.problem!.message, isNot(contains('hunter2')));
      expect(config.text, text);
      expect(config.keys, isEmpty);
    }
  });

  test('any_cut_of_a_text_can_be_parsed_and_written', () {
    for (final text in [sample, sample.replaceAll('\n', '\r\n')]) {
      for (var end = 0; end <= text.length; end++) {
        final cut = text.substring(0, end);
        final config = CloudConfig.parse(cut);
        expect(config.text, cut);
        if (config.problem != null) continue;
        for (final (path, value) in [
          (['user', 'name'], 'x'),
          (['packages'], ['git', 'new']),
          (['timezone'], null),
        ]) {
          final after = config.write(path, value);
          expect(after.read(path), value, reason: cut);
          expect(after.text, startsWith('#cloud-config'));
        }
      }
    }
  });

  test('the_text_is_never_printed', () {
    final printed = <String>[];
    runZoned(
      () {
        // The YAML package prints a warning with the line itself.
        CloudConfig.parse('#cloud-config\n%hunter2 x\n---\na: b\n')
          ..read(['a'])
          ..write(['a'], 'c');
      },
      zoneSpecification: ZoneSpecification(
        print: (_, _, _, line) => printed.add(line),
      ),
    );
    expect(printed, isEmpty);
  });

  test('scripts_and_jinja_have_no_fields', () {
    for (final text in [
      '#!/bin/sh\necho a\n',
      '## template: jinja\n#cloud-config\ntimezone: UTC\n',
    ]) {
      final config = CloudConfig.parse(text);
      expect(config.problem!.message, 'This is a script. Edit it as YAML.');
      expect(config.keys, isEmpty);
      expect(() => config.write(['timezone'], 'x'), refuses());
    }
    for (final text in ['', 'timezone: UTC\n', '#cloud-config-archive\n- a']) {
      final problem = CloudConfig.parse(text).problem!;
      expect(problem.message, 'Line 1: it must be #cloud-config.');
      expect(problem.line, 1);
    }
  });

  group('insert', () {
    const example = '# Change it.\nntp:\n  servers: [ntp.example.com]\n';

    test('goes_last_after_a_blank_line', () {
      for (final (text, start) in [
        ('#cloud-config\n', '#cloud-config\n\n'),
        ('#cloud-config', '#cloud-config\n\n'),
        ('#cloud-config\na: 1', '#cloud-config\na: 1\n\n'),
        ('#cloud-config\na: 1\n\n', '#cloud-config\na: 1\n\n'),
        ('#cloud-config\na: |\n  b\n', '#cloud-config\na: |\n  b\n\n'),
        ('#cloud-config\na: |\n  b', '#cloud-config\na: |\n  b\n\n'),
        // Another blank line would be one of the text above.
        ('#cloud-config\na: |+\n  b\n', '#cloud-config\na: |+\n  b\n'),
        (
          '#cloud-config\na: &x 1\nb: *x\n',
          '#cloud-config\na: &x 1\nb: *x\n\n',
        ),
        ('#cloud-config\na:\n  - 1 # b', '#cloud-config\na:\n  - 1 # b\n\n'),
      ]) {
        final before = CloudConfig.parse(text);
        final (:config, start: from, :end) = before.insert(example);
        expect(config.text, '$start$example', reason: text);
        expect(config.problem, isNull);
        expect(config.keys, [...before.keys, 'ntp']);
        for (final key in before.keys) {
          expect(config.read([key]), before.read([key]), reason: text);
        }
        expect(config.text.substring(from, end), example.trimRight());
      }
    });

    test('with_windows_line_breaks', () {
      final (:config, :start, :end) = CloudConfig.parse(
        '#cloud-config\r\na: 1\r\n',
      ).insert(example);
      final added = example.replaceAll('\n', '\r\n');
      expect(config.text, '#cloud-config\r\na: 1\r\n\r\n$added');
      expect(config.text.substring(start, end), added.trimRight());
    });

    test('is_refused_where_it_would_break_the_text', () {
      for (final text in [
        '',
        '#!/bin/sh\n',
        '#cloud-config\na: [1\n',
        '#cloud-config\n{a: 1}\n',
        '#cloud-config\n  a: 1\n',
        '#cloud-config\na: 1\n...\n',
        '#cloud-config\nntp: {}\n',
      ]) {
        expect(
          () => CloudConfig.parse(text).insert(example),
          throwsA(isA<CloudEditRefused>()),
          reason: text,
        );
      }
    });
  });

  test('keys', () {
    expect(CloudConfig.parse(sample).keys, ['packages', 'timezone', 'runcmd']);
    expect(CloudConfig.parse(emptyCloudConfig).keys, isEmpty);
    expect(CloudConfig.parse('#cloud-config\n1: a\n').keys, ['1']);
  });

  test('package_names', () {
    final config = CloudConfig.parse('''
#cloud-config
packages:
  - git
  - nginx=1.24.0
  - [curl, 8.5.0]
  - apt:
      - vim
      - [nano, 7.2]
      - jq=1.7
  - snap:
      - lxd
  - 12
  -
  - []
''');
    expect(config.packageNames, ['git', 'nginx', 'curl', 'vim', 'nano', 'jq']);
    expect(CloudConfig.parse(emptyCloudConfig).packageNames, isEmpty);
    expect(
      CloudConfig.parse('#cloud-config\npackages: git\n').packageNames,
      isEmpty,
    );
  });

  test('trailing_spaces_on_header_are_accepted', () {
    for (final text in [
      '#cloud-config \npackages: [git]\n',
      '#cloud-config\t \r\npackages: [git]\n',
    ]) {
      final config = CloudConfig.parse(text);
      expect(config.problem, isNull, reason: text);
      expect(userDataError(text), isNull, reason: text);
    }
    expect(userDataError('## template: jinja \t\r\n#cloud-config\n'), isNull);
    expect(CloudConfig.parse('#cloud-config foo\n').problem, isNotNull);
    expect(userDataError('#cloud-config foo\n'), isNotNull);
  });

  test('binary_tag_locks_fields_but_allows_create', () {
    const text = '''
#cloud-config
write_files:
  - path: /etc/bin
    content: !!binary |
      aGVsbG8=
''';
    final config = CloudConfig.parse(text);
    expect(config.problem, isNotNull);
    expect(config.problem!.blocksCreate, isFalse);
    expect(userDataError(text), isNull);
  });
}
