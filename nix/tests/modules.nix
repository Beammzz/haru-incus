# NixOS VM test: the hub and agent modules on one node with Incus. Make the
# user with `admin init` (driven through a pty), sign in with password + TOTP,
# add a host, enroll the agent with its token, start it, and wait until the
# hub lists the host as online. Then move files to and from the host and a small
# container, and open shells on both, as the app does (shells.py). Turn on S3 at a
# bridge's address, and see that an object stays readable when the address changes
# and when Incus restarts. Move the container between projects, with limits that are
# given out in full, and roll it back there. Change an OCI container from a registry of the VM's own
# as the editor does, and update it: what was changed stays. Change a profile that containers of two
# projects have, and delete it once none does. Publish images, download and delete them, upload them
# again as one file and as two, and make containers from them. Pause a container, and rebuild one with a
# fixed address, which a rollback brings back. Last, turn on updates and start one of
# a flake that can't be built, in the git repository of a normal user.
# The whole takes long where it is emulated, so each of `parts` is also a test of
# its own (`modules-<part>`): the same start, then only that part.
self:
{
  name ? "modules",
  parts ? [
    # Before `shells`, which stops the container that it needs.
    "host"
    "shells"
    "projects"
    "apps"
    "images"
    "updates"
  ],
}:
{ lib, ... }:
let
  username = "admin";
  password = "correct horse battery staple";
  # The flake is in a subdirectory of its owner's repository.
  repoDir = "/home/alice/config";
  flakeDir = "${repoDir}/nixos";
  # What the agent is given: a link to it, as `/etc/nixos` often is.
  flakeLink = "/home/alice/nixos";
  buildError = "the test's flake was evaluated";

  # Each needs only what comes before them all. `updates` is last, as it
  # switches the system.
  sections = {
    shells = ''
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
    '';
    host = ''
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

      with subtest("S3 that can't be turned on is off"):
          machine.succeed("ip addr del 192.0.2.1/24 dev incusbr0")
          ended = job("PUT", "/s3", {"mode": "bridge"})
          assert ended["state"] == "failure", ended
          # Incus itself refused it, when it tried to listen.
          assert "Cannot listen on http socket" in ended["message"], ended
          assert "S3 is off" in ended["message"], ended
          assert s3_status()["mode"] == "off"
          # The setting alone doesn't show that nothing listens: from off, Incus
          # goes back to every address.
          assert incus_listeners() == "", incus_listeners()

          # By hand it does just that, and "off" still closes it.
          machine.fail("incus config set core.storage_buckets_address=192.0.2.1:8555")
          assert s3_status()["mode"] == "off"
          assert ":9000 " in incus_listeners(), incus_listeners()
          succeeds("PUT", "/s3", {"mode": "off"})
          assert s3_status()["mode"] == "off"
          assert incus_listeners() == "", incus_listeners()
          machine.succeed("ip addr add 192.0.2.1/24 dev incusbr0")

      with subtest("an object at the bridge's address"):
          succeeds("PUT", "/s3", {"mode": "bridge"})
          s3 = s3_status()
          assert (s3["mode"], s3["address"], s3["network"]) == (
              "bridge", "192.0.2.1:8555", "incusbr0"
          ), s3
          listening = incus_listeners()
          assert len(listening.splitlines()) == 1 and "192.0.2.1:8555" in listening, listening
          machine.succeed(f"printf %s {shlex.quote(s3['certificate'])} > /root/incus.crt")

          succeeds("POST", "/buckets", {"pool": "default", "name": "photos"})
          keys = "/pools/default/buckets/photos/keys"
          fresh_code()
          status, key = request("POST", keys, {"name": "app", "role": "admin"})
          assert status == 201, (status, key)
          assert request("POST", keys, {"name": "app", "role": "admin"})[0] == 409
          listed = request("GET", keys)[1]
          # Incus makes the first one with the bucket.
          assert [k["name"] for k in listed] == ["admin", "app"], listed
          assert "secret_key" not in listed[1], listed
          assert request("GET", f"{keys}/app/secret")[1] == {"secret_key": key["secret_key"]}

          # The certificate names the host, not the bridge's address.
          def s3_curl(ip, arguments=""):
              user = shlex.quote(f"{key['access_key']}:{key['secret_key']}")
              return (
                  f"curl -sf --aws-sigv4 aws:amz:us-east-1:s3 --user {user} "
                  f"--cacert /root/incus.crt --resolve {s3['server_name']}:8555:{ip} "
                  f"{arguments} https://{s3['server_name']}:8555/photos/object"
              )

          def reads_object(ip):
              return f"{s3_curl(ip)} | cmp - /root/object"

          machine.succeed("seq 1000 > /root/object")
          machine.succeed(s3_curl("192.0.2.1", "-T /root/object"))
          machine.succeed(reads_object("192.0.2.1"))

      with subtest("a DHCP range is removed"):
          ranges = "incus network get incusbr0 ipv4.dhcp.ranges"
          assert machine.succeed(ranges).strip() == "192.0.2.10-192.0.2.20"
          ipv4 = {"address": "192.0.2.1/24", "nat": False, "dhcp": True}
          succeeds("PATCH", "/networks/incusbr0", {"ipv4": ipv4})
          machine.fail("incus network show incusbr0 | grep dhcp.ranges")
          machine.succeed(reads_object("192.0.2.1"))

      with subtest("S3 follows the bridge's address"):
          ipv4["address"] = "198.51.100.1/24"
          succeeds("PATCH", "/networks/incusbr0", {"ipv4": ipv4})
          s3 = s3_status()
          assert (s3["mode"], s3["address"]) == ("bridge", "198.51.100.1:8555"), s3
          machine.succeed(reads_object("198.51.100.1"))

      with subtest("Incus restarts with S3 on"):
          machine.succeed("systemctl restart incus")
          machine.succeed("incus list")
          machine.wait_until_succeeds(reads_object("198.51.100.1"), timeout=120)

      with subtest("S3 off, and no secret in the journal"):
          succeeds("PUT", "/s3", {"mode": "off"})
          assert incus_listeners() == "", incus_listeners()
          succeeds("DELETE", "/pools/default/buckets/photos")
          assert request("GET", "/storage")[1]["buckets"] == []
          secret = shlex.quote(key["secret_key"])
          machine.fail(
              f"journalctl -u incus-ui -u incus-ui-agent -u incus | grep -F -e {secret}"
          )
    '';
    projects = ''
      with subtest("a container moves to a project with its volume"):
          # The check of the shells took its `sh` away.
          # Incus was just restarted and may still be busy with the instance.
          machine.wait_until_succeeds("incus delete -f web", timeout=60)
          machine.succeed("incus launch tiny web")
          succeeds("POST", "/projects", {"name": "media", "separate": False})
          succeeds("POST", "/volumes", {"pool": "default", "name": "films", "kind": "filesystem"})
          succeeds("POST", "/instances/web/volumes", {
              "pool": "default", "volume": "films", "path": "/films",
          })
          machine.succeed("incus exec web -- sh -c 'echo reel > /films/a; echo mine > /root/a'")
          status, reply = request("POST", "/instances/web/move", {"to": "media"})
          assert status == 409, (status, reply)
          machine.succeed("incus stop -f web")
          succeeds("POST", "/instances/web/move", {"to": "media"})
          assert (names("default"), names("media")) == ([], ["web"])
          in_project("media", "start web")
          assert in_project("media", "exec web -- cat /films/a /root/a") == "reel\nmine"

      with subtest("one name in two projects"):
          machine.succeed("incus launch tiny web")

          # The events may not be there yet.
          def both(_):
              listed = json.loads(machine.succeed(f"curl -sf '{api}/instances?all_projects=true' {auth}"))
              return sorted(i["project"] for i in listed) == ["default", "media"]

          retry(both, timeout_seconds=60)
          succeeds("POST", "/instances/web/actions?project=media", {"action": "stop", "force": True})
          assert in_project("media", "list -c s -f csv") == "STOPPED"
          assert in_project("default", "list -c s -f csv") == "RUNNING"
          in_project("media", "start web")
          text = json.loads(machine.succeed(
              f"curl -sf {auth} '{api}/hosts/{host['host_id']}/instances/web/files?path=/films&project=media'"
          ))
          assert [e["name"] for e in text["entries"]] == ["a"], text
          [films] = request("GET", "/storage?all_projects=true")[1]["volumes"]
          assert films["users"] == [{"project": "media", "name": "web"}], films

      # As an image update leaves it: the version before is kept beside it.
      with subtest("limits that are given out in full"):
          in_project("media", "config set web user.incusui.image=docker.io/library/web:1")
          in_project("media", "copy web web-old")
          in_project("media", "config set web-old user.incusui.previous_of=web")
          limits = "/projects/media/limits"
          split = [{"name": "web", "memory_mib": 256, "cpus": 1}]
          before = features("media")
          status, reply = request("PUT", limits, {"memory_mib": 256, "cpus": 2, "instances": []})
          assert status == 400 and "web" in reply["error"]["message"], (status, reply)
          succeeds("PUT", limits, {"memory_mib": 256, "cpus": 2, "instances": split})
          status, reply = request("GET", limits)
          assert (reply["memory_mib"], reply["cpus"], reply["kept_cpus"]) == (256, 2, 1), reply
          assert [i["memory_mib"] for i in reply["instances"]] == [256], reply
          # Incus itself holds them to it.
          refusal = machine.fail(
              "incus --project media init tiny more -c limits.memory=64MiB -c limits.cpu=1 2>&1"
          )
          assert "limits" in refusal, refusal
          got = in_project("media", "exec web -- cat /sys/fs/cgroup/memory.max")
          assert got == str(256 << 20), got

      with subtest("a rollback in a full project"):
          def memory(name):
              return in_project("media", f"config get {name} limits.memory")

          parked = memory("web-old")
          in_project("media", "exec web -- touch /root/newer")
          succeeds("POST", "/instances/web/oci/rollback?project=media")
          assert (memory("web"), memory("web-old")) == ("256MiB", parked)
          assert in_project("media", "exec web -- ls /root") == "a"
          succeeds("POST", "/instances/web/oci/rollback?project=media")
          assert (memory("web"), memory("web-old")) == ("256MiB", parked)
          assert in_project("media", "exec web -- ls /root") == "a\nnewer"

      with subtest("other limits"):
          lower = {"memory_mib": 128, "cpus": 2, "instances": []}
          status, reply = request("PUT", limits, lower)
          assert status == 400, (status, reply)
          succeeds("PUT", limits, {**lower, "instances": [{"name": "web", "memory_mib": 128}]})
          assert memory("web") == "128MiB", memory("web")
          status, reply = request("DELETE", "/projects/media")
          assert status == 409, (status, reply)
          # What the caps don't name stays, as Incus takes the config as a whole.
          assert features("media") == before, features("media")
          succeeds("PUT", "/projects/default/limits", {
              "memory_mib": 512, "instances": [{"name": "web", "memory_mib": 512}],
          })
          succeeds("PUT", "/projects/default/limits", {
              "instances": [{"name": "web", "memory_mib": 0}],
          })
          assert "false" not in features("default").values(), features("default")

      with subtest("both versions move into a project of its own things"):
          in_project("media", "stop -f web")
          succeeds("POST", "/projects", {"name": "lab", "separate": True})
          succeeds("PUT", "/projects/lab/limits", {"cpus": 3, "instances": []})
          succeeds("PATCH", "/projects/lab", {"description": "Tests"})
          [lab] = [p for p in request("GET", "/projects")[1] if p["name"] == "lab"]
          assert (lab["separate"], lab["cpus"]["limit"]) == (True, 3), lab
          # `films` stays behind, so neither version may use it.
          in_project("media", "config device remove web vol-0")
          ended = job("POST", "/instances/web/move?project=media", {"to": "lab"})
          assert ended["state"] == "failure" and ended["message"].startswith("web-old: "), ended
          assert (names("media"), names("lab")) == (["web", "web-old"], []), ended
          in_project("media", "config device remove web-old vol-0")
          succeeds("POST", "/instances/web/move?project=media", {"to": "lab"})
          assert (names("media"), names("lab")) == ([], ["web", "web-old"])
          succeeds("DELETE", "/projects/media")
          succeeds("POST", "/instances/web/oci/rollback?project=lab")
          # It runs, as it did before it was swapped out, with the limits of now.
          got = in_project("lab", "exec web -- cat /sys/fs/cgroup/memory.max")
          assert got == str(128 << 20), got

      with subtest("a volume of a separate project"):
          in_project("lab", "storage volume create default films")
          volumes = request("GET", "/storage?all_projects=true")[1]["volumes"]
          assert [(v["name"], v["project"]) for v in volumes] == [
              ("films", "default"), ("films", "lab")
          ], volumes
          succeeds("DELETE", "/pools/default/volumes/films?project=lab")
          volumes = request("GET", "/storage?all_projects=true")[1]["volumes"]
          assert [v["project"] for v in volumes] == ["default"], volumes
    '';
    apps = ''
      has_lab()

      def push(page):
          machine.succeed(
              f"skopeo --insecure-policy copy docker-archive:/etc/web-{page}.tar.gz "
              "docker://localhost:5000/test/web:1"
          )

      def serves(page):
          machine.wait_until_succeeds(
              f"curl -sf http://127.0.0.1:8080/ | grep -x {page}", timeout=60
          )

      def record():
          return json.loads(machine.succeed("incus query /1.0/instances/app"))

      def read(path, name="app"):
          status, reply = request("GET", f"/instances/{name}/{path}")
          assert status == 200, (status, reply)
          return reply

      def settings(version, values, name="app"):
          body = {"version": version, "set": values, "unset": []}
          return "PATCH", f"/instances/{name}/settings", body

      def put_yaml(version, text):
          return "PUT", "/instances/app/yaml", {"version": version, "yaml": text}

      # Refused for its version: an offline host or a running write is a 409 too.
      def is_stale(method, path, body):
          status, reply = request(method, path, body)
          assert status == 409, (status, reply)
          assert "changed meanwhile" in reply["error"]["message"], reply

      with subtest("an OCI container from a registry"):
          machine.wait_for_open_port(5000)
          push("one")
          # A card from the default profile, as hosts have it. Without one Incus
          # leaves the loopback of an OCI container down, and no port is reached.
          machine.succeed("incus profile device add default eth0 nic network=incusbr0 name=eth0")
          # The hub has no endpoint that adds a registry.
          machine.succeed(
              "runuser -u incus-ui -- sqlite3 -cmd '.timeout 10000' /var/lib/incus-ui/incus-ui.db "
              "\"INSERT INTO registries VALUES ('localhost:5000', 'https://localhost:5000')\""
          )
          succeeds("POST", "/instances", {
              "kind": "oci", "name": "app", "registry": "localhost:5000",
              "image": "test/web", "tag": "1", "env": [], "ports": [], "volumes": [],
          }, timeout=600)

      with subtest("settings and a port forward, by their forms"):
          first = read("editable")
          assert (first["kind"], first["running"]) == ("oci", True), first
          made = record()["config"]
          succeeds(*settings(first["version"], {"boot.autostart": "true"}))
          succeeds("PUT", "/instances/app/devices/web", {
              "version": read("editable")["version"],
              "device": {
                  "kind": "port_forward", "protocol": "tcp", "listen_address": "127.0.0.1",
                  "listen_port": 8080, "connect_port": 80,
              },
          })
          # The running container takes it at once.
          serves("one")

      with subtest("the firewall opens for a port forward, and closes after it"):
          chain = "nft list chain inet nixos-fw incus-ui-proxy"
          succeeds("PUT", "/instances/app/devices/open", {
              "version": read("editable")["version"],
              "device": {
                  "kind": "port_forward", "protocol": "tcp", "listen_address": "0.0.0.0",
                  "listen_port": 8099, "connect_port": 80,
              },
          })
          machine.wait_until_succeeds(f"{chain} | grep 'dport 8099 accept'", timeout=60)
          # That one listens on the loopback address only.
          machine.fail(f"{chain} | grep 8080")
          version = read("editable")["version"]
          succeeds("DELETE", f"/instances/app/devices/open?version={version}")
          machine.wait_until_fails(f"{chain} | grep 8099", timeout=60)

      with subtest("a change by YAML"):
          document = read("yaml")
          text = document["yaml"]
          assert "volatile." not in text and "user.incusui." not in text, text
          text = text.replace('description: ""', "description: the web server")
          text = text.replace("config:\n", "config:\n  environment.GREETING: hello there\n")
          succeeds(*put_yaml(document["version"], text))
          changed = record()
          assert changed["description"] == "the web server", changed
          config = changed["config"]
          assert config["environment.GREETING"] == "hello there", config
          assert config["boot.autostart"] == "true", config
          # What the editor doesn't show is still there.
          for kept_key in ["volatile.uuid", "user.incusui.image", "user.incusui.digest"]:
              assert config[kept_key] == made[kept_key], (kept_key, config)

      with subtest("a line end in a value is refused"):
          document = read("yaml")
          line = "environment.GREETING: hello there"
          for value in ['"x\\nlxc.hook.pre-start = /bin/true"', "|\n    x\n    lxc.x = 1"]:
              text = document["yaml"].replace(line, f"environment.GREETING: {value}")
              assert text != document["yaml"], text
              status, reply = request(*put_yaml(document["version"], text))
              assert status == 400, (status, reply)
              assert "has control characters" in reply["error"]["message"], reply
          assert record()["config"]["environment.GREETING"] == "hello there"

      with subtest("a save for an old version is refused"):
          is_stale(*settings(first["version"], {"boot.autostart": "false"}))
          is_stale(*put_yaml(first["version"], document["yaml"]))

          instance = "--unix-socket /var/lib/incus/unix.socket http://incus/1.0/instances/app"

          def etag():
              return machine.succeed(f"curl -sf -D - -o /dev/null {instance} | grep -i '^etag:'")

          # A stop changes what Incus keeps for itself, and with it Incus's ETag.
          # Nothing that can be edited does, so what was read still saves.
          seen = read("editable")
          old_etag = etag()
          machine.succeed("incus stop --force app")
          assert etag() != old_etag
          succeeds(*settings(seen["version"], {"boot.autostart": "true"}))
          machine.succeed("incus start app")

          # A description changed on the host: Incus's own ETag may not show it,
          # so the version is what refuses this.
          seen = read("editable")
          old_etag = etag()
          machine.succeed(
              "incus query --wait -X PATCH -d '{\"description\": \"by hand\"}' /1.0/instances/app"
          )
          print(f"Incus's ETag before and after the description changed: {old_etag} {etag()}")
          is_stale(*settings(seen["version"], {"boot.autostart": "false"}))
          kept = record()
          assert kept["description"] == "by hand", kept
          assert kept["config"]["boot.autostart"] == "true", kept
          # The write rests on this: Incus refuses one for another version.
          answered = machine.succeed(
              f"curl -s -o /dev/null -w '%{{http_code}}' -X PUT -H 'If-Match: other' -d '{{}}' {instance}"
          )
          assert answered == "412", answered

      with subtest("an update keeps what was changed"):
          old, seen = record(), read("editable")
          push("two")
          succeeds("POST", "/instances/app/oci/update", timeout=600)
          new = record()
          assert new["config"]["volatile.uuid"] != old["config"]["volatile.uuid"], new
          assert new["config"]["user.incusui.digest"] != old["config"]["user.incusui.digest"], new
          for part in ["devices", "profiles", "description"]:
              assert new[part] == old[part], (part, old, new)
          for setting in ["boot.autostart", "environment.GREETING"]:
              assert new["config"][setting] == old["config"][setting], (setting, new)
          # The new image, through the port forward.
          serves("two")
          # The update changed nothing that can be edited, so what was read before
          # it still saves, on the version that took its place.
          assert read("editable")["version"] == seen["version"]
          succeeds(*settings(seen["version"], {"boot.autostart": "false"}))
          assert record()["config"]["boot.autostart"] == "false"

      with subtest("the kept version isn't changed"):
          version = read("editable", "app-old")["version"]
          status, reply = request(*settings(version, {"boot.autostart": "true"}, "app-old"))
          assert status == 409, (status, reply)
          assert "kept version of app" in reply["error"]["message"], reply

      def profile_of_web(profiles):
          succeeds("PATCH", "/instances/web/settings", {
              "version": read("editable", "web")["version"],
              "set": {}, "unset": [], "profiles": profiles,
          })

      # What the instance gets, from its profiles too.
      def priority(project, name):
          return in_project(project, f"config get {name} boot.autostart.priority --expanded")

      with subtest("a change of a profile reaches the containers of two projects"):
          succeeds("POST", "/profiles", {"name": "extra"})
          profile_of_web(["default", "extra"])
          # This one shares the profiles of `default`.
          succeeds("POST", "/projects", {"name": "shared", "separate": False})
          in_project("shared", "init tiny other -p default -p extra")
          status, extra = request("GET", "/profiles/extra")
          assert status == 200, (status, extra)
          assert extra["used_by"] == [
              {"project": "default", "name": "web"}, {"project": "shared", "name": "other"},
          ], extra
          listed = {(p["project"], p["name"]): p for p in request("GET", "/profiles")[1]}
          # `lab` has profiles of its own.
          assert sorted(listed) == [
              ("default", "default"), ("default", "extra"), ("lab", "default")
          ], listed
          assert listed[("default", "extra")]["used_by"] == extra["used_by"], listed
          change = {
              "version": extra["editable"]["version"],
              "set": {"boot.autostart.priority": "7"}, "unset": [],
          }
          # It says who was seen to have the profile.
          status, reply = request("PATCH", "/profiles/extra/settings", change)
          assert status == 409, (status, reply)
          assert "instances that use it changed" in reply["error"]["message"], reply
          succeeds(
              "PATCH", f"/profiles/extra/settings?used_by_digest={extra['used_by_digest']}", change
          )
          assert (priority("default", "web"), priority("shared", "other")) == ("7", "7")
          assert in_project("default", "config get web boot.autostart.priority") == ""
          # A save rests on this, as one of an instance does.
          answered = machine.succeed(
              "curl -s -o /dev/null -w '%{http_code}' -X PUT -H 'If-Match: other' -d '{}' "
              "--unix-socket /var/lib/incus/unix.socket http://incus/1.0/profiles/extra"
          )
          assert answered == "412", answered

      with subtest("a profile is deleted only once nothing has it"):
          def is_in_use(by):
              status, reply = request("DELETE", "/profiles/extra")
              assert status == 409, (status, reply)
              assert reply["error"]["message"] == f"{by} has the profile", reply

          is_in_use("web")
          profile_of_web(["default"])
          assert priority("default", "web") == ""
          is_in_use("other in project shared")
          in_project("shared", "delete other")
          # It sets something, so deleting it asks for a fresh code.
          fresh_code()
          succeeds("DELETE", "/profiles/extra")
          machine.fail("incus profile show extra")

      with subtest("the cached app image"):
          app = next(i for i in images() if i["cached"] and i["oci"])
          assert app["aliases"] == [], app
          status, reply = request("POST", "/instances", {
              "kind": "image", "name": "from-app", "type": "container",
              "alias": app["fingerprint"], "local": True, "profile": "default",
          })
          assert status == 400, (status, reply)
          assert "an app image" in reply["error"]["message"], reply
          fresh_code()
          assert set(files_of(app["fingerprint"])) == {"metadata", "rootfs"}
          for part in ["metadata", "rootfs"]:
              download(app["fingerprint"], part, f"/root/cached-{part}")
              machine.succeed(f"test -s /root/cached-{part}")
          succeeds("PATCH", f"/local-images/{app['fingerprint']}", {
              "aliases": ["web-image"], "description": "",
          })
          named_app = named("web-image")
          assert (named_app["description"], named_app["cached"], named_app["oci"]) == (
              "", True, True
          ), named_app
          succeeds("DELETE", f"/local-images/{app['fingerprint']}")
          assert app["fingerprint"] not in [i["fingerprint"] for i in images()]
    '';
    images = ''
      has_lab()

      with subtest("publish a snapshot and a stopped container"):
          machine.succeed("incus launch tiny pub")
          machine.wait_until_succeeds("incus exec pub -- sh -c 'echo early > /root/marker'")
          machine.succeed("incus snapshot create pub s0")
          machine.succeed("incus exec pub -- sh -c 'echo golden > /root/marker'")
          status, reply = request(*publish("pub", "golden"))
          assert status == 409, (status, reply)
          assert "stop it first" in reply["error"]["message"], reply
          succeeds(*publish("pub", "early", "s0"), timeout=600)
          machine.succeed("incus stop -f pub")
          succeeds(*publish("pub", "golden"), timeout=600)
          golden = named("golden")
          assert (golden["project"], golden["kind"], golden["description"]) == (
              "default", "container", "from pub"
          ), golden
          assert (golden["oci"], golden["cached"]) == (False, False), golden
          assert golden["size"] > 0 and golden["created_at"] > 0, golden
          fingerprint = golden["fingerprint"]
          assert named("early")["fingerprint"] != fingerprint
          status, reply = request(*publish("pub", "golden"))
          assert status == 409, (status, reply)
          assert "already an image named 'golden'" in reply["error"]["message"], reply

      with subtest("names and a description"):
          path = f"/local-images/{fingerprint}"
          change = {"aliases": ["golden", "team/golden:1"], "description": "The golden one"}
          succeeds("PATCH", path, change)
          golden = named("golden")
          assert golden["aliases"] == ["golden", "team/golden:1"], golden
          assert golden["description"] == "The golden one", golden
          succeeds("PATCH", path, {"aliases": ["golden"], "description": ""})
          golden = named("golden")
          assert (golden["aliases"], golden["description"]) == (["golden"], ""), golden

      with subtest("download it, delete it and upload it again"):
          fresh_code()
          assert files_of(fingerprint) == {"image": f"{fingerprint}.tar.gz"}
          download(fingerprint, "image", "/root/golden.tar.gz")
          assert sha256("/root/golden.tar.gz") == fingerprint
          succeeds("DELETE", f"/local-images/{fingerprint}")
          assert fingerprint not in [i["fingerprint"] for i in images()]
          machine.fail(f"test -e /var/lib/incus/images/{fingerprint}")
          uploads("/root/golden.tar.gz", "golden", "?description=Uploaded%20again")
          again = named("golden")
          assert (again["fingerprint"], again["kind"], again["description"]) == (
              fingerprint, "container", "Uploaded again"
          ), again
          assert made_from(fingerprint, "from-golden", "cat /root/marker") == "golden"

      with subtest("an image that is there, and a name that is taken"):
          fresh_code()
          before = image_files()
          ended = upload("/root/golden.tar.gz", "twice", "?description=Second")
          assert ended["state"] == "failure", ended
          assert "already exists" in ended["message"], ended
          assert named("golden") == again
          assert "twice" not in [a for i in images() for a in i["aliases"]]
          status, reply = put_image("/root/golden.tar.gz", "golden")
          assert status == 409, (status, reply)
          assert "already an image named 'golden'" in reply["error"]["message"], reply
          assert image_files() == before, (before, image_files())

      with subtest("an upload that is cut off leaves nothing"):
          fresh_code()
          before, listed = image_files(), images()
          machine.succeed("head -c 20000000 /dev/urandom > /root/big")
          url = image_url("/local-image-uploads/cut")
          machine.succeed(
              f"curl -s {auth} -H 'content-type: application/octet-stream' --limit-rate 500k "
              f"--max-time 20 -T /root/big {url} >/dev/null 2>&1 &"
          )
          # Incus is writing it.
          machine.wait_until_succeeds(
              "test -n \"$(find /var/lib/incus/images -name 'incus_post_*' -size +100k)\"",
              timeout=20,
          )
          machine.wait_until_fails("pgrep -f 'limit-rate [5]00k'", timeout=60)
          machine.wait_until_succeeds(
              f"test \"$(find /var/lib/incus/images | sort)\" = {shlex.quote(before.strip())}",
              timeout=120,
          )
          assert images() == listed, (listed, images())

      split = "/etc/split-image"
      parts = (f"{split}/metadata.tar.gz", f"{split}/rootfs.squashfs")

      def size(path):
          return int(machine.succeed(f"stat -L -c %s {path}"))

      with subtest("an image of two files"):
          machine.succeed(f"cat {parts[0]} {parts[1]} > /root/joined")
          machine.succeed(f"cat {parts[1]} {parts[0]} > /root/swapped")
          fresh_code()
          before, listed = image_files(), images()
          ended = upload("/root/swapped", "split", f"?metadata_size={size(parts[1])}")
          assert ended["state"] == "failure", ended
          assert "metadata.yaml" in ended["message"], ended
          assert image_files() == before, (before, image_files())
          assert images() == listed, (listed, images())

          # Its metadata has no properties.
          query = f"?metadata_size={size(parts[0])}&description=Two%20files"
          uploads("/root/joined", "split", query)
          image = named("split")
          assert (image["fingerprint"], image["kind"], image["description"]) == (
              sha256(*parts), "container", "Two files"
          ), image
          split_print = image["fingerprint"]

          names_of_parts = files_of(split_print)
          assert names_of_parts == {
              "metadata": f"meta-{split_print}.tar.gz",
              "rootfs": f"{split_print}.squashfs",
          }, names_of_parts
          download(split_print, "metadata", "/root/metadata")
          download(split_print, "rootfs", "/root/rootfs")
          machine.succeed(f"cmp /root/metadata {parts[0]}")
          machine.succeed(f"cmp /root/rootfs {parts[1]}")
          status, reply = request("GET", f"/local-images/{split_print}/files/image")
          assert status == 404, (status, reply)

          succeeds("DELETE", f"/local-images/{split_print}")
          assert split_print not in [i["fingerprint"] for i in images()]
          # What was downloaded is uploaded.
          machine.succeed("cat /root/metadata /root/rootfs > /root/joined")
          uploads("/root/joined", "split", f"?metadata_size={size('/root/metadata')}")
          image = named("split")
          assert (image["fingerprint"], image["description"]) == (split_print, ""), image
          assert made_from(split_print, "from-split", "readlink /sbin/init") == "../bin/busybox"

      with subtest("a virtual machine's image in a project with images of its own"):
          # No VM can run here: the disk is only kept and given back.
          machine.succeed("head -c 300000 /dev/urandom > /root/disk")
          machine.succeed(f"cat {parts[0]} /root/disk > /root/joined")
          fresh_code()
          query = f"?project=lab&vm=true&metadata_size={size(parts[0])}&description=A%20VM"
          uploads("/root/joined", "machine", query)
          image = named("machine")
          assert (image["project"], image["kind"], image["description"]) == (
              "lab", "vm", "A VM"
          ), image
          vm_print = image["fingerprint"]
          assert vm_print == sha256(parts[0], "/root/disk")
          assert set(files_of(vm_print, "?project=lab")) == {"metadata", "rootfs.img"}
          download(vm_print, "rootfs.img", "/root/disk-back", "?project=lab")
          machine.succeed("cmp /root/disk /root/disk-back")
          status, reply = request("GET", f"/local-images/{vm_print}/files")
          assert status == 404, (status, reply)
          succeeds("PATCH", f"/local-images/{vm_print}?project=lab", {
              "aliases": ["machine", "lab/machine"], "description": "A machine",
          })
          image = named("lab/machine")
          assert (image["project"], image["description"]) == ("lab", "A machine"), image
          succeeds("DELETE", f"/local-images/{vm_print}?project=lab")
          assert vm_print not in [i["fingerprint"] for i in images()]

      with subtest("pause and resume a container"):
          def state_of(name):
              return machine.succeed(f"incus list ^{name}$ -c s -f csv").strip()

          machine.succeed("incus init tiny fixed -c limits.memory=64MiB")
          machine.succeed(
              "incus config device add fixed eth0 nic network=incusbr0 name=eth0 "
              "ipv4.address=192.0.2.77 hwaddr=10:66:6a:00:00:77"
          )
          machine.succeed("incus start fixed")
          machine.wait_until_succeeds("incus exec fixed -- sh -c 'echo old > /root/marker'")
          succeeds("POST", "/instances/fixed/actions", {"action": "freeze"})
          assert state_of("fixed") == "FROZEN", state_of("fixed")
          code, reply = request("POST", "/instances/fixed/rebuild", {
              "alias": named("tiny")["fingerprint"], "local": True,
          })
          assert code == 409, (code, reply)
          assert "resume or stop it first" in reply["error"]["message"], reply
          succeeds("POST", "/instances/fixed/actions", {"action": "unfreeze"})
          assert state_of("fixed") == "RUNNING", state_of("fixed")

      with subtest("a rebuild keeps the address and the old system"):
          def card_of(name):
              devices = json.loads(machine.succeed(f"incus query /1.0/instances/{name}"))["devices"]
              return devices["eth0"].get("ipv4.address"), devices["eth0"].get("hwaddr")

          def root_marker():
              look = "incus exec fixed -- sh -c 'cat /root/marker 2>/dev/null || echo none'"
              return machine.wait_until_succeeds(look, timeout=120).strip()

          fixed_card = ("192.0.2.77", "10:66:6a:00:00:77")
          machine.succeed("incus snapshot create fixed s0")
          fresh = {"alias": named("tiny")["fingerprint"], "local": True}
          succeeds("POST", "/instances/fixed/rebuild", fresh, timeout=600)
          assert (state_of("fixed"), state_of("fixed-old")) == ("RUNNING", "STOPPED")
          assert (card_of("fixed"), card_of("fixed-old")) == (fixed_card, (None, None))
          assert root_marker() == "none"
          assert machine.succeed("incus config get fixed limits.memory").strip() == "64MiB"
          assert "s0" in machine.succeed("incus snapshot list fixed-old -f csv")

      with subtest("roll a rebuild back, and forward"):
          for want in ["old", "none"]:
              succeeds("POST", "/instances/fixed/oci/rollback", timeout=600)
              assert (state_of("fixed"), state_of("fixed-old")) == ("RUNNING", "STOPPED")
              assert (card_of("fixed"), card_of("fixed-old")) == (fixed_card, (None, None))
              assert root_marker() == want
    '';
    updates = ''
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

          # Starting one needs a fresh code too.
          fresh_code()
          post = f"curl -sf {auth} -H 'content-type: application/json'"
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
  };
