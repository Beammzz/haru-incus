---
id: spec-redesign-metrics
type: spec
status: active
tags: [frontend, backend, agent, ui, api]
updated: 2026-12-31
summary: Redesign, part 3: usage history in the hub, the Dashboard, and an export for Prometheus.
---

# Redesign, part 3: metrics and Dashboard

## Context
- Last part of [spec-redesign](spec-redesign.md). Approved by Harumi on 2026-12-25.
- Today every number is only "now": nobody can see what a host did last night, and what needs attention is spread over three pages.
- It has failed if a graph fills a gap with made-up or old numbers, if it needs Prometheus to work, or if it wears out the phone that runs the hub.

## Decisions
- 2026-12-23, Harumi: the hub keeps the history itself, and passes the data on to Prometheus.
- 2026-12-25, Harumi: Dashboard is the fifth destination, in the centre.
- The rest was proposed from the mockup, and approved with it. Where it differs, it says so.

## Not goals
- Alerts and notifications. History of single instances, of disks and of temperatures in the app: Prometheus gets the numbers for the first two.
- Graphs on the pages of hosts and instances. Pushing to Prometheus (`remote_write`).

## Approaches
Where the history is kept:
- **A. In the hub's SQLite, written once a minute (proposed).** Nothing new to run or back up; graphs work alone. A crash loses up to a minute.
- B. Prometheus only, asked by the hub. Its history is longer, but no graph without it, against the decision.
- C. In memory only. No writes at all, but every update of the hub empties the graphs.

How Prometheus signs in:
- **A. A token of its own, that opens only `/metrics` (proposed, as in the mockup).**
- B. An API key. Already there, but every key ends after 90 days at most, and Prometheus would then stop without a word.

## What is measured
| What | From | How often |
|---|---|---|
| Host CPU, memory | `host.stats`, as today | 15 s |
| Host network, in and out | New in `host.stats`: `net_rx`, `net_tx`, bytes since boot | 15 s |
| Host battery (`1.4.2`/`1.4.3`) | `host.stats`: `battery_percent` (0–100, stored as 0–1 ratio) and `battery_status` from `/sys/class/power_supply` (system battery only) | 15 s |
| Instance CPU, memory, network | The list the hub reads already, with its state | 30 s |

- **Host network** adds up the interfaces that are real hardware (`/sys/class/net/*/device`). Bridges, `veth*` and VPNs would count the same bytes twice.
- Agents need an update for it; until then the graph says "Update the agent to see this". CPU and memory work without.
- **Instances cost nothing more:** no new request to Incus, and no change in the agent. The CPU share comes from two readings at least 10 s apart, and means the same as on the instance's page: a part of what it may use.
- A rate needs two readings. After a restart, when a counter starts again, there is a gap, never a negative or huge value.

## History
- Migrations `0007_metrics.sql` and `0009_battery.sql`, both tables per host and gone with it:
  - `host_samples`: every push (CPU, memory, battery, bytes a second in and out), 24 hours.
  - `host_samples_5m`: average and highest per 5 minutes (including `battery`, `battery_n`, `battery_max`), for as long as chosen: 7, 30 (default) or 90 days.
- For three hosts that is about 17,000 rows and at most 78,000: some MB.
- The hub collects in memory and writes all hosts at once, every minute and when it stops. The phone's flash gets 1,440 small writes a day instead of 17,000.
- What is older is deleted once an hour. A shorter time to keep deletes the rest right away, so the app asks first.
- No row while a host is offline. A period without any row is a gap in the graph.

## API
- `GET /api/v1/metrics/hosts?range=live|1h|24h|7d|30d|90d` → `{from, step, hosts: [{host_id, cpu, cpu_max, memory, memory_max, battery, battery_max, net_rx, net_tx, net_max}]}`: lists of equal length, null for a gap. A longer range than is kept: `400`.

  | Range | Step | Points |
  |---|---|---|
  | live (5 min) | 15 s | 20 |
  | 1h | 1 min | 60 |
  | 24h | 15 min | 96 |
  | 7d | 2 h | 84 |
  | 30d | 8 h | 90 |
  | 90d | 1 day | 90 |

- `GET /api/v1/metrics/instances` → `[{host_id, name, cpu, memory_used, memory_total}]`, running ones on online hosts. Not in `GET /instances`: every reading would then send an event for every instance.
- API keys may read both, with `hosts` and `instances` read, and only for their hosts.
- `GET`, `PATCH /api/v1/settings/metrics` `{keep_days, prometheus}` and `POST /api/v1/settings/metrics/token`: people only. Turning the export on and a new token need a fresh code; turning it off doesn't.

