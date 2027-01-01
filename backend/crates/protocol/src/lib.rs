//! Wire protocol shared by the hub and the per-host agent.

pub mod frame;
pub mod msg;
pub mod systemd;
pub mod token;

pub use msg::{AgentMsg, Hello, HubMsg, RpcError};
pub use token::EnrollToken;

use sha2::{Digest, Sha256};

/// Version 2 added streams (shells and consoles); version 3 added host updates.
pub const PROTOCOL_VERSION: u32 = 3;

/// Output of one stream the agent may send before the hub acknowledges it.
pub const STREAM_WINDOW: usize = 256 << 10;
/// Most payload in one binary frame.
pub const STREAM_CHUNK: usize = 16 << 10;

/// The hub accepts its own protocol version or one older.
pub fn is_compatible(hub: u32, agent: u32) -> bool {
    agent == hub || agent.checked_add(1) == Some(hub)
}

/// Lowercase hex SHA-256 of a DER certificate, 64 chars, no separators.
pub fn fingerprint(der: &[u8]) -> String {
    use std::fmt::Write;
    Sha256::digest(der)
        .iter()
        .fold(String::with_capacity(64), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compat_same_and_one_older_only() {
        assert!(is_compatible(1, 1));
        assert!(is_compatible(2, 1));
        assert!(!is_compatible(1, 2));
        assert!(!is_compatible(3, 1));
    }

    #[test]
    fn a_version_2_agent_is_still_accepted() {
        assert_eq!(PROTOCOL_VERSION, 3);
        assert!(is_compatible(PROTOCOL_VERSION, 2));
        assert!(!is_compatible(PROTOCOL_VERSION, 1));
    }

    #[test]
    fn compat_does_not_overflow() {
        assert!(!is_compatible(1, u32::MAX));
        assert!(is_compatible(u32::MAX, u32::MAX));
    }

    #[test]
    fn fingerprint_is_lowercase_hex_sha256() {
        assert_eq!(
            fingerprint(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        let f = fingerprint(b"abc");
        assert_eq!(f.len(), 64);
        assert_eq!(
            f,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
