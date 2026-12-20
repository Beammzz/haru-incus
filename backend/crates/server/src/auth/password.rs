//! Argon2id password hashing.

use argon2::password_hash::phc::PasswordHash;
use argon2::{Argon2, PasswordHasher, PasswordVerifier};

/// Hash a password into a PHC string (argon2id, default parameters, random salt).
pub fn hash(password: &str) -> String {
    Argon2::default()
        .hash_password(password.as_bytes())
        .expect("system randomness is available")
        .to_string()
}

/// Check a password against a PHC string. A malformed hash never verifies.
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
    fn password_rejects_wrong() {
        let h = hash("correct horse battery");
        assert!(!verify("correct horse batterz", &h));
        assert!(!verify("", &h));
        assert!(!verify("correct horse battery", "not a hash"));
    }
}
