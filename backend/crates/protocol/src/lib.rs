//! Wire types shared by the hub (`server`) and the per-host `agent`.

/// Version of the hub <-> agent protocol. Bump on any incompatible change.
pub const PROTOCOL_VERSION: u32 = 1;
