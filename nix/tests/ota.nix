# NixOS VM test: the way out of a bad release. On a real machine, the hub updates
# its own host to a system in which the hub and the agent are restarted, then to
# a release whose Incus doesn't start, and back from there, then to one whose agent
# can't reach the hub, which the host has to leave by itself, and a cleanup of its
# old generations; all of it through the hub's API, as the app does. Don't release
# what fails this.
self:
{ ... }:
let
  username = "admin";
  password = "correct horse battery staple";
  flakeDir = "/etc/nixos";
in
{
  name = "incus-ui-ota";

  nodes.machine =
    { lib, pkgs, ... }:
    let
      inherit (import ./admin.nix pkgs) totpCode adminInit;
      # Both units differ from those of the system before, so the switch restarts them.
      release = name: {
        systemd.services.incus-ui.environment.TEST_RELEASE = name;
        systemd.services.incus-ui-agent.environment.TEST_RELEASE = name;
      };
    in
    {
      imports = [
        self.nixosModules.hub
        self.nixosModules.agent
      ];

      virtualisation.memorySize = 2048;
      virtualisation.incus.enable = true;
      networking.nftables.enable = true;
      # Everything is in the VM's store.
      nix.settings.substituters = lib.mkForce [ ];

      services.incus-ui-hub = {
        enable = true;
        settings = {
          bind = "127.0.0.1:8484";
          agent_bind = "127.0.0.1:8485";
          agent_urls = [ "https://localhost:8485" ];
          public_origin = "http://localhost:8484";
        };
      };
      services.incus-ui-agent = {
        enable = true;
        update = {
          enable = true;
          flake = flakeDir;
          undoAfterMinutes = 5;
          cleanup.keep = 1;
        };
      };

      specialisation.good.configuration = release "good";
      specialisation.bad.configuration = lib.mkMerge [
        (release "bad")
        {
          systemd.services.incus = {
            serviceConfig.ExecStart = lib.mkForce "${pkgs.coreutils}/bin/false";
            serviceConfig.ExecStartPost = lib.mkForce "";
          };
        }
      ];

      specialisation.lost.configuration = lib.mkMerge [
        (release "lost")
        { systemd.services.incus-ui-agent.serviceConfig.IPAddressDeny = "any"; }
      ];

      environment.systemPackages = [
        adminInit
        totpCode
        pkgs.curl
      ];
    };

  testScript = ''
    import json

    api = "http://127.0.0.1:8484/api/v1"
    profile = "/nix/var/nix/profiles/system"

    machine.wait_for_unit("incus-ui.service")
    machine.wait_for_open_port(8484)
    machine.wait_for_unit("incus.service")
    first = machine.succeed("readlink -f /run/current-system").strip()
    # The test driver boots the system without a generation.
    machine.succeed(f"nix-env -p {profile} --set {first}")
    system = {
        name: machine.succeed(f"readlink -f {first}/specialisation/{name}").strip()
        for name in ["good", "bad", "lost"]
    }

    machine.succeed("admin-init ${username} '${password}' /root/totp-secret")
    # A step later: each code works once.
    code = machine.succeed(
        "sleep $((31 - $(date +%s) % 30)); totp-code /root/totp-secret"
    ).strip()
    login = json.dumps({
        "username": "${username}", "password": "${password}", "totp": code, "bearer": True,
    })
    token = json.loads(machine.succeed(
        f"curl -sf -H 'content-type: application/json' {api}/auth/login -d '{login}'"
    ))["token"]
    auth = f"-H 'authorization: Bearer {token}' -H 'content-type: application/json'"

    def get(path):
        """None while the hub is down, as it is for a moment in its own update."""
        status, text = machine.execute(f"curl -sf {auth} {api}{path}")
        return json.loads(text) if status == 0 else None

    def post(path, body):
        return json.loads(machine.succeed(f"curl -sf {auth} {api}{path} -d '{json.dumps(body)}'"))

    def fresh_code():
        code = machine.succeed(
            "sleep $((31 - $(date +%s) % 30)); totp-code /root/totp-secret"
        ).strip()
        machine.succeed(f"curl -sf {auth} {api}/auth/reauth -d '{{\"totp\":\"{code}\"}}'")

    added = post("/hosts", {"name": "machine"})
    host = f"/hosts/{added['host_id']}"
    machine.succeed(f"incus-ui-agent enroll {added['token']}")
    machine.succeed("systemctl start incus-ui-agent")

    def can_update(_):
        updates = get("/updates")
        return updates is not None and [
            (h["online"], h["configured"]) for h in updates["hosts"]
        ] == [(True, True)]

    def release(name):
        """What the host's flake builds from now on."""
        path = system[name]
        flake = (
            "{ outputs = _: { nixosConfigurations.machine.config.system.build.toplevel = "
            f'builtins.appendContext "{path}" {{ "{path}".path = true; }}; }}; }}'
        )
        lock = json.dumps({"nodes": {"root": {}}, "root": "root", "version": 7})
        machine.succeed(
            f"mkdir -p ${flakeDir} && printf %s '{flake}' > ${flakeDir}/flake.nix"
            f" && printf %s '{lock}' > ${flakeDir}/flake.lock"
        )

    def finished(run_id):
        def over(_):
            run = get(f"/updates/runs/{run_id}")
            return run is not None and run["state"] not in ["running", "verifying"]

        retry(over, timeout_seconds=1200)
        run = get(f"/updates/runs/{run_id}")
        print(run["log"])
        return run

    def unit_release(unit):
        return machine.succeed(
            f"tr '\\0' '\\n' < /proc/$(systemctl show -p MainPID --value {unit})/environ"
            " | grep '^TEST_RELEASE=' || true"
        ).strip()

    def live():
        return machine.succeed("readlink -f /run/current-system").strip()

    retry(can_update, timeout_seconds=300)

    with subtest("an update that restarts the hub and the agent"):
        release("good")
        fresh_code()
        run = finished(post(f"{host}/update", {"scope": "all"})["run_id"])
        assert run["state"] == "succeeded", run
        assert run["target_system"] == system["good"], run
        assert live() == system["good"]
        for unit in ["incus-ui", "incus-ui-agent"]:
            assert unit_release(unit) == "TEST_RELEASE=good", unit

    with subtest("a release without a working Incus can be rolled back from the app"):
        release("bad")
        fresh_code()
        run = finished(post(f"{host}/update", {"scope": "all"})["run_id"])
        print(run["state"], run["message"])
        assert live() == system["bad"]
        machine.execute("systemctl restart incus.service")
        machine.fail("systemctl is-active incus.service")
        # The agent is there all the same, and stays.
        retry(can_update, timeout_seconds=120)
        machine.succeed("sleep 15; systemctl is-active incus-ui-agent")
        assert can_update(None)

        generations = get(f"{host}/generations")
        before = next(g for g in generations if g["system"] == system["good"])
        fresh_code()
        run = finished(post(f"{host}/rollback", {"generation": before["number"]})["run_id"])
        assert run["state"] == "succeeded", run
        assert live() == system["good"]
        machine.succeed("systemctl restart incus.service")
        machine.wait_for_unit("incus.service")
        retry(can_update, timeout_seconds=120)

    with subtest("a release whose agent can't reach the hub is taken back"):
        release("lost")
        before = machine.succeed("cat ${flakeDir}/flake.lock")
        fresh_code()
        run = finished(post(f"{host}/update", {"scope": "all"})["run_id"])
        assert run["state"] == "failed", run
        assert "so the system before is back" in run["message"], run
        assert live() == system["good"]
        assert machine.succeed(f"readlink -f {profile}").strip() == system["good"]
        assert machine.succeed("cat ${flakeDir}/flake.lock") == before
        retry(can_update, timeout_seconds=120)

    with subtest("a cleanup deletes old systems, and keeps those in use"):
        # A system that only a generation keeps.
        old = machine.succeed(
            "mkdir /tmp/old-system && echo old > /tmp/old-system/nixos-version"
            " && nix-store --add /tmp/old-system"
        ).strip()
        for path in [old, system["good"]]:
            machine.succeed(f"nix-env -p {profile} --set {path}")
        cleanup = get(f"{host}/cleanup")
        assert (cleanup["keep"], cleanup["automatic"]) == (1, True), cleanup
        before = get(f"{host}/generations")
        kept = [g for g in before if g["number"] not in cleanup["removable"]]
        assert {g["system"] for g in kept} == {first, system["good"]}, before
        assert old in [g["system"] for g in before], before

        fresh_code()
        job = post(f"{host}/cleanup", {"generations": cleanup["removable"]})["job_id"]
        retry(lambda _: get(f"/jobs/{job}")["state"] != "running", timeout_seconds=900)
        last = get(f"{host}/cleanup")["last"]
        print(last)
        assert get(f"/jobs/{job}")["state"] == "success", last
        assert last["state"] == "succeeded" and last["freed"], last
        assert last["deleted"] == cleanup["removable"], last
        assert get(f"{host}/generations") == kept
        machine.fail(f"test -e {old}")
        machine.succeed(f"test -e {first}/init && test -e {system['good']}/init")
        assert live() == system["good"]

    with subtest("systemd watches both"):
        for unit in ["incus-ui", "incus-ui-agent"]:
            assert machine.succeed(f"systemctl show -p WatchdogUSec --value {unit}").strip() != "0"
            # It would have been killed by now if it didn't say that it is well.
            assert machine.succeed(f"systemctl show -p NRestarts --value {unit}").strip() == "0"
            pinged = f"systemctl show -p WatchdogTimestampMonotonic --value {unit}"
            earlier = int(machine.succeed(pinged))
            retry(lambda _: int(machine.succeed(pinged)) > earlier, timeout_seconds=150)

    with subtest("the hub is backed up, and a backup brings it back"):
        machine.succeed("systemctl start incus-ui-backup.service")
        backup = machine.succeed("ls -d /var/lib/incus-ui-backup/incus-ui-*").strip()
        assert sorted(machine.succeed(f"ls {backup}").split()) == [
            "hub.crt", "hub.key", "incus-ui.db",
        ]
        machine.succeed("systemctl stop incus-ui && rm -rf /var/lib/incus-ui/*")
        machine.succeed(
            f"install -o incus-ui -g incus-ui -m 0600 {backup}/* /var/lib/incus-ui/"
        )
        machine.succeed("systemctl start incus-ui")
        # The same sign-in, and the agent knows the hub again.
        retry(can_update, timeout_seconds=300)
  '';
}
