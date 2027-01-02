//! The per-host agent: enrollment, the outbound link to the hub, Incus over
//! its unix socket, host shells and host facts. The binary in `main.rs` is a thin CLI.

pub mod backoff;
pub mod backup;
pub mod enroll;
pub mod exec;
pub mod files;
pub mod firewall;
pub mod host_shell;
pub mod image;
mod import;
pub mod incus;
pub mod info;
pub mod iso;
pub mod journal;
pub mod link;
pub mod process;
pub mod pty;
pub mod pulse;
pub mod screen;
pub mod sftp;
pub mod spice;
pub mod state;
pub mod streams;
pub mod tar_end;
pub mod tcp_forward;
pub mod tls;
pub mod updates;

/// Shared with the integration tests.
#[cfg(test)]
#[path = "../tests/common/temp.rs"]
mod temp;
