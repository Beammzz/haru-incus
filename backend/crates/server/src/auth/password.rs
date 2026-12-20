//! Argon2id password hashing.

use argon2::password_hash::phc::PasswordHash;
use argon2::{Algorithm, Argon2, Params, PasswordHasher, PasswordVerifier, Version};

/// Memory cost in KiB, passes and lanes: the OWASP baseline for argon2id.
const M_COST: u32 = 19_456;
const T_COST: u32 = 2;
const P_COST: u32 = 1;

/// A real hash of a throwaway password, with the same parameters as `hash`.
/// Login verifies against it when the username is unknown, so the reply takes
/// as long as for a known user.
pub const DUMMY_HASH: &str = "$argon2id$v=19$m=19456,t=2,p=1$dKmHHGNkIqDZlKwuZgC6cg$mOrNKGu1OuvKfWLvDplXaa+uqcOzzuY51WpWbd/afRs";

/// Hash a password into a PHC string (argon2id, m=19456 KiB, t=2, p=1, random salt).
pub fn hash(password: &str) -> String {
    let params = Params::new(M_COST, T_COST, P_COST, None).expect("valid argon2 parameters");
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password(password.as_bytes())
        .expect("system randomness is available")
        .to_string()
}

/// Check a password against a PHC string. A malformed hash never verifies.
/// The parameters come from the PHC string. This is slow on purpose: call it
/// off the async runtime (`spawn_blocking`).
pub fn verify(password: &str, hash: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_roundtrip() {
        let h = hash("correct horse battery");
        assert!(h.starts_with("$argon2id$"), "{h}");
        assert!(verify("correct horse battery", &h));
    }

    #[test]
    fn hash_pins_owasp_parameters() {
        let h = hash("correct horse battery");
        assert!(h.contains("$v=19$m=19456,t=2,p=1$"), "{h}");
        // The dummy hash costs the same to check as a real one.
        assert!(DUMMY_HASH.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"));
        assert!(PasswordHash::new(DUMMY_HASH).is_ok());
        assert!(!verify("", DUMMY_HASH));
    }

    #[test]
    fn password_rejects_wrong() {
        let h = hash("correct horse battery");
        assert!(!verify("correct horse batterz", &h));
        assert!(!verify("", &h));
        assert!(!verify("correct horse battery", "not a hash"));
    }
}