in
{
  name = "incus-ui-${name}";

  nodes.machine =
    { lib, pkgs, ... }:
    let
      inherit (import ./admin.nix pkgs) python totpCode adminInit;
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
      # The same as two files, as image servers have them: the metadata, here
      # without properties, and the root file system.
      splitImage = pkgs.runCommand "split-image" { nativeBuildInputs = [ pkgs.squashfsTools ]; } ''
        mkdir $out
        tar -xzf ${tinyImage}
        cat > metadata.yaml <<EOF
        architecture: ${pkgs.stdenv.hostPlatform.parsed.cpu.name}
        creation_date: 2
        EOF
        tar --owner=0 --group=0 --numeric-owner --mtime=@1 \
          -czf $out/metadata.tar.gz metadata.yaml
        mksquashfs rootfs $out/rootfs.squashfs -all-root -noappend -quiet
      '';
      # An OCI image made of busybox alone: a web server whose page says which
      # build of the one tag it is.
      webImage =
        page:
        pkgs.dockerTools.buildImage {
          name = "web";
          tag = page;
          extraCommands = ''
            mkdir -p bin dev etc proc sys tmp www
            cp ${pkgs.pkgsStatic.busybox}/bin/busybox bin/busybox
            echo ${page} > www/index.html
          '';
          config.Entrypoint = [
            "/bin/busybox"
            "httpd"
            "-f"
            "-p"
            "80"
            "-h"
            "/www"
          ];
        };
      # A CA and a certificate for `localhost`, for the registry: the hub and
      # skopeo, which Incus pulls with, only take HTTPS.
      registryCert = pkgs.runCommand "registry-cert" { nativeBuildInputs = [ pkgs.openssl ]; } ''
        mkdir $out
        new="openssl req -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes"
        $new -x509 -days 36500 -subj /CN=test-ca -keyout ca.key -out $out/ca.crt
        $new -subj /CN=localhost -keyout $out/key.pem -out server.csr
        printf 'subjectAltName=DNS:localhost\nbasicConstraints=CA:FALSE\n' > extensions
        openssl x509 -req -days 36500 -in server.csr -CA $out/ca.crt -CAkey ca.key \
          -CAcreateserial -extfile extensions -out $out/cert.pem
      '';
    in
    {
      imports = [
        self.nixosModules.hub
        self.nixosModules.agent
      ];

      virtualisation.memorySize = 2048;
      # A graphics card with a name: QEMU's default one isn't in `pci.ids`.
      virtualisation.qemu.options = [ "-device virtio-gpu-pci" ];
      virtualisation.incus.enable = true;
      virtualisation.incus.preseed = {
        # For S3. The instance needs no network.
        networks = [
          {
            name = "incusbr0";
            type = "bridge";
            config = {
              "ipv4.address" = "192.0.2.1/24";
              "ipv4.nat" = "false";
              "ipv4.dhcp.ranges" = "192.0.2.10-192.0.2.20";
              "ipv6.address" = "none";
            };
          }
        ];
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

      # For the OCI container. It is at `localhost:5000`.
      services.dockerRegistry = {
        enable = true;
        extraConfig.http.tls = {
          certificate = "${registryCert}/cert.pem";
          key = "${registryCert}/key.pem";
        };
      };
      security.pki.certificateFiles = [ "${registryCert}/ca.crt" ];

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
      environment.etc."split-image".source = splitImage;
      environment.etc."web-one.tar.gz".source = webImage "one";
      environment.etc."web-two.tar.gz".source = webImage "two";

      environment.systemPackages = [
        adminInit
        totpCode
        pkgs.curl
        pkgs.git
        pkgs.jq
        pkgs.skopeo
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

    with subtest("the graphics card has a name"):
        cards = json.loads(machine.succeed("incus query /1.0/resources"))["gpu"]["cards"]
        assert "Virtio 1.0 GPU" in [c.get("product") for c in cards], cards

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

    # What follows needs a fresh code, of a step in which none was used yet.
    def fresh_code():
        code = machine.succeed(
            "sleep $((31 - $(date +%s) % 30)); totp-code /root/totp-secret"
        ).strip()
        machine.succeed(
            f"curl -sf {auth} -H 'content-type: application/json' "
            f"{api}/auth/reauth -d '{{\"totp\":\"{code}\"}}'"
        )

    # The status and the body of a request about the host.
    def request(method, path, body=None):
        data = ""
        if body:
            data = f"-H 'content-type: application/json' -d {shlex.quote(json.dumps(body))}"
        out = machine.succeed(
            f"curl -s -w '\\n%{{http_code}}' {auth} -X {method} {data} "
            f"{api}/hosts/{host['host_id']}{path}"
        )
        text, status = out.rsplit("\n", 1)
        return int(status), json.loads(text) if text else None

    # How a job ends.
    def job_end(job_id, timeout):
        jobs = []

        def is_done(_):
            jobs.append(json.loads(
                machine.succeed(f"curl -sf {api}/jobs/{job_id} {auth}")
            ))
            return jobs[-1]["state"] != "running"

        retry(is_done, timeout_seconds=timeout)
        return jobs[-1]

    # The end of the job that a request starts.
    def job(method, path, body=None, timeout=120):
        status, reply = request(method, path, body)
        assert status == 202, (status, reply)
        return job_end(reply["job_id"], timeout)

    def succeeds(method, path, body=None, timeout=120):
        ended = job(method, path, body, timeout)
        assert ended["state"] == "success", ended

    def s3_status():
        return request("GET", "/storage")[1]["s3"]

    # On any port: Incus's own one for S3 is 9000, not the hub's 8555.
    def incus_listeners():
        return machine.succeed("ss -Hltnp | grep incusd || true")

    def in_project(project, command):
        return machine.succeed(f"incus --project {project} {command}").strip()

    def names(project):
        return sorted(in_project(project, "list -c n -f csv").split())

    def features(project):
        config = json.loads(machine.succeed(f"incus query /1.0/projects/{project}"))["config"]
        return {key: value for key, value in config.items() if key.startswith("features.")}

    # A project with images and profiles of its own.
    def has_lab():
        if "lab" not in [p["name"] for p in request("GET", "/projects")[1]]:
            succeeds("POST", "/projects", {"name": "lab", "separate": True})

    def images():
        status, reply = request("GET", "/local-images")
        assert status == 200, (status, reply)
        return reply

    def named(alias):
        [image] = [i for i in images() if alias in i["aliases"]]
        return image

    # What Incus keeps of images, and of uploads it has not finished.
    def image_files():
        return machine.succeed("find /var/lib/incus/images | sort")

    def sha256(*paths):
        return machine.succeed(f"cat {' '.join(paths)} | sha256sum").split()[0]

    def publish(name, alias, snapshot=None):
        body = {"alias": alias, "description": f"from {name}"}
        if snapshot:
            body["snapshot"] = snapshot
        return "POST", f"/instances/{name}/publish", body

    def image_url(path):
        return shlex.quote(f"{api}/hosts/{host['host_id']}{path}")

    # The names of an image's files, by part.
    def files_of(fingerprint, query=""):
        status, reply = request("GET", f"/local-images/{fingerprint}/files{query}")
        assert status == 200, (status, reply)
        return {file["part"]: file["name"] for file in reply["files"]}

    def download(fingerprint, part, out, query=""):
        url = image_url(f"/local-images/{fingerprint}/files/{part}{query}")
        machine.succeed(f"curl -sf {auth} -o {out} {url}")

    # The status and the reply of an upload of `file`.
    def put_image(file, alias, query=""):
        url = image_url(f"/local-image-uploads/{alias}{query}")
        out = machine.succeed(
            f"curl -s -w '\\n%{{http_code}}' {auth} -H 'content-type: application/octet-stream' "
            f"-T {file} {url}"
        )
        text, status = out.rsplit("\n", 1)
        return int(status), json.loads(text)

    # The end of the job that an upload starts.
    def upload(file, alias, query=""):
        status, reply = put_image(file, alias, query)
        assert status == 202, (status, reply)
        return job_end(reply["job_id"], 300)

    def uploads(file, alias, query=""):
        ended = upload(file, alias, query)
        assert ended["state"] == "success", ended

    # A container of an image of the host, and what `command` says in it.
    def made_from(fingerprint, name, command):
        succeeds("POST", "/instances", {
            "kind": "image", "name": name, "type": "container", "alias": fingerprint,
            "local": True, "profile": "default",
        }, timeout=600)
        return machine.wait_until_succeeds(f"incus exec {name} -- {command}", timeout=120).strip()
  ''
  + lib.concatMapStrings (part: sections.${part}) parts
  + ''
    # Incus was never brought down by any of this.
    machine.fail("journalctl -u incus | grep -E '^.*(panic:|SIGSEGV)'")
    assert machine.succeed("systemctl show -p NRestarts --value incus").strip() == "0"
  '';
}
