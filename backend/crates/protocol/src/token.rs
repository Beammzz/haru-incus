//! One-time enrollment token: base64url-encoded JSON.

use anyhow::{Context, Result};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnrollToken {
    pub hub_urls: Vec<String>,
    pub hub_fingerprint: String,
    pub host_id: String,
    pub secret: String,
}

impl EnrollToken {
    /// base64url (no padding) of the JSON form.
    pub fn encode(&self) -> String {
        let json = serde_json::to_vec(self).expect("token serializes");
        URL_SAFE_NO_PAD.encode(json)
    }

    /// Accepts padded or unpadded base64url. All whitespace is dropped first,
    /// so a token wrapped by a terminal still decodes.
    pub fn decode(s: &str) -> Result<Self> {
        let clean: String = s.chars().filter(|c| !c.is_whitespace()).collect();
        let clean = clean.trim_end_matches('=');
        let bytes = URL_SAFE_NO_PAD
            .decode(clean)
            .context("enrollment token is not valid base64url")?;
        serde_json::from_slice(&bytes).context("enrollment token has invalid contents")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token() -> EnrollToken {
        EnrollToken {
            hub_urls: vec![
                "wss://192.0.2.10:8485/agent".into(),
                "wss://198.51.100.7:8485/agent".into(),
            ],
            hub_fingerprint: "ab".repeat(32),
            host_id: "host-1".into(),
            secret: "s3cret".into(),
        }
    }

    #[test]
    fn token_roundtrip() {
        let t = token();
        let s = t.encode();
        assert!(!s.contains('=') && !s.contains('+') && !s.contains('/'));
        assert_eq!(EnrollToken::decode(&s).unwrap(), t);
    }

    #[test]
    fn token_decode_trims_whitespace_and_newlines() {
        let s = token().encode();
        let (a, b) = s.split_at(10);
        let wrapped = format!("  \n{a}\r\n {b}\t\n");
        assert_eq!(EnrollToken::decode(&wrapped).unwrap(), token());
    }

    #[test]
    fn token_decode_accepts_padding() {
        // JSON length not a multiple of 3, so standard base64 needs '=' padding.
        let t = EnrollToken {
            secret: "s3cret!".into(),
            ..token()
        };
        let mut s = t.encode();
        while !s.len().is_multiple_of(4) {
            s.push('=');
        }
        assert!(s.ends_with('='), "fixture must actually be padded");
        assert_eq!(EnrollToken::decode(&s).unwrap(), t);
    }

    #[test]
    fn token_decode_rejects_garbage() {
        assert!(EnrollToken::decode("").is_err());
        assert!(EnrollToken::decode("!!!not base64!!!").is_err());
        // valid base64url, not JSON
        assert!(EnrollToken::decode(&URL_SAFE_NO_PAD.encode("hello")).is_err());
    }

    #[test]
    fn token_decode_rejects_missing_and_unknown_fields() {
        let missing =
            URL_SAFE_NO_PAD.encode(r#"{"hub_urls":[],"hub_fingerprint":"x","host_id":"h"}"#);
        assert!(EnrollToken::decode(&missing).is_err());
        let extra = URL_SAFE_NO_PAD.encode(
            r#"{"hub_urls":[],"hub_fingerprint":"x","host_id":"h","secret":"s","extra":1}"#,
        );
        assert!(EnrollToken::decode(&extra).is_err());
    }
}
