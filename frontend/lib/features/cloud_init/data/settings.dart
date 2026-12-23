/// The groups of the list, in its order.
enum SettingGroup {
  users('Users and SSH'),
  packages('Packages'),
  files('Files and commands'),
  system('System'),
  storage('Storage'),
  network('Network'),
  other('Other');

  const SettingGroup(this.title);

  final String title;
}

/// What a setting is, and so what picking it adds.
enum SettingKind {
  onOff,

  /// One of [Setting.choices]. `true` and `false` are booleans.
  choice,
  text,

  /// Texts, one per row.
  list,

  /// As [list], but a row can also be a list, for a command and its arguments.
  commands,

  /// Maps with `path`, `content` and `permissions`.
  files,

  /// No field: [Setting.example] goes into the YAML.
  example,
}

/// A cloud-init setting that can be added from a list.
class Setting {
  const Setting(
    this.key,
    this.label,
    this.help, {
    required this.group,
    required this.kind,
    this.systems = const [],
    this.choices = const [],
    this.isLong = false,
  }) : example = null;

  const Setting.example(
    this.key,
    this.label,
    this.help, {
    required this.group,
    this.systems = const [],
    required String this.example,
  }) : kind = SettingKind.example,
       choices = const [],
       isLong = false;

  /// At the top level of the text.
  final String key;
  final String label;

  /// One sentence on what it does.
  final String help;
  final SettingGroup group;
  final SettingKind kind;

  /// Those of [imageSystems] on which cloud-init doesn't skip it. Empty: all.
  final List<String> systems;

  /// See [valueOf].
  final List<String> choices;

  /// A text that can have several lines.
  final bool isLong;

  /// At most 12 lines, 13 for WireGuard. The first is a comment on what to change.
  final String? example;

  /// Also for a system that isn't in [imageSystems]: nothing is known of it.
  bool fits(String? os) =>
      systems.isEmpty || systems.contains(os) || !imageSystems.contains(os);

  /// A line on where it works, unless it does on [os] or everywhere.
  String? limit(String? os) {
    if (!fits(os)) return 'Cloud-init skips this on $os.';
    if (systems.isEmpty || systems.contains(os)) return null;
    final others = imageSystems.where((system) => !fits(system));
    return others.length < systems.length
        ? 'Not for ${others.join(', ')}.'
        : 'Only for ${systems.join(', ')}.';
  }

  /// What [choice] is in the text.
  static Object valueOf(String choice) => bool.tryParse(choice) ?? choice;
}

const _redHat = ['Almalinux', 'Centos', 'Oracle', 'Rockylinux'];
const _debian = ['Debian', 'Devuan', 'Kali'];
const _ubuntu = ['Mint', 'Ubuntu'];

const _linux = [
  ..._redHat,
  ..._debian,
  ..._ubuntu,
  'Alpine',
  'Archlinux',
  'Cachyos',
  'Fedora',
  'Openeuler',
  'Opensuse',
];

/// The systems that have images with cloud-init, as `LinuxImage.os`.
const imageSystems = [..._linux, 'Freebsd'];

