//! RFC 6238 TOTP: 6 digits, 30 s steps, SHA-1, one step of skew either way.

use std::time::{SystemTime, UNIX_EPOCH};

use totp_rs::{Builder, Secret, Totp};

const ISSUER: &str = "HaruIncus";
const DIGITS: usize = 6;

/// A new random base32 secret (160 bits).
pub fn new_secret() -> String {
    Secret::generate().to_base32()
}

/// Whether `secret` is base32 and long enough (128 bits) to use.
pub fn is_valid_secret(secret: &str) -> bool {
    builder(secret).and_then(|b| Ok(b.build()?)).is_ok()
}

/// Check a 6-digit code against `secret` at time `now`, allowing one 30 s step
/// either way. Returns the time step the code belongs to, or `None`. Anything
/// that is not exactly six ASCII digits is rejected. The caller must refuse a
/// step it has already accepted (see `auth::check_totp`).
pub fn verify(secret: &str, code: &str, now: SystemTime) -> Option<u64> {
    if code.len() != DIGITS || !code.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let since_epoch = now.duration_since(UNIX_EPOCH).ok()?;
    let totp = builder(secret).and_then(|b| Ok(b.build()?)).ok()?;
    totp.check(code, since_epoch.as_secs())
}

/// The `otpauth://` URI authenticator apps scan, with issuer `HaruIncus`.
pub fn otpauth_uri(secret: &str, username: &str) -> anyhow::Result<String> {
    let totp: Totp = builder(secret)?
        .with_issuer(Some(ISSUER))
        .with_account_name(username)
        .build()?;
    Ok(totp.to_url()?)
}

fn builder(secret: &str) -> anyhow::Result<Builder> {
    Ok(Builder::new().with_secret(Secret::try_from_base32(secret)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    // RFC 6238 appendix B: secret "12345678901234567890", SHA-1.
    // At t = 1111111109 the 8-digit code is 07081804, so the 6-digit one is 081804.
    const RFC_SECRET: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
    const RFC_T: u64 = 1_111_111_109;
    const RFC_CODE: &str = "081804";

    fn at(secs: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(secs)
    }

    #[test]
    fn totp_accepts_now_and_plus_minus_30s() {
        // The step is the matched 30 s counter: the code belongs to RFC_T / 30.
        let step = Some(RFC_T / 30);
        assert_eq!(verify(RFC_SECRET, RFC_CODE, at(RFC_T)), step);
        assert_eq!(verify(RFC_SECRET, RFC_CODE, at(RFC_T + 30)), step);
        assert_eq!(verify(RFC_SECRET, RFC_CODE, at(RFC_T - 30)), step);
    }

    #[test]
    fn totp_rejects_plus_minus_90s() {
        assert_eq!(verify(RFC_SECRET, RFC_CODE, at(RFC_T + 90)), None);
        assert_eq!(verify(RFC_SECRET, RFC_CODE, at(RFC_T - 90)), None);
        assert_eq!(verify(RFC_SECRET, "000000", at(RFC_T)), None);
    }

    #[test]
    fn totp_rejects_non_digits() {
        for bad in [
            "", "08180", "0818040", "08180a", " 081804", "08 804", "+81804",
        ] {
            assert_eq!(verify(RFC_SECRET, bad, at(RFC_T)), None, "{bad:?}");
        }
        assert_eq!(verify("not base32!", RFC_CODE, at(RFC_T)), None);
        let before_epoch = SystemTime::UNIX_EPOCH - Duration::from_secs(1);
        assert_eq!(verify(RFC_SECRET, RFC_CODE, before_epoch), None);
    }

    #[test]
    fn new_secret_is_random_base32_that_verifies() {
        let a = new_secret();
        assert_eq!(a.len(), 32, "{a}");
        assert!(a.chars().all(|c| matches!(c, 'A'..='Z' | '2'..='7')), "{a}");
        assert_ne!(a, new_secret());
        // A fresh secret must be usable: a code made by the library is accepted.
        let now = SystemTime::now();
        let secret = totp_rs::Secret::try_from_base32(&a).unwrap();
        let totp = totp_rs::Builder::new().with_secret(secret).build().unwrap();
        let t = now
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert!(verify(&a, &totp.generate(t).to_string(), now).is_some());
    }

    #[test]
    fn otpauth_uri_has_issuer_and_secret() {
        let uri = otpauth_uri(RFC_SECRET, "alice").unwrap();
        assert!(uri.starts_with("otpauth://totp/"), "{uri}");
        assert!(uri.contains("HaruIncus"), "{uri}");
        assert!(uri.contains("alice"), "{uri}");
        assert!(uri.contains(&format!("secret={RFC_SECRET}")), "{uri}");
        assert!(uri.contains("issuer=HaruIncus"), "{uri}");
    }
}
