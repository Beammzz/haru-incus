---
id: guide-prometheus
type: guide
status: active
tags: [backend, deploy]
updated: 2027-01-01
summary: How to let Prometheus read the use of every host and instance from the hub, and what each metric means.
---

# Metrics for Prometheus

## Context
The Dashboard keeps its own history and needs none of this. Prometheus is for longer history, single instances and alerts.

## Set up
- In the app: Settings → Metrics → turn on "Prometheus export" (asks for a fresh code). The token shows once: copy it.
- "Copy scrape config" gives this, with your hub's address:
  ```yaml
  scrape_configs:
    - job_name: incus-ui
      scheme: https
      static_configs:
        - targets: ["incus.example.com"]
      authorization:
        credentials: "PUT THE TOKEN HERE"
  ```
- Better than the token in that file: put it in one that only Prometheus can read, and use `credentials_file` instead of `credentials`.
- Agents push every 15 s and the hub reads instances every 30 s: a shorter `scrape_interval` gains nothing.
- Check: `curl -H "Authorization: Bearer $TOKEN" https://incus.example.com/metrics`.

## Metrics
| Name | Labels | Is |
|---|---|---|
| `incusui_host_up` | `host` | 1 while its agent is connected |
| `incusui_host_cpu_ratio` | `host` | 0 to 1 of all cores, over the last 15 s |
| `incusui_host_memory_bytes`, `…_memory_total_bytes` | `host` | used, and all |
| `incusui_host_disk_bytes`, `…_disk_total_bytes` | `host` | used, and all |
| `incusui_host_battery_ratio` | `host` | charge, 0 to 1; only of a host that has a battery |
| `incusui_host_network_receive_bytes_total`, `…_transmit_bytes_total` | `host` | since boot, hardware interfaces only |
| `incusui_instance_cpu_seconds_total` | `host`, `instance` | since it started |
| `incusui_instance_memory_bytes` | `host`, `instance` | used |
| `incusui_instance_network_receive_bytes_total`, `…_transmit_bytes_total` | `host`, `instance` | since it started, its Incus NICs |

- An instance outside of the Incus project `default` also has the label `project`.
- An offline host has only `incusui_host_up 0`; its other numbers and its instances are missing, not old.
- Queries: `rate(incusui_instance_cpu_seconds_total[5m])` is cores in use; `incusui_host_memory_bytes / incusui_host_memory_total_bytes` the part of memory.
- Alert for a host that is gone: `incusui_host_up == 0`, with `for: 5m`. For a phone whose charger has failed: `incusui_host_battery_ratio < 0.5`. For a disk that fills up: `incusui_host_disk_bytes / incusui_host_disk_total_bytes > 0.9`.

## If it doesn't work
- `404`: the export is off. `incus-ui admin sign-out-all` and `admin reset-login` turn it off too.
- `401`: wrong token. "New token" makes another, and the one before stops at once.
- No `…_network_…` of a host: its agent is older than the hub.

## Who can read it
- Whoever has the token sees the names and use of every host and instance, and can do nothing else with it.
- `/metrics` is on the hub's own port. If the hub can be reached from the internet, so can this, with the token.

## See also
- [spec-redesign-metrics](../specs/spec-redesign-metrics.md), [spec-backend](../specs/spec-backend.md)
