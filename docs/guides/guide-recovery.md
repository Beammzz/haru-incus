---
id: guide-recovery
type: guide
status: active
tags: [deploy, backup, updates, enrollment, auth]
updated: 2027-01-02
summary: What to do when the hub, a host, an update or the sign-in of HaruIncus is lost, and what mends itself.
---

# When something is broken

## Context
- HaruIncus only steers. While it is down, Incus and every instance go on running, and `incus` on each host works as ever.
- All commands run on the host in question, over SSH or at its console.

## What mends itself
| What | How | After about |
|---|---|---|
| Hub or agent crashes | systemd starts it again | 5 s |
| Hub hangs, or its database doesn't answer | watchdog | 2 min |
| Agent hangs | watchdog | 8 min |
| The network is gone | the agent tries again, for ever | when it is back |
| An update or rollback after which the host can't reach the hub | goes back to the system before | 10 min |
| NetBird comes up late | the hub waits for its address, then tries again | when it is up |

## Look first
```sh
systemctl status incus-ui incus-ui-agent
journalctl -u incus-ui -u incus-ui-agent -n 100 --no-pager
df -h /
```
- `HTTP 503` at `/healthz`: the database. Mostly a full disk: `sudo nix-collect-garbage --delete-older-than 14d`. On another host, or before it is full: Updates → Cleanup in the app.
- The page doesn't open, but `/healthz` at the hub's NetBird address says `ok`: the proxy or the NetBird policy.
- All hosts are offline, the page works: port 8485 (`openAgentFirewallOn`), or the hub's address has changed.

## The hub's database is lost or broken
<a id="the-hubs-database-is-lost-or-broken"></a>
As root. Each directory in `/var/lib/incus-ui-backup` is a whole backup; its name is the time in UTC.
```sh
ls /var/lib/incus-ui-backup
from=/var/lib/incus-ui-backup/incus-ui-20270101T034000Z   # the one you want
systemctl stop incus-ui
mv /var/lib/incus-ui /var/lib/incus-ui.broken
install -d -o incus-ui -g incus-ui -m 0700 /var/lib/incus-ui
install -o incus-ui -g incus-ui -m 0600 "$from"/* /var/lib/incus-ui/
systemctl start incus-ui
```
- Sign-in and agents work as before: the backup has the hub's identity. Changes since then (API keys, hosts) are missing. A host that was added since is enrolled again.
- Whoever was signed in at that time is again, also if you signed them out since: `admin sign-out-all`, below.
- Then delete `/var/lib/incus-ui.broken`. It has the keys.

## The hub's host is gone
1. Get the newest backup from the other machine: `restic -r sftp:backup@192.0.2.20:/backups/incus-ui restore latest --target /root/restored`
2. Give another host the hub's part of the flake ([guide-redeploy](guide-redeploy.md#the-hubs-host-the-hub-too)), and the **LAN address of the old one** if you can.
3. `nixos-rebuild switch`, then restore as above, from `/root/restored/var/lib/incus-ui-backup/`.
4. Point the proxy, `bind` and `agent_urls` to its NetBird address.
5. Agents that know none of its addresses: correct `hub_urls` in `/var/lib/incus-ui-agent/hub.toml` on each host, then `systemctl restart incus-ui-agent`. The fingerprint in that file stays.

No backup at all: start empty ([guide-redeploy](guide-redeploy.md#5-enroll-the-hosts)). Only the history and the settings are lost.

## A host stays offline after an update
- Wait 10 min first: it may be on its way back. The app then says so in the run.
- Else, at its console as root: `nixos-rebuild switch --rollback`. If it doesn't boot, take the generation before in the boot menu, then the same.
- Afterwards, put `flake.lock` back too, or the next update builds the same again. With a git repository: `git checkout flake.lock`.

## The sign-in is lost, or someone else has it
```sh
# a new password and code, and everyone is signed out
sudo -u incus-ui incus-ui admin reset-login --config /etc/incus-ui/config.toml
# only sign everyone out, for example after losing a phone
sudo -u incus-ui incus-ui admin sign-out-all --config /etc/incus-ui/config.toml
```
- Both also turn off every API key and the Prometheus export, and delete all saved `.rdp` files, as those work without a sign-in. Turn on again what you need.
- `429`: too many tries. Wait 15 min, or `systemctl restart incus-ui`.
- Codes are never right: the clock. `timedatectl` on the hub's host and on the phone.

## The hub's key may have been stolen
Whoever has `hub.key` can pass for the hub, and the hub is root on every host. Start empty: stop the hub, move `/var/lib/incus-ui` away, start it, `admin init`, and enroll every host again with `--force`. Delete the old backups.

## See also
- [guide-redeploy](guide-redeploy.md), [guide-dev-setup](guide-dev-setup.md), [spec-updates](../specs/spec-updates.md)
