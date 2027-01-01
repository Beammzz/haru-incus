---
id: spec-projects
type: spec
status: active
tags: [backend, frontend, agent, incus-api, oci, storage]
updated: 2027-01-01
summary: Incus projects: instances of every project in the app, a Projects page, moving, and limits per project and instance.
---

# Projects

## Context
- Harumi wants to group instances and to cap a group: "Arr + Jellyfin should not use more than 3 GB".
- Until now the hub knew only the project `default`; what is in another was invisible.
- Facts about Incus here were read in its 7.0.2 source, not tried on a host.

## Goals
- See and use the instances of every project. Create, edit and delete projects. Move an instance into one.
- Cap the memory, CPU and disk of a project, and change memory and CPU of an instance that exists.

## Non-goals
- Security restrictions (`restricted.*`), renaming a project, projects of networks, moving between hosts.
- A shared pool of memory: Incus has none (see Limits).

## Anti-goals (fail even if it works)
- An action hits the instance of the same name in another project.
- An existing API key sees or does more than before.
- An OCI update fails, or loses a limit, because of a project's cap.

## Approaches
- **A. The project is a part of an instance's identity; Incus's own project limits (chosen by Harumi, 2026-12-26).** `?project=` on the endpoints of today; without it `default`, so old links and apps go on. Lists and events have the others only with `all_projects=true`: an older app would act on the namesake in `default`.
- B. Groups that only the hub knows (labels): less to build, but nothing would enforce a cap, and Incus wouldn't show them.
- C. The project in the URL's path: every endpoint twice, or old apps break.

## Identity
- Host + project + name. Two projects of a host can each have a `web`. In JSON `project` is on instances, usage, jobs, tasks and events; an app reads a missing one as `default`.
- `?project=` on every endpoint of an instance, on create and options. A name with `/` or control characters, empty or over 63 characters is `400`; Incus says whether it exists.
- Locks, metrics and the Prometheus label `project` keep them apart too. The label is only on instances outside of `default`, so that the series of today go on.
- **API keys see and use only `default`:** any other `?project=` is `403 key_forbidden`, for every key and endpoint; lists and events leave the others out.
- **Agent:** shells, screen and files get the project from the hub. An older agent would ignore it and open the instance of `default`, so an agent says `projects: true` in its hello, and without it everything on an instance outside of `default` is `409`, "update HaruIncus on this host first".

## Projects
- **New:** name (letters, digits, `.` and `-`, a letter or digit at both ends, at most 40), description, "Keep separate".
  - Shared (default): profiles, images, volumes and buckets are those of `default`.
  - Separate: its own, and the `default` profile is copied in once, as an empty one has neither a disk nor a network. Volumes of `default` can't be used there.
  - Networks are always those of `default`.
- **Delete:** only when nothing is in it, never `default`; asks to type the name. Images that Incus only cached don't count and are deleted first.
- **Move** an instance: it must be stopped. Its kept version (`-old`) goes with it, and the profile names must exist in the target. Incus refuses a volume that the target doesn't have; the message names the version that uses it.
  An unfinished update has to be rolled back first. An instance or kept version of that name in the target refuses the move. Its saved `.rdp` files stop working ([spec-rdp-gateway](spec-rdp-gateway.md)).
  The same names can stand for other profiles and networks there: a move that gives the instance or its kept version more
  access to the host asks for a fresh code ([spec-instance-editing](spec-instance-editing.md#access-to-the-host)).

## Limits
- Of a project: memory, CPU count, disk; each optional. **Incus adds up the limits given to the instances, not what they use.** So it's a fixed split: what one doesn't use, another can't borrow. The page shows how much is given out.
- Incus refuses a cap while an instance in it has no limit of its own or from a profile, as a plain number. The form lists each instance with its values, and saves all of it as one job.
  Order: the instances' limits that go down or are new, the cap, then those that go up. So no step is over the cap.
- A disk cap needs a size on every root disk and counts the project's own volumes; shared volumes belong to `default` and don't count. A VM's disk only grows, and Incus adds 500 MiB for its state (`size.state`).
- An instance outside of a capped project may have no limit. Stopped instances count.
- **OCI update in a project with a memory or CPU cap:** old and new exist together, and the kept one stays. A version that isn't in use is parked: `limits.memory` `1` (a byte), `limits.cpu` `1`, and its own values in `user.incusui.limits`. It is stopped, so nothing runs with them.
  - Update: the new version is made parked, the current one is parked once it has stopped, then the new one gets its limits.
  - Rollback gives the version coming back the limits that the container has now, so a split changed meanwhile still fits. A repair of a cut-short swap uses the saved ones.
  - Incus takes no memory limit of 0, so the hub sets a memory cap 64 KiB higher than asked: else a cap that is given out in full has no room for a parked version. It is never shown.
  - Without a cap nothing is parked; a version parked earlier gets its own values back.
  - Incus has no CPU limit under 1, so a kept version costs one CPU of a CPU cap, and during an update one more. It costs its disk in full.
- Setting a cap parks the kept versions in the project first. They aren't in the form. A kept version that runs refuses a memory or CPU cap: parked, it would die of its byte of memory.
- Incus replaces the config of a project as a whole, also with `PATCH` (7.0.2). So the hub sends back all of it with the caps changed, by its `ETag`: without its `features.*` Incus refuses it, or an empty separate project turns into a shared one.
- A cap set by hand in finer units than the form shows (`4GB`) stays as it is until it is changed.

## Storage
- Volumes, ISOs and buckets of a separate project are listed with it. "Used by" names the project of an instance outside of `default`.
- New volumes, ISOs and buckets are made in `default`. Those of a separate project can be changed and deleted. A bucket's name is free on the whole host or not at all.

## App
- **Instances:** a project filter and a label on those outside of `default`, both only once a second project exists. The label is on the instance's page, in the sidebar's pins, Dashboard and Tasks too.
- **Create:** the project after the host, starting at `default`; the choices below are those of that project. The OCI form gets memory and CPUs.
- **Projects** in the sidebar and as a row on a host's Overview: name, host, description, instances, given-out bars. New, Edit, Limits, Delete.
- **Instance → Overview:** "Limits" (memory, CPUs) and "Move to project".
- An older hub has no projects: the page says to update it.

## Decisions
- 2026-12-26, Harumi: organise and limit; the design with the fixed split is approved. No pull request, release or test on the real hosts until told.
- 2026-12-26: a new cap or limit isn't undone when a later step of the same save fails; the message says what was changed.
- 2026-12-26: not asked, the builder's calls: names of new projects at most 40 characters; new volumes only in `default`; the order of saving limits.

## Open
- Not tried on the real hosts: moving, parking and the limits. The VM test does them on a real Incus, with containers.

## See also
- [plan-projects](../plans/plan-projects.md), [spec-backend](spec-backend.md), [spec-agent](spec-agent.md), [spec-storage-networks](spec-storage-networks.md), [decision-oci-update-swap](../decisions/decision-oci-update-swap.md)
