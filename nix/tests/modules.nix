# NixOS VM test: the hub and agent modules on one node with Incus. Make the
# user with `admin init` (driven through a pty), sign in with password + TOTP,
# add a host, enroll the agent with its token, start it, and wait until the
# hub lists the host as online. Then move files to and from the host and a small
# container, and open shells on both, as the app does (shells.py). Last, turn on updates and start one of
# a flake that can't be built, in the git repository of a normal user.
self:
{ ... }:
let
  username = "admin";
  password = "correct horse battery staple";
  # The flake is in a subdirectory of its owner's repository.
  repoDir = "/home/alice/config";
  flakeDir = "${repoDir}/nixos";
  # What the agent is given: a link to it, as `/etc/nixos` often is.
  flakeLink = "/home/alice/nixos";
  buildError = "the test's flake was evaluated";
in
{
  name = "incus-ui-modules";

  nodes.machine =
    { lib, pkgs, ... }:
    let
      python = pkgs.python3.withPackages (ps: [
        ps.pexpect
        ps.websocket-client
      ]);
      # RFC 6238 code (SHA-1, 6 digits, 30 s) for a base32 secret, made in the
      # VM so the driver's clock doesn't matter.
      totp = ''
        import base64, hashlib, hmac, struct, time

        def totp(secret):
            key = base64.b32decode(secret + "=" * (-len(secret) % 8))
            msg = struct.pack(">Q", int(time.time()) // 30)
            mac = hmac.new(key, msg, hashlib.sha1).digest()
            off = mac[-1] & 15
            code = struct.unpack(">I", mac[off:off + 4])[0] & 0x7FFFFFFF
            return "%06d" % (code % 1000000)
      '';
      totpCode = pkgs.writeScriptBin "totp-code" ''
        #!${python}/bin/python3
        import sys
        ${totp}
        print(totp(open(sys.argv[1]).read().strip()))
      '';
      # `admin init` as the docs say, answering its prompts; saves the TOTP
      # secret to the file given.
      adminInit = pkgs.writeScriptBin "admin-init" ''
        #!${python}/bin/python3
        import sys, pexpect
        ${totp}
        user, password, out = sys.argv[1:4]
        p = pexpect.spawn(
            "sudo -u incus-ui incus-ui admin init --config /etc/incus-ui/config.toml",
            encoding="utf-8", timeout=60,
        )
        p.logfile_read = sys.stderr
        p.expect("Username: ")
        p.sendline(user)
        p.expect("Password .*: ")
        p.sendline(password)
        p.expect("Password again: ")
        p.sendline(password)
        p.expect(r"secret=([A-Z2-7]+)")
        secret = p.match.group(1)
        p.expect("Code from the app: ")
        p.sendline(totp(secret))
        p.expect("created")
        p.expect(pexpect.EOF)
        open(out, "w").write(secret)
      '';
      shellTest = pkgs.writeShellScriptBin "shell-test" ''
        exec ${python}/bin/python3 ${./shells.py} "$@"
      '';
      # An Incus image made of busybox alone, so nothing has to be fetched. Its
      # init keeps a shell on the console.
      tinyImage =
        let
          busybox = "${pkgs.pkgsStatic.busybox}/bin/busybox";
        in
        pkgs.runCommand "tiny-image.tar.gz" { } ''
          mkdir -p rootfs/{bin,dev,etc,proc,root,run,sbin,sys,tmp,var}
          cp ${busybox} rootfs/bin/busybox
          for applet in $(${busybox} --list); do
            [ "$applet" = busybox ] || ln -s busybox "rootfs/bin/$applet"
          done
          ln -s ../bin/busybox rootfs/sbin/init
          echo "::respawn:-/bin/sh" > rootfs/etc/inittab
          echo "root:x:0:0:root:/root:/bin/sh" > rootfs/etc/passwd
          echo "root:x:0:" > rootfs/etc/group
          cat > metadata.yaml <<EOF
          architecture: ${pkgs.stdenv.hostPlatform.parsed.cpu.name}
          creation_date: 1
          properties:
            description: busybox
          EOF
          tar --owner=0 --group=0 --numeric-owner --sort=name --mtime=@1 \
            -czf $out metadata.yaml rootfs
        '';
    in
    {
      imports = [
        self.nixosModules.hub
        self.nixosModules.agent
      ];

      virtualisation.memorySize = 2048;
      virtualisation.incus.enable = true;
      # No network: the instance needs none.
      virtualisation.incus.preseed = {
        storage_pools = [
          {
            name = "default";
            driver = "dir";
          }
        ];
        profiles = [
          {
            name = "default";
            devices.root = {
              type = "disk";
              path = "/";
              pool = "default";
            };
          }
        ];
      };
      networking.nftables.enable = true;

      services.incus-ui-hub = {
        enable = true;
        settings = {
          bind = "127.0.0.1:8484";
          agent_bind = "127.0.0.1:8485";
          agent_urls = [ "https://localhost:8485" ];
          public_origin = "http://localhost:8484";
        };
        # The web port on one interface, the agent port on two (as when agent_urls
        # lists a LAN and a NetBird URL). The interfaces need not exist here.
        openFirewallOn = [ "eth1" ];
        openAgentFirewallOn = [
          "eth1"
          "eth2"
        ];
      };
      services.incus-ui-agent.enable = true;

      # Switched to at the end; until then updates are off, as by default.
      specialisation.updates.configuration = {
        services.incus-ui-agent.update = {
          enable = true;
          flake = flakeLink;
        };
        nix.settings.substituters = lib.mkForce [ ];
      };
      environment.etc."test-flake.nix".text = ''
        {
          outputs = _: {
            nixosConfigurations.machine.config.system.build.toplevel = throw "${buildError}";
          };
        }
      '';

      users.users.alice.isNormalUser = true;

      # `login` prints it before it starts the shell.
      users.motd = "motd of the test";
      environment.etc."tiny-image.tar.gz".source = tinyImage;

      environment.systemPackages = [
        adminInit
        totpCode
        pkgs.curl
        pkgs.git
        pkgs.jq
        pkgs.sqlite
        pkgs.tmux
        shellTest
      ];
    };

  testScript = ''
    import json
    import shlex

    api = "http://127.0.0.1:8484/api/v1"

    machine.wait_for_unit("incus-ui.service")
    machine.wait_for_open_port(8484)
    machine.wait_for_open_port(8485)

    with subtest("the web app is served from the default web_dir"):
        page = machine.succeed("curl -sf -D /tmp/headers http://127.0.0.1:8484/")
        assert "flutter_bootstrap.js" in page, page
        machine.succeed("grep -i '^etag: \"' /tmp/headers")

    with subtest("the ports are open only on the given interfaces"):
        import re

        rules = machine.succeed("nft list ruleset")
        opened = {}  # (interface, port)
        for line in rules.splitlines():
            if "dport" not in line:
                continue
            ports = {int(p) for p in re.findall(r"\d+", line.split("dport", 1)[1])}
            hub_ports = ports & {8484, 8485}
            if not hub_ports:
                continue
            # A rule without `iifname` would open the port on every interface.
            iface = re.search(r'iifname "([^"]+)"', line)
            assert iface, f"hub port opened without iifname: {line!r}\n{rules}"
            for port in hub_ports:
                opened[(iface.group(1), port)] = line
        assert set(opened) == {("eth1", 8484), ("eth1", 8485), ("eth2", 8485)}, (opened, rules)

    with subtest("the agent waits for enrollment"):
        machine.wait_for_unit("multi-user.target")
        machine.succeed("systemctl show -p ConditionResult --value incus-ui-agent | grep -x no")

    with subtest("admin init makes the user"):
        machine.succeed("admin-init ${username} '${password}' /root/totp-secret")

    with subtest("sign in and add a host"):
        login = json.dumps({
            "username": "${username}",
            "password": "${password}",
            "totp": machine.succeed("totp-code /root/totp-secret").strip(),
            "bearer": True,
        })
        token = json.loads(machine.succeed(
            f"curl -sf {api}/auth/login -H 'content-type: application/json' -d '{login}'"
        ))["token"]
        auth = f"-H 'authorization: Bearer {token}'"
        host = json.loads(machine.succeed(
            f"curl -sf {api}/hosts {auth} -H 'content-type: application/json' -d '{{\"name\":\"node1\"}}'"
        ))

    with subtest("enroll and start the agent"):
        machine.succeed(
            f"printf %s '{host['token']}' | incus-ui-agent enroll - --state-dir /var/lib/incus-ui-agent"
        )
        machine.succeed("systemctl start incus-ui-agent")
        machine.wait_for_unit("incus-ui-agent.service")

    with subtest("the host is online"):
        def online(_):
            hosts = json.loads(machine.succeed(f"curl -sf {api}/hosts {auth}"))
            return [h["status"]["state"] for h in hosts] == ["online"]

        retry(online, timeout_seconds=120)
        hosts = json.loads(machine.succeed(f"curl -sf {api}/hosts {auth}"))
        assert hosts[0]["id"] == host["host_id"], hosts
        assert hosts[0]["incus_version"] not in (None, "unknown"), hosts

    with subtest("the agent returns its own log through the hub"):
        logs = json.loads(machine.succeed(
            f"curl -sf -D /tmp/log-headers '{api}/hosts/{host['host_id']}/logs?unit=agent' {auth}"
        ))
        machine.succeed("grep -q '^HTTP/.* 200 ' /tmp/log-headers")
        assert "incus-ui-agent" in logs["text"], logs

    with subtest("updates are off by default"):
        updates = json.loads(machine.succeed(f"curl -sf {api}/updates {auth}"))
        [summary] = updates["hosts"]
        assert summary["host_id"] == host["host_id"], updates
        assert summary["is_hub_host"] is True, updates
        assert summary["configured"] is False, updates
        generations = json.loads(machine.succeed(
            f"curl -sf {api}/hosts/{host['host_id']}/generations {auth}"
        ))
        assert isinstance(generations, list), generations

    with subtest("a small container"):
        machine.wait_for_unit("incus-preseed.service")
        machine.succeed("incus image import /etc/tiny-image.tar.gz --alias tiny")
        machine.succeed("incus launch tiny web")
        machine.succeed("incus exec web -- true")

    # A real sftp-server on the host, and Incus's own for the container.
    for target in [f"{api}/hosts/{host['host_id']}/instances/web", f"{api}/hosts/{host['host_id']}"]:
        with subtest(f"files: {'the container' if 'instances' in target else 'the host'}"):
            files = f"{target}/files"
            json_post = f"curl -sf {auth} -H 'content-type: application/json'"
            machine.succeed(f"{json_post} {files}/folder -d '{{\"path\":\"/tmp/f\"}}'")
            machine.succeed("seq 200000 > /root/up")
            machine.succeed(
                f"curl -sf {auth} -T /root/up '{files}/content?path=/tmp/f/new&overwrite=false'"
            )
            machine.fail(
                f"curl -sf {auth} -T /root/up '{files}/content?path=/tmp/f/new&overwrite=false'"
            )
            machine.succeed(
                f"{json_post} {files}/move -d '{{\"path\":\"/tmp/f/new\",\"to\":\"/tmp/f/moved\"}}'"
            )
            listed = json.loads(machine.succeed(f"curl -sf {auth} '{files}?path=/tmp/f'"))
            assert [e["name"] for e in listed["entries"]] == ["moved"], listed
            machine.succeed(
                f"curl -sf {auth} '{files}/content?path=/tmp/f/moved' | cmp - /root/up"
            )
            # Incus's server doesn't resolve links as OpenSSH's does.
            run = "incus exec web -- " if "instances" in target else ""
            machine.succeed(f"{run}ln -s moved /tmp/f/link")
            machine.succeed("seq 3 > /root/up")
            machine.succeed(
                f"curl -sf {auth} -T /root/up '{files}/content?path=/tmp/f/link&overwrite=true'"
            )
            machine.succeed(f"{run}test -L /tmp/f/link")
            machine.succeed(f"{run}cat /tmp/f/moved | cmp - /root/up")
            machine.succeed(f"curl -sf {auth} -X DELETE '{files}?path=/tmp/f&recursive=true'")
            machine.fail(f"curl -sf {auth} '{files}?path=/tmp/f'")

    # For shells.py.
    login = json.dumps({"username": "${username}", "password": "${password}"})
    machine.succeed(f"printf %s '{login}' > /root/login.json")
    machine.succeed(f"printf %s '{token}' > /root/token")
    machine.succeed(f"printf %s '{host['host_id']}' > /root/host-id")
    for check in [
        "fresh_code",
        "host",
        "survivors",
        "logout",
        "instance",
        "unread",
        "console",
        "refusals",
        # Last: it looks at what the others left in the journal.
        "logs",
    ]:
        with subtest(f"shells: {check}"):
            print(machine.succeed(f"shell-test {check} 2>&1"))

    with subtest("the flake is in the repository of a normal user"):
        def alice(command):
            return machine.succeed(f"su alice -c {shlex.quote(command)}")

        alice("mkdir -p ${flakeDir} && cp /etc/test-flake.nix ${flakeDir}/flake.nix")
        alice("ln -s ${flakeDir} ${flakeLink}")
        lock = json.dumps({"nodes": {"root": {}}, "root": "root", "version": 7})
        alice(f"printf %s '{lock}' > ${flakeDir}/flake.lock")
        alice(
            "cd ${repoDir} && git init -q && git add -A && "
            "git -c user.name=alice -c user.email=alice@localhost commit -qm config"
        )

        def flake_state():
            return alice("cd ${flakeDir} && ls -lA && sha256sum * && git status --porcelain")

        before = flake_state()
        # Root may not just read it.
        refusal = machine.fail(
            "nix --extra-experimental-features 'nix-command flakes' "
            "flake metadata ${flakeDir} 2>&1"
        )
        assert "is not owned by current user" in refusal, refusal

    with subtest("a preview and an update run nix, and leave flake.lock alone if it fails"):

        machine.succeed(
            "/run/current-system/specialisation/updates/bin/switch-to-configuration test"
        )

        def configured(_):
            updates = json.loads(machine.succeed(f"curl -sf {api}/updates {auth}"))
            return [(h["online"], h["configured"]) for h in updates["hosts"]] == [(True, True)]

        retry(configured, timeout_seconds=120)
        machine.succeed("systemctl show -p OOMPolicy --value incus-ui-agent | grep -x continue")

        # `-s` without `-f`: the refusal is what we want to read.
        preview = machine.succeed(
            f"curl -s {auth} -H 'content-type: application/json' "
            f"{api}/hosts/{host['host_id']}/update/preview -d '{{\"scope\":\"all\"}}'"
        )
        assert "${buildError}" in preview, preview

        # Starting one needs a fresh code, of a step in which none was used yet.
        code = machine.succeed(
            "sleep $((31 - $(date +%s) % 30)); totp-code /root/totp-secret"
        ).strip()
        post = f"curl -sf {auth} -H 'content-type: application/json'"
        machine.succeed(f"{post} {api}/auth/reauth -d '{{\"totp\":\"{code}\"}}'")
        run_id = json.loads(machine.succeed(
            f"{post} {api}/hosts/{host['host_id']}/update -d '{{\"scope\":\"all\"}}'"
        ))["run_id"]

        def get_run():
            return json.loads(machine.succeed(f"curl -sf {api}/updates/runs/{run_id} {auth}"))

        retry(lambda _: get_run()["state"] != "running", timeout_seconds=300)
        run = get_run()
        print(run["log"])
        assert run["state"] == "failed", run
        # Only nix, run by the updater's own unit, can have said this.
        assert "${buildError}" in run["log"], run
        after = flake_state()
        assert after == before, (before, after)
  '';
}
