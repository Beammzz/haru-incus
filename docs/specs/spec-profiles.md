---
id: spec-profiles
type: spec
status: active
tags: [backend, frontend, incus-api, auth]
updated: 2026-12-27
summary: List, create, edit, copy, rename and delete the profiles of every host, with the instance editor.
---

# Profiles

## Context
- A profile can only be picked while creating an instance. The whole section of `incus-ui-canonical` is missing.
- [spec-v1-overview](spec-v1-overview.md) left managing profiles out. Harumi put it back on 2026-12-27.
- Facts about Incus here were read in its 7.0.2 source. The VM test (`nix/tests/modules.nix`) tries these on a real
  one: a profile's users in a project that shares it, a save that reaches them, `If-Match` on a save, and a delete.

## Goals
- See, create, edit, copy, rename and delete profiles of every host, and of projects with profiles of their own.

## Non-goals
- Giving a profile to many instances at once. Copying a profile to another host.
- API keys: every new endpoint refuses them.
- Which profiles one instance uses: that is in [spec-instance-editing](spec-instance-editing.md), under General.

## Anti-goals (fail even if it works)
- Instances change without Harumi having seen which.
- A save drops what the form doesn't show, or overwrites a change made in between.

## Approaches
- **A. The editor of [spec-instance-editing](spec-instance-editing.md), pointed at a profile (builder's call).** Forms and YAML, the same rules.
- B. A YAML editor for profiles only: less code, but two ways of editing the same things.

## What Harumi sees
- Wide: "Profiles" in the sidebar under Networks, over all hosts with a host filter. Phone: a row on a host's Overview.
- List: name, host, project (once one isn't in `default`), description, devices, used by. An offline host is named as not shown.
- A profile's page: what uses it, then the editor's sections and "Edit as YAML". General has only the description.
  Resources takes the memory and CPU limit as Incus writes them (`2GiB`, `0-3`). Volumes and the root disk are changed in the YAML.
  Settings for containers and for VMs are both shown, as a profile can serve either.
- New: host, project (only those with profiles of their own), name, description, then the same editor.
  Copy and Rename are in the page's menu, with Delete. A copy is on the same host and project.
- How the app does it: [spec-frontend](spec-frontend.md#profiles).

## Rules
- A save changes every instance that uses the profile, at once. Before it, the app lists them and asks.
  The save says which list was seen. If other instances use the profile by then, nothing is written: the app keeps what was
  typed, and the next save lists them and asks again.
- Incus saves the profile even when some instances can't take the change. The message names them and says that it was saved.
- Incus updates the instances one by one, and the agent gives it 30 s. A save that takes longer is told as one that may have
  been saved, with instances that may not have the change yet.
- Incus refuses to change or remove the pool of a root disk that instances rely on.
- Delete only when nothing uses it, and type the name. `default` can't be deleted or renamed.
- Fresh code for anything that reaches the host, by the rule of [spec-instance-editing](spec-instance-editing.md#access-to-the-host).
- Renaming or deleting a profile that sets anything (config or devices) asks for a fresh code; an empty one needs none.
  Incus looks a profile's name up only after a create or an update has been checked, so another profile must not get it unnoticed.
- Saves are jobs sent with the version read, which the hub compares with what it reads itself, as for an instance
  ([spec-instance-editing](spec-instance-editing.md#rules)).
- A save is refused if Incus can't show what an instance that has the profile gets from it, as it can't be checked.
  A profile save and a save, restore or move of an instance on the same host take turns. A save that would wait more than
  10 s is refused with nothing applied; try again.
- Lifecycle events `profile-*` make the app read the list again.

## Order of work
After instance editing. One plan.

## Tests that matter
- The list of users is right for instances in other projects that share the profile.
- A partly failed save says which failed and that the profile is saved.
- An instance that got the profile after the list was shown refuses the save.
- A fresh code for a profile that reaches the host; keys get `403`.

## Left to the builder
- Endpoints, widgets, wording.

## See also
- [plan-profiles](../plans/plan-profiles.md), [spec-projects](spec-projects.md), [spec-backend](spec-backend.md)
