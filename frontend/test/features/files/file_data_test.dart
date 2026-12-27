import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/features/files/data/file_paths.dart';
import 'package:incusui/features/files/data/text_file.dart';

void main() {
  test('folders_from_the_url_are_cleaned', () {
    expect(cleanFolder(null), '/');
    expect(cleanFolder('etc'), '/');
    expect(cleanFolder('/etc//nginx/'), '/etc/nginx');
    expect(cleanFolder('/etc/../root'), '/');
    expect(cleanFolder('/..data'), '/..data');
  });

  test('parents_and_joined_paths', () {
    expect(parentFolder('/'), null);
    expect(parentFolder('/etc'), '/');
    expect(parentFolder('/etc/nginx'), '/etc');
    expect(joinPath('/', 'etc'), '/etc');
    expect(joinPath('/etc', 'hosts'), '/etc/hosts');
  });

  test('names_survive_the_url', () {
    const owner = (hostId: 'h-a', project: null, instance: 'web1');
    final uri = Uri.parse(editorPath(owner, '/a b/ไทย', 'x+y&z=%.txt'));
    expect(uri.path, '/hosts/h-a/instances/web1/edit');
    expect(uri.queryParameters, {
      'tab': 'files',
      'path': '/a b/ไทย',
      'file': 'x+y&z=%.txt',
    });
  });

  test('text_goes_back_as_it_came', () {
    for (final bytes in [
      utf8.encode(''),
      utf8.encode('one\ntwo'),
      utf8.encode('one\r\ntwo\r\n'),
      [0xEF, 0xBB, 0xBF, ...utf8.encode('ไทย\r\n')],
    ]) {
      final file = TextFile.decode(bytes)!;
      expect(file.text, isNot(contains('\r')));
      expect(file.encode(file.text), bytes);
    }
  });

  test('what_could_not_be_saved_as_it_was_is_refused', () {
    expect(TextFile.decode([0x61, 0, 0x62]), null);
    expect(TextFile.decode([0xff, 0xfe, 0x41]), null);
    expect(TextFile.decode(utf8.encode('one\r\ntwo\n')), null);
    expect(TextFile.decode(utf8.encode('one\rtwo')), null);
  });
}