/// Our own list. After a change, or a new cloud-init release, run
/// `tool/check_cloud_init.py`.
const settings = <Setting>[
  Setting(
    'ssh_import_id',
    'SSH keys from GitHub or Launchpad',
    'Lets in the public keys of an account: gh:name for GitHub, lp:name for '
        'Launchpad.',
    group: SettingGroup.users,
    systems: [..._debian, ..._ubuntu, 'Alpine'],
    kind: SettingKind.list,
  ),
  Setting(
    'ssh_pwauth',
    'SSH login with a password',
    'Lets users log in over SSH with a password, not only with a key.',
    group: SettingGroup.users,
    kind: SettingKind.onOff,
  ),
  Setting(
    'disable_root',
    'No SSH login as root',
    'Refuses the SSH keys for root and says which user to take.',
    group: SettingGroup.users,
    kind: SettingKind.onOff,
  ),
  Setting(
    'password',
    'Password of the default user',
    'It is stored readable, so an SSH key is better, and has to be changed at '
        'the first login.',
    group: SettingGroup.users,
    kind: SettingKind.text,
  ),
  Setting.example(
    'users',
    'Users',
    'Makes more users, each with its own groups, shell and SSH keys.',
    group: SettingGroup.users,
    example: '''
# Change the name and the key. "default" keeps the image's own user.
users:
  - default
  - name: alice
    groups: [sudo]  # wheel on Fedora, Alpine and others
    shell: /bin/bash  # /bin/ash on Alpine
    sudo: ALL=(ALL) NOPASSWD:ALL
    ssh_authorized_keys:
      - ssh-ed25519 AAAA... alice@example.com
''',
  ),
  Setting.example(
    'groups',
    'Groups',
    'Makes groups, with users in them if you like.',
    group: SettingGroup.users,
    example: '''
# Change the names. The users have to be there already.
groups:
  - web
  - admins: [root]
''',
  ),
  Setting.example(
    'chpasswd',
    'Passwords of users',
    'Sets passwords for users that are there, stored as a hash or readable.',
    group: SettingGroup.users,
    example: r'''
# Change the name and the hash, which `openssl passwd -6` makes.
chpasswd:
  expire: false  # true: has to be changed at the first login
  users:
    - name: root
      password: $6$salt$hash
''',
  ),
  Setting.example(
    'ssh_keys',
    "The server's own SSH keys",
    'Gives the SSH server its host keys, in the place of new ones.',
    group: SettingGroup.users,
    example: '''
# Put in both parts of the key. They are stored readable.
ssh_keys:
  ed25519_private: |
    paste the lines of ssh_host_ed25519_key here
  ed25519_public: ssh-ed25519 AAAA... host.example.com
''',
  ),
  Setting(
    'package_update',
    'Read the package lists again',
    'Gets the newest package lists before anything is installed.',
    group: SettingGroup.packages,
    kind: SettingKind.onOff,
  ),
  Setting(
    'package_upgrade',
    'Upgrade all packages',
    'Brings every package to its newest version on the first boot.',
    group: SettingGroup.packages,
    kind: SettingKind.onOff,
  ),
  Setting(
    'package_reboot_if_required',
    'Reboot if packages need it',
    'Restarts once after installing or upgrading if a package asks for it.',
    group: SettingGroup.packages,
    kind: SettingKind.onOff,
  ),
  Setting.example(
    'apt',
    'APT sources',
    'Adds package sources, a mirror or a proxy for APT.',
    group: SettingGroup.packages,
    systems: [..._debian, ..._ubuntu],
    example: r'''
# Change the name, the address and the key of the source.
apt:
  sources:
    example.list:
      source: deb [signed-by=$KEY_FILE] https://apt.example.com stable main
      key: |
        -----BEGIN PGP PUBLIC KEY BLOCK-----
        paste the key here
        -----END PGP PUBLIC KEY BLOCK-----
''',
  ),
  Setting.example(
    'apk_repos',
    'APK repositories',
    'Sets the mirror and the repositories for apk.',
    group: SettingGroup.packages,
    systems: ['Alpine'],
    example: '''
# Change the version to the one of the image.
apk_repos:
  alpine_repo:
    version: v3.22
    community_enabled: true
''',
  ),
  Setting.example(
    'yum_repos',
    'YUM repositories',
    'Adds package repositories for dnf and yum.',
    group: SettingGroup.packages,
    systems: [..._redHat, 'Fedora', 'Openeuler'],
    example: '''
# Change the name and the addresses.
yum_repos:
  example:
    name: Example
    baseurl: https://rpm.example.com/stable/
    gpgcheck: true
    gpgkey: https://rpm.example.com/key.asc
''',
  ),
  Setting.example(
    'zypper',
    'Zypper repositories',
    'Adds package repositories for zypper.',
    group: SettingGroup.packages,
    systems: ['Opensuse'],
    example: '''
# Change the names and the address.
zypper:
  repos:
    - id: example
      name: Example
      baseurl: https://rpm.example.com/stable/
      enabled: 1
      autorefresh: 1
''',
  ),
  Setting.example(
    'snap',
    'Snaps',
    'Runs snap commands, such as installing a snap.',
    group: SettingGroup.packages,
    systems: _ubuntu,
    example: '''
# Change the snap. The image needs snapd.
snap:
  commands:
    - snap install hello-world
''',
  ),
  Setting.example(
    'ubuntu_pro',
    'Ubuntu Pro',
    'Attaches the system to an Ubuntu Pro subscription.',
    group: SettingGroup.packages,
    systems: _ubuntu,
    example: '''
# Put in your token from ubuntu.com/pro. It is stored readable.
ubuntu_pro:
  token: your-token
  enable: [esm-infra]
''',
  ),
  Setting(
    'runcmd',
    'Run commands on first boot',
    'Runs them as root, one after the other, after the packages are installed.',
    group: SettingGroup.files,
    kind: SettingKind.commands,
  ),
  Setting(
    'bootcmd',
    'Run commands on every boot',
    'Runs them as root on every boot, very early.',
    group: SettingGroup.files,
    kind: SettingKind.commands,
  ),
  Setting(
    'write_files',
    'Write files',
    'Writes files on the first boot, before packages are installed.',
    group: SettingGroup.files,
    kind: SettingKind.files,
  ),
  Setting(
    'hostname',
    'Host name',
    "The system's own name, if it should differ from the instance's.",
    group: SettingGroup.system,
    kind: SettingKind.text,
  ),
  Setting(
    'fqdn',
    'Full host name',
    'The host name with its domain, such as web1.example.com.',
    group: SettingGroup.system,
    kind: SettingKind.text,
  ),
  Setting(
    'timezone',
    'Time zone',
    'The time zone of the system, such as Asia/Bangkok.',
    group: SettingGroup.system,
    kind: SettingKind.text,
  ),
  Setting(
    'locale',
    'Language and formats',
    'The locale of the system, such as en_US.UTF-8.',
    group: SettingGroup.system,
    kind: SettingKind.text,
  ),
  Setting(
    'preserve_hostname',
    'Leave the host name alone',
    'Keeps cloud-init from setting or changing the host name.',
    group: SettingGroup.system,
    kind: SettingKind.onOff,
  ),
  Setting(
    'manage_resolv_conf',
    'Write /etc/resolv.conf',
    'Lets cloud-init write the DNS servers given in resolv_conf.',
    group: SettingGroup.system,
    systems: ['Alpine'],
    kind: SettingKind.onOff,
  ),
  Setting.example(
    'manage_etc_hosts',
    'Write /etc/hosts',
    'Puts the host name into /etc/hosts on every boot.',
    group: SettingGroup.system,
    example: '''
# true writes the file from a template on each boot. localhost adds one line.
manage_etc_hosts: localhost
''',
  ),
  Setting.example(
    'keyboard',
    'Keyboard',
    'Sets the keyboard layout of the console.',
    group: SettingGroup.system,
    systems: [
      ..._debian,
      ..._ubuntu,
      'Alpine',
      'Archlinux',
      'Cachyos',
      'Fedora',
      'Opensuse',
    ],
    example: '''
# Change the layout. Alpine needs a variant too.
keyboard:
  layout: us
  variant: intl
''',
  ),
  Setting.example(
    'ntp',
    'Time servers',
    'Installs and sets up a time client; a container has the time of its host.',
    group: SettingGroup.system,
    systems: [
      ..._redHat,
      ..._debian,
      ..._ubuntu,
      'Alpine',
      'Fedora',
      'Freebsd',
      'Openeuler',
      'Opensuse',
    ],
    example: '''
# Change the servers, or leave them out for those of the system.
ntp:
  enabled: true
  servers:
    - ntp.example.com
''',
  ),
  Setting.example(
    'ca_certs',
    'CA certificates',
    'Makes the system trust more certificate authorities.',
    group: SettingGroup.system,
    systems: [
      ..._redHat,
      ..._debian,
      ..._ubuntu,
      'Alpine',
      'Fedora',
      'Opensuse',
    ],
    example: '''
# Put in the certificate. Several are a list.
ca_certs:
  trusted:
    - |
      -----BEGIN CERTIFICATE-----
      paste the certificate here
      -----END CERTIFICATE-----
''',
  ),
  Setting.example(
    'resolv_conf',
    'DNS servers',
    'Sets the DNS servers and search domains in /etc/resolv.conf.',
    group: SettingGroup.system,
    systems: ['Alpine'],
    example: '''
# Change the addresses. It only works with manage_resolv_conf: true.
resolv_conf:
  nameservers:
    - 192.0.2.53
  searchdomains:
    - example.com
''',
  ),
  Setting.example(
    'swap',
    'Swap file',
    'Makes a swap file; only a virtual machine can have its own.',
    group: SettingGroup.system,
    systems: _linux,
    example: '''
# Change the size.
swap:
  filename: /swapfile
  size: 2G
''',
  ),
  Setting(
    'resize_rootfs',
    'Grow the root file system',
    'Lets it fill its disk on each boot; noblock does that in the background.',
    group: SettingGroup.storage,
    kind: SettingKind.choice,
    choices: ['true', 'false', 'noblock'],
  ),
  Setting.example(
    'mounts',
    'Mounts',
    'Adds lines to /etc/fstab, for disks that the instance has already.',
    group: SettingGroup.storage,
    systems: _linux,
    example: '''
# Change the device, the path, the type and the options, in that order.
# It needs a second disk, which a new instance doesn't have.
mounts:
  - [/dev/sdb1, /data, ext4, "defaults,nofail", "0", "2"]
''',
  ),
  Setting.example(
    'disk_setup',
    'Partitions',
    "Makes partitions on a second disk, which a new instance doesn't have.",
    group: SettingGroup.storage,
    systems: _linux,
    example: '''
# Change the disk. With overwrite: true it loses what is on it.
# It needs a second disk, which a new instance doesn't have.
disk_setup:
  /dev/sdb:
    table_type: gpt
    layout: true  # one partition of the whole disk
    overwrite: false
''',
  ),
  Setting.example(
    'fs_setup',
    'File systems',
    "Makes file systems on a second disk, which a new instance doesn't have.",
    group: SettingGroup.storage,
    systems: _linux,
    example: '''
# Change the partition and the name. "mounts" mounts it.
# It needs a second disk, which a new instance doesn't have.
fs_setup:
  - device: /dev/sdb1
    filesystem: ext4
    label: data
''',
  ),
  Setting.example(
    'growpart',
    'Grow partitions',
    'Lets partitions fill their disk on each boot, as the root one does anyway.',
    group: SettingGroup.storage,
    example: '''
# Change the paths. "off" with quotes switches it off.
growpart:
  mode: auto
  devices: [/]
''',
  ),
  Setting.example(
    'wireguard',
    'WireGuard',
    'Sets up WireGuard tunnels.',
    group: SettingGroup.network,
    systems: _ubuntu,
    example: '''
# Change the keys, addresses and server. They are stored readable.
wireguard:
  interfaces:
    - name: wg0
      config_path: /etc/wireguard/wg0.conf
      content: |
        [Interface]
        PrivateKey = your-private-key
        Address = 192.0.2.2/24
        [Peer]
        PublicKey = key-of-the-server
        Endpoint = vpn.example.com:51820
        AllowedIPs = 192.0.2.0/24
''',
  ),
  Setting(
    'final_message',
    'Message at the end',
    'Goes to the console and the log when cloud-init is done.',
    group: SettingGroup.other,
    kind: SettingKind.text,
    isLong: true,
  ),
  Setting.example(
    'power_state',
    'Power off or reboot at the end',
    'Powers off or restarts the system when cloud-init is done.',
    group: SettingGroup.other,
    example: '''
# Change the mode: reboot, poweroff or halt.
power_state:
  mode: reboot
  message: Setup is done
  condition: true
''',
  ),
  Setting.example(
    'phone_home',
    'Report to a web address',
    'Sends the host name, the instance ID and the public host keys to a URL.',
    group: SettingGroup.other,
    example: '''
# Change the address.
phone_home:
  url: https://example.com/new/\$INSTANCE_ID/
  post: [hostname, instance_id]
  tries: 3
''',
  ),
  Setting.example(
    'output',
    "Where cloud-init's output goes",
    'Sends the output of the commands to a file or a program.',
    group: SettingGroup.other,
    example: '''
# Change the file.
output:
  all: "| tee -a /var/log/cloud-init-output.log"
''',
  ),
  Setting.example(
    'rsyslog',
    'Rsyslog',
    'Sends the system log to another server.',
    group: SettingGroup.other,
    example: '''
# Change the server. @@ is TCP, @ is UDP. The image needs rsyslog.
rsyslog:
  remotes:
    main: "*.* @@log.example.com:514"
''',
  ),
  Setting.example(
    'ansible',
    'Ansible',
    'Installs Ansible and runs a playbook from a Git repository.',
    group: SettingGroup.other,
    systems: [
      ..._redHat,
      ..._ubuntu,
      'Alpine',
      'Archlinux',
      'Cachyos',
      'Fedora',
      'Freebsd',
      'Openeuler',
      'Opensuse',
    ],
    example: '''
# Change the repository and the playbook.
ansible:
  install_method: distro
  package_name: ansible
  pull:
    url: https://git.example.com/setup.git
    playbook_name: site.yml
''',
  ),
  Setting.example(
    'puppet',
    'Puppet',
    'Installs the Puppet agent and connects it to a server.',
    group: SettingGroup.other,
    example: '''
# Change the server.
puppet:
  install: true
  conf:
    agent:
      server: puppet.example.com
''',
  ),
  Setting.example(
    'salt_minion',
    'Salt minion',
    'Installs the Salt minion and connects it to a master.',
    group: SettingGroup.other,
    example: '''
# Change the master.
salt_minion:
  conf:
    master: salt.example.com
''',
  ),
  Setting.example(
    'chef',
    'Chef',
    'Installs the Chef client and connects it to a server.',
    group: SettingGroup.other,
    example: '''
# Change the server, the names and the run list.
chef:
  install_type: packages
  server_url: https://chef.example.com/organizations/example
  validation_name: example-validator
  validation_cert: |
    paste the validation key here
  run_list: ["recipe[example]"]
''',
  ),
  Setting.example(
    'landscape',
    'Landscape',
    'Registers the system with Landscape.',
    group: SettingGroup.other,
    systems: _ubuntu,
    example: '''
# Change the account and the name of the system.
landscape:
  client:
    account_name: your-account
    computer_title: web1
''',
  ),
];

