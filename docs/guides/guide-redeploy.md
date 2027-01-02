---
id: guide-redeploy
type: guide
status: active
tags: [deploy, nix, updates, enrollment, backup, network]
updated: 2027-01-02
summary: Install HaruIncus again on every host, from nothing to a homelab that runs unattended, with a check after each step.
---

# Redeploy everything, for a homelab without anyone beside it

## Context
- The whole stack anew: the hub on one host that is always on, an agent on every host, HTTPS through a reverse proxy, the Android app.
- Needs HaruIncus 1.6.0 or later on `stable`. The options `backup`, `undoIfLost` and `undoAfterMinutes` don't exist before that, so an older one fails at evaluation.
- Examples: the hub is on `phone-1`, LAN `192.0.2.10`, NetBird `198.51.100.7` on `wt0`; the proxy's NetBird IP is `198.51.100.1`; the public name is `incus.example.com`. Put your own there.
- It went wrong later? [guide-recovery](guide-recovery.md).

## 0. Decide: keep the old data, or start empty
| | Keep | Start empty |
|---|---|---|
| Sign-in, history, API keys, settings | stay | new |
| Agents | stay enrolled | each one is enrolled again |
| When | the old hub works | it is broken, or someone may have had access |

Instances, volumes and images belong to Incus. Neither way touches them.

To keep the data, copy it on the old hub's host, as root:
```sh
systemctl stop incus-ui
(umask 077; tar -C /var/lib -czf /root/incus-ui-old.tar.gz incus-ui)
```
Also copy the agent's `/var/lib/incus-ui-agent` of any host whose disk you erase. Both hold keys: move them over SSH, store them like a password.

## 1. Before the first deploy
- [ ] A shell on every host that doesn't go through HaruIncus: SSH, and for the hub's host also a screen or serial console.
- [ ] Each host starts by itself after a power cut (on a PC: "Restore on AC power loss" in the firmware).
- [ ] Fixed LAN addresses for the hub's host (a DHCP reservation). The agents remember them.
- [ ] NetBird: the hub's host is joined, and its **login expiration is off** (Peers → the host). Else the hub drops off the network one day, for no visible reason.
- [ ] The clocks are right (`timedatectl`): the sign-in codes depend on them.
- [ ] `virtualisation.incus.enable = true;` and a working `incus list` on every host.
- [ ] The GitHub account has two-factor sign-in. What `stable` points at runs as root on every host.

## 2. The flake of each host
In `/etc/nixos/flake.nix`. It stays on the host, as the app updates it there.
```nix
inputs.incus-ui.url = "github:Beammzz/haru-incus/stable";
# nixosConfigurations.<hostname> = nixpkgs.lib.nixosSystem {
#   modules = [ incus-ui.nixosModules.hub incus-ui.nixosModules.agent ./configuration.nix ]; };
```
- `stable` is downloaded, not compiled, so it is fine on a phone. Don't let `incus-ui` follow your own `nixpkgs`; it isn't needed.
- The name `nixosConfigurations.<hostname>` has to be `networking.hostName`, or set `update.target`.

### Every host: the agent
```nix
services.incus-ui-agent = {
  enable = true;
  update.enable = true;          # updates and rollbacks from the app
  # update.undoIfLost = true;    # default: a system that can't reach the hub within 10 min is undone
  # update.cleanup.keep = 5;     # default: once a week, older generations and unused store paths go
  # update.allowReboot = false;  # where a reboot needs hands, such as flashing a boot image
};
```

### The hub's host: the hub too
```nix
services.incus-ui-hub = {
  enable = true;
  settings = {
    bind = "198.51.100.7:8484";
    agent_urls = [ "https://192.0.2.10:8485" "https://198.51.100.7:8485" ];   # LAN first
    public_origin = "https://incus.example.com";
    trusted_proxies = [ "198.51.100.1" ];
  };
  openFirewallOn = [ "wt0" ];
  openAgentFirewallOn = [ "enp1s0" "wt0" ];
  # backup.enable = true;        # default: daily into /var/lib/incus-ui-backup, the newest 14
};
```
- `trusted_proxies` matters: without it, one person who guesses passwords locks out everyone behind the proxy.
- Never open `bind` on the LAN or the internet: without the proxy it is plain HTTP.

### Every host: made for running alone
```nix
services.journald.settings.Journal.SystemMaxUse = "1G";
# On a PC. Restarts a machine whose kernel is stuck.
boot.kernel.sysctl."kernel.panic" = 10;
systemd.settings.Manager.RuntimeWatchdogSec = "60s";
boot.loader.systemd-boot.configurationLimit = 20;   # with systemd-boot
```
- Old generations and unused files of the Nix store go once a week by themselves (`services.incus-ui-agent.update.cleanup`). With a `nix.gc.automatic` of your own, only that one runs. A host without `update.enable` needs it: `nix.gc = { automatic = true; dates = "weekly"; options = "--delete-older-than 30d"; };`
- Don't turn on `system.autoUpgrade` beside this. It knows nothing of the other hosts, doesn't undo a bad system, and the two would change `flake.lock` against each other.
- The instances that should come back after a power cut need `boot.autostart` (in the app: Config → Settings).

