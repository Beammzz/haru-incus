---
id: decision-typed-backend-api
type: decision
status: active
tags: [backend, architecture, incus-api]
updated: 2026-12-20
summary: Backend exposes its own typed API instead of passing Incus API calls straight through.
---

# Typed backend API over pass-through

## Context
The backend sits between the app and every Incus host. It could forward raw Incus calls or offer its own API.

## Options
- **A. Pass-through:** forward `/hosts/{h}/1.0/...` and add a few combined endpoints.
  Pros: small backend, and new Incus features need no backend code.
  Cons: the app is effectively root on every host and has to know Incus's API shapes.
- **B. Typed API:** one Rust endpoint per action.
  Pros: the backend decides exactly what's allowed, gives the app stable shapes, and keeps OCI update logic in one place.
  Cons: more backend code, and each new feature needs an endpoint.

## Decisions
- 2026-12-20: B, chosen by Harumi.

## See also
- [spec-backend](../specs/spec-backend.md)