/// All keys at the top level that cloud-init knows, also deprecated ones and
/// those that aren't in [settings]. It skips any other.
const knownKeys = <String>{
  'allow_public_ssh_keys',
  'ansible',
  'apk_repos',
  'apt',
  'apt_pipelining',
  'apt_reboot_if_required',
  'apt_update',
  'apt_upgrade',
  'authkey_hash',
  'autoinstall',
  'bootcmd',
  'byobu_by_default',
  'ca-certs',
  'ca_certs',
  'chef',
  'chpasswd',
  'cloud_config_modules',
  'cloud_final_modules',
  'cloud_init_modules',
  'create_hostname_file',
  'device_aliases',
  'disable_ec2_metadata',
  'disable_root',
  'disable_root_opts',
  'disk_setup',
  'drivers',
  'fan',
  'final_message',
  'fqdn',
  'fs_setup',
  'groups',
  'growpart',
  'grub-dpkg',
  'grub_dpkg',
  'hostname',
  'keyboard',
  'landscape',
  'launch-index',
  'locale',
  'locale_configfile',
  'lxd',
  'manage_etc_hosts',
  'manage_resolv_conf',
  'mcollective',
  'merge_how',
  'merge_type',
  'migrate',
  'mount_default_fields',
  'mounts',
  'no_ssh_fingerprints',
  'ntp',
  'output',
  'package_reboot_if_required',
  'package_update',
  'package_upgrade',
  'packages',
  'password',
  'phone_home',
  'power_state',
  'prefer_fqdn_over_hostname',
  'preserve_hostname',
  'puppet',
  'random_seed',
  'reporting',
  'resize_rootfs',
  'resolv_conf',
  'rh_subscription',
  'rpi',
  'rsyslog',
  'runcmd',
  'salt_minion',
  'snap',
  'spacewalk',
  'ssh',
  'ssh_authorized_keys',
  'ssh_deletekeys',
  'ssh_fp_console_blacklist',
  'ssh_genkeytypes',
  'ssh_import_id',
  'ssh_key_console_blacklist',
  'ssh_keys',
  'ssh_publish_hostkeys',
  'ssh_pwauth',
  'ssh_quiet_keygen',
  'swap',
  'system_info',
  'timezone',
  'ubuntu_advantage',
  'ubuntu_pro',
  'updates',
  'user',
  'users',
  'vendor_data',
  'version',
  'wireguard',
  'write_files',
  'yum_repo_dir',
  'yum_repos',
  'zypper',
};