## 3. Deploy the hub's host
1. To keep the old data, first put it back: `tar -C /var/lib -xzf incus-ui-old.tar.gz`
2. Over SSH, in `tmux`: `sudo nixos-rebuild switch --flake /etc/nixos`
3. Kept the data? `sudo chown -R incus-ui: /var/lib/incus-ui && sudo systemctl restart incus-ui`. Otherwise make the user, and scan the code with an authenticator app:
   ```sh
   sudo -u incus-ui incus-ui admin init --config /etc/incus-ui/config.toml
   ```
   Keep the TOTP secret in a password manager too: a lost phone then costs nothing.
4. Check: `curl -i http://198.51.100.7:8484/healthz` says `200` and `ok`.

## 4. The reverse proxy
NetBird Reverse Proxy, or any that passes WebSockets ([reference-proxy](../reference/reference-proxy.md)):
- `https://incus.example.com` → `http://198.51.100.7:8484`. Pass Host Header **on**, Rewrite Redirects off, no sign-in of its own (the Android app and RDP can't pass one).
- In the NetBird policies, let the proxy reach the hub on TCP 8484, and remote agents on TCP 8485. Nobody else needs either.
- Check: sign in at `https://incus.example.com` from a phone without Wi-Fi.

## 5. Enroll the hosts
Starting empty, one host after the other, the hub's own first. In the app: Hosts → Add host, copy the token. On the host:
```sh
sudo incus-ui-agent enroll - --state-dir /var/lib/incus-ui-agent   # paste, Enter, Ctrl-D
sudo systemctl start incus-ui-agent
```
- "already holds an enrollment": it is from the old hub. Add `--force`.
- Kept the data: nothing to do, they connect by themselves. A host whose disk was erased needs its `/var/lib/incus-ui-agent` back first, or is enrolled again.
- Check: the host is online, its instances are listed, and Hosts → the host → Shell opens.

## 6. Backups that survive the host
The daily copies are on the hub's own disk. Send them to another machine, encrypted:
```nix
services.restic.backups.incus-ui = {
  initialize = true;
  paths = [ "/var/lib/incus-ui-backup" ];
  repository = "sftp:backup@192.0.2.20:/backups/incus-ui";
  passwordFile = "/root/restic-password";   # keep a copy elsewhere: without it the backup is worthless
  timerConfig = { OnCalendar = "04:10"; Persistent = true; };
  pruneOpts = [ "--keep-daily 14" "--keep-monthly 6" ];
};
```
- Root of the hub's host needs an SSH key that the other machine takes, and that machine's host key in `known_hosts`.
- It backs up HaruIncus, **not your instances**. For those: automatic snapshots (the instance → Snapshots), and exports or a copy to another host for what you can't lose.
- Check now, not after the fire:
  ```sh
  sudo systemctl start incus-ui-backup && sudo ls /var/lib/incus-ui-backup
  sudo systemctl start restic-backups-incus-ui && systemctl status restic-backups-incus-ui
  ```

## 7. Watch it from outside
<a id="watch-it-from-outside"></a>
- A monitor that isn't on the hub's host asks for `https://incus.example.com/healthz` every minute. Anything but `200` for 5 min is an alarm.
- With Prometheus ([guide-prometheus](guide-prometheus.md)), alert on `incusui_host_up == 0` for 5 min, on disks above 90 %, and on the battery of a phone below 50 %: its charger has failed. Full disks are what most often stops a host that nobody looks at.

## 8. The Android app
- Install `incus-ui-android-arm64.apk` from the [newest release](https://github.com/Beammzz/haru-incus/releases), enter `https://incus.example.com` and sign in.
- It installs over the earlier app, which keeps its place and its sign-in; only the name and the icon change.

## 9. Prove it, while you are still at home
- [ ] Reboot each host: it is online again by itself, and so are its instances.
- [ ] Pull the power of the hub's host for a minute. The same.
- [ ] `sudo systemctl kill -s STOP incus-ui` on the hub's host: systemd starts it again within about 2 min.
- [ ] Hosts → a host → Updates: the preview works. Run one update, then Roll back, then go forward again.
- [ ] Take a backup back, as in [guide-recovery](guide-recovery.md#the-hubs-database-is-lost-or-broken).
- [ ] Sign in with the second copy of the TOTP secret.

## Afterwards
- Updates → Update all, when you have half an hour and could reach a host's console. It goes one host at a time and stops at the first that fails. What a host does when its update goes wrong: [spec-updates](../specs/spec-updates.md#a-host-that-loses-the-hub).
- Reboot after a new kernel while someone is near. No software undoes a kernel that doesn't boot; the boot menu has the generations before.
- Once all is well for some days, delete `/root/incus-ui-old.tar.gz`.

## See also
- [guide-recovery](guide-recovery.md), [guide-dev-setup](guide-dev-setup.md) (every option, building it yourself), [spec-backend](../specs/spec-backend.md), [spec-agent](../specs/spec-agent.md)
