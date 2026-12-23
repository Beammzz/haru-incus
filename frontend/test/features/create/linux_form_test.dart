import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/api/incus_ui_api.dart';
import 'package:incusui/features/create/data/create_form.dart';
import 'package:incusui/features/create/data/linux_form.dart';

import '../../support/harness.dart';

LinuxImage image(
  String os,
  String release, {
  String? version,
  String variant = 'default',
  bool container = true,
  bool vm = true,
}) => LinuxImage.fromJson(
  linuxImage(
    os,
    release,
    version: version,
    variant: variant,
    container: container,
    vm: vm,
  ),
);

HostOptions options({
  List<String> profiles = const ['default'],
  List<String> networks = const [],
}) => HostOptions(
  networks: networks,
  pools: const ['default'],
  profiles: profiles,
  vms: true,
  volumes: const [],
);

final debian = image('Debian', 'trixie', version: '13');

LinuxForm valid() => LinuxForm()..image = debian;

void main() {
  test('titles_read_as_name_number_and_variant', () {
    expect(debian.title, 'Debian 13 (trixie)');
    expect(image('Alpine', '3.22').title, 'Alpine 3.22');
    expect(
      image('Ubuntu', 'noble', version: '24.04', variant: 'desktop').title,
      'Ubuntu 24.04 (noble), desktop',
    );
  });

  test('all_words_of_a_search_must_be_there', () {
    for (final query in ['', ' ', 'deb 13', '13 DEB', 'trixie', 'debian/13']) {
      expect(debian.matches(query), isTrue, reason: query);
    }
    for (final query in ['deb 12', 'alpine', 'deb zfs']) {
      expect(debian.matches(query), isFalse, reason: query);
    }
  });

  test('limits_have_the_ranges_of_the_hub', () {
    expect(valid().errors(CreateMode.container), isEmpty);
    void check(
      String field,
      void Function(LinuxForm, String) set, {
      required List<String> good,
      required List<String> bad,
    }) {
      for (final text in good) {
        final form = valid();
        set(form, text);
        expect(form.errors(CreateMode.vm), isEmpty, reason: '$field "$text"');
      }
      for (final text in bad) {
        final form = valid();
        set(form, text);
        expect(form.errors(CreateMode.vm).keys, [
          field,
        ], reason: '$field "$text"');
      }
    }

    const never = ['0', '-1', '1.5', '0x10', '+2', 'x', '99999999999999999999'];
    check(
      'cpus',
      (form, text) => form.cpus = text,
      good: ['', ' ', '1', ' 256 '],
      bad: [...never, '257'],
    );
    check(
      'memory',
      (form, text) => form
        ..memory = text
        ..unit = MemoryUnit.mib,
      good: ['', '64', '1048576'],
      bad: [...never, '63', '1048577'],
    );
    check(
      'memory',
      (form, text) => form
        ..memory = text
        ..unit = MemoryUnit.gib,
      good: ['', '1', '1024'],
      bad: [...never, '1025'],
    );
    check(
      'disk',
      (form, text) => form.disk = text,
      good: ['', '1', '65536'],
      bad: [...never, '65537'],
    );
  });

  test('an_image_for_the_type_is_needed', () {
    expect(LinuxForm().errors(CreateMode.container).keys, ['image']);
    final form = LinuxForm()..image = image('Ubuntu', 'noble', vm: false);
    expect(form.errors(CreateMode.container), isEmpty);
    expect(form.errors(CreateMode.vm).keys, ['image']);
  });

  test('a_new_mode_clears_an_image_that_does_not_fit', () {
    final form = LinuxForm()..image = image('Ubuntu', 'noble', vm: false);
    form.useMode(CreateMode.container);
    expect(form.image, isNotNull);
    form.useMode(CreateMode.vm);
    expect(form.image, isNull);
  });

  test('use_host_keeps_what_the_host_has', () {
    final form = valid()
      ..cpus = '2'
      ..memory = '3'
      ..disk = '4'
      ..profile = 'lan'
      ..network = 'net1';
    final same = image('Debian', 'trixie', version: '13', vm: false);
    form.useHost([
      image('Alpine', '3.22'),
      same,
    ], options(profiles: ['default', 'lan'], networks: ['net0', 'net1']));
    // The new host's row, since it may fit less.
    expect(form.image, same);
    expect(form.profile, 'lan');
    expect(form.network, 'net1');
    expect((form.cpus, form.memory, form.disk), ('2', '3', '4'));
  });

  test('use_host_clears_what_the_host_lacks', () {
    final form = valid()
      ..cpus = '2'
      ..profile = 'lan'
      ..network = 'net1';
    form.useHost([image('Alpine', '3.22')], options(networks: ['net0']));
    expect(form.image, isNull);
    expect(form.profile, 'default');
    expect(form.network, isNull);
    expect(form.cpus, '2');
  });

  test('a_container_without_limits', () {
    expect(valid().toRequest('web1', CreateMode.container).toJson(), {
      'kind': 'image',
      'name': 'web1',
      'type': 'container',
      'alias': 'debian/trixie/default',
      'profile': 'default',
    });
  });

  test('a_vm_with_everything', () {
    final form = valid()
      ..cpus = ' 2 '
      ..memory = '3'
      ..disk = '20'
      ..profile = 'lan'
      ..network = 'net1';
    expect(form.toRequest('vm1', CreateMode.vm).toJson(), {
      'kind': 'image',
      'name': 'vm1',
      'type': 'vm',
      'alias': 'debian/trixie/default',
      'cpus': 2,
      'memory_mib': 3072,
      'disk_gib': 20,
      'profile': 'lan',
      'network': 'net1',
    });
    form
      ..memory = '512'
      ..unit = MemoryUnit.mib;
    final sent = form.toRequest('vm1', CreateMode.vm).toJson() as Map;
    expect(sent['memory_mib'], 512);
  });

  test('user_data_is_checked_by_the_rules_of_the_hub', () {
    const header =
        'The first line must be #cloud-config, ## template: jinja or #!…';
    final longest = '#!/bin/sh\n${'#' * (64 * 1024 - 10)}';
    for (final text in [
      '#cloud-config',
      '#cloud-config\r\nuser:\r\n  name: harumi\r\n',
      '#!/bin/sh\necho "a: ["\n',
      '## template: jinja\n#cloud-config\n{% if a %}[{% endif %}\n',
      longest,
    ]) {
      expect(userDataError(text), isNull);
    }
    for (final (text, why) in [
      ('', header),
      ('packages: [git]\n', header),
      ('#cloud-config \n', header),
      ('##template: jinja\n', header),
      ('#cloud-config\n- git\n', 'Line 2: expected "key: value".'),
      ('#cloud-config\na: 1\na: 2\n', 'Line 3: this key is there twice.'),
      ('$longest#', 'At most 64 KiB.'),
      // Bytes, not letters.
      ('#!/bin/sh\n${'ก' * 22000}', 'At most 64 KiB.'),
    ]) {
      expect(userDataError(text), why);
    }
  });

  test('user_data_counts_only_while_cloud_init_is_on', () {
    final form = valid()..userData = 'half';
    expect(form.errors(CreateMode.container), isEmpty);
    final request = form.toRequest('a', CreateMode.vm) as CreateInstanceImage;
    expect(request.userData, isNull);
    form.cloudInit = true;
    expect(form.errors(CreateMode.container).keys, ['user_data']);
  });
}