## Prometheus
- `GET /metrics` on the hub's port, in the text format, with `Authorization: Bearer ium_…`. Off by default, and then `404`. A wrong token: `401`. It isn't counted by the login limiter: a Prometheus with an old token would lock people out, and 32 random bytes can't be guessed.
- The token has 32 random bytes, is stored as a SHA-256, is shown once, and opens nothing else. `sign-out-all` and `reset-login` turn the export off, as they do with API keys.
- `incusui_host_up`, `…_host_cpu_ratio`, `…_host_memory_bytes`, `…_host_memory_total_bytes`, `…_host_disk_bytes`, `…_host_disk_total_bytes`, `…_host_network_receive_bytes_total`, `…_host_network_transmit_bytes_total`; label `host`.
- `incusui_instance_cpu_seconds_total`, `…_instance_memory_bytes`, `…_instance_network_receive_bytes_total`, `…_instance_network_transmit_bytes_total` (its Incus NICs); labels `host`, `instance`.
- An offline host has only `incusui_host_up 0`: no old value is sent again. The same goes for the instances on it.
- It shows names of hosts and instances to whoever has the token. If the hub can be reached from the internet, so can `/metrics`.

## Dashboard
    Dashboard
    +- Needs attention --------------------------------------------+
    | △ broken  Error     : nas  Offline, last seen 2 h ago        |
    | ↑ Updates 1 host    ! phone-1  Memory 91%                    |
    +--------------------------------------------------------------+
    [Live|1 h|24 h|7 d|30 d] [All hosts v] [Table]
    +- CPU --------------+ +- Memory -----------+
    | homelab        23% | | homelab        62% |
    |  ▁▂▁▃▂▅▂▁▂▂▁▁      | |  ▅▅▅▅▅▆▆▆▆▅▅▅     |
    | phone-1        58% | | phone-1        91% |
    |  ▃▄▃▅▄▃▄▅▆▄▄▅      | |  ▇▇▇▇▇▇▇▇▇▇▇▇     |
    | 14:00         Now  | | 14:00         Now  |
    +--------------------+ +--------------------+
    +- Network ----------+ +- Battery ----------+  (Battery shown when any host reports a battery)
    | …                  | | phone-1  82% Chrg  |
    +--------------------+ +--------------------+
    +- Top instances ----+
    | web  34%  ▇▇▇      |
    +--------------------+

- Sidebar: under Hosts. Phone: in the centre of the bottom bar, everything in one column. The app still opens on Instances.
- **Needs attention:** instances with an error, offline hosts, failed updates, memory or disk from 85%, a needed reboot, updates. The all-clear shows only when hosts, instances and updates were all read. CPU only after 5 minutes at 85% or more, so that a peak doesn't flicker there. Each opens its page. Else "Nothing needs attention".
- **Graphs:** one small graph per host in each box (the Battery box includes only hosts with battery data and shows live `battery_status` such as `Charging` / `Discharging`), all with the same scale: 0 to 100%, or a round number above the highest network value. The line is the average; from 24 h on, a pale area reaches up to the highest value, as an average of two hours hides every peak.
- Pointing, dragging or the arrow keys show the values at one time in all graphs at once. "Table" shows now, average and highest per host instead, also for screen readers.
- With more than four hosts, the four busiest show, by name, and "Show all n hosts".
- **Live** is the last 5 minutes and is read again every 15 s, while the page is seen. It is full at once, unlike in the mockup, as the hub has these minutes; a point every 15 s instead of 5 s, as agents send no more often.
- Other ranges are read again every step, at most once a minute, and only while the page is seen. Top instances: every 30 s, the six highest by CPU or memory.
- An offline host's graph ends where it went offline. Its value says "Offline". After a failed read the values of now are "—", with the reason.
- The range, the host and Graphs or Table stay while the app is open.
- The graphs are drawn by the app itself (`CustomPainter`), without a new package.

## Settings → Metrics
- "Keep history": 7, 30 or 90 days. The ranges 30 d and 90 d are only offered when that much is kept; the mockup had no way to see more than 7 days.
- "Prometheus export": on or off; when it was last read; "Copy scrape config" (with a place for the token); "New token", which ends the old one.

## Tests
- Agent: hardware interfaces only, none at all, counters.
- Hub: averages, highest values and gaps in each range; the edge between both tables; a counter that starts again; writing on stop; deleting old rows, a shorter time, a removed host; rates of instances after a restart and with quick reads.
- Hub, export: off, wrong token, new token, an offline host, names with quotes; the token opens nothing else, and no session or key opens `/metrics`. Rights of keys for both new lists.
- App: each range, gaps, one and five hosts, offline, an old agent, nothing to show; what needs attention and where it leads; keys and Table; both lists at each width, light and dark.

## Build order
1. Agent: network. Hub: samples, history, `GET /metrics/hosts`. 2. Instances. 3. Export and settings. 4. App: Dashboard. 5. App: Settings. 6. Docs, with a guide for Prometheus.

## Left to the builder
- Names of types and widgets, how samples wait in memory, the exact text of help lines.

## See also
- [spec-redesign-data](spec-redesign-data.md), [spec-agent](spec-agent.md), [spec-backend](spec-backend.md), [spec-api-keys](spec-api-keys.md), [guide-prometheus](../guides/guide-prometheus.md), [reference-proxy](../reference/reference-proxy.md)
