//! A host's status as the app sees it.

use std::time::SystemTime;

use serde::{Serialize, Serializer};
use utoipa::ToSchema;

use crate::auth::session::unix;

/// Serialised flat, tagged by `state`: `{"state":"pending"}`, `{"state":"online"}`,
/// `{"state":"offline","last_seen":<unix s>}`, `{"state":"error","message":"…"}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum HostStatus {
    /// Never said hello (token made, maybe enrolled, never connected).
    #[schema(title = "Pending")]
    Pending,
    /// An agent link is up.
    #[schema(title = "Online")]
    Online,
    /// No link, or nothing from the agent for `OFFLINE_AFTER`.
    #[schema(title = "Offline")]
    Offline {
        /// Unix seconds.
        #[serde(serialize_with = "unix_secs")]
        #[schema(value_type = i64)]
        last_seen: SystemTime,
    },
    /// The agent was refused, for example for its protocol version.
    #[schema(title = "Error")]
    Error { message: String },
}

fn unix_secs<S: Serializer>(t: &SystemTime, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_i64(unix(*t))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::{Duration, UNIX_EPOCH};

    #[test]
    fn status_serialises_flat() {
        let cases = [
            (HostStatus::Pending, json!({"state": "pending"})),
            (HostStatus::Online, json!({"state": "online"})),
            (
                HostStatus::Offline {
                    last_seen: UNIX_EPOCH + Duration::from_secs(42),
                },
                json!({"state": "offline", "last_seen": 42}),
            ),
            (
                HostStatus::Error {
                    message: "bad".into(),
                },
                json!({"state": "error", "message": "bad"}),
            ),
        ];
        for (status, want) in cases {
            assert_eq!(serde_json::to_value(&status).unwrap(), want);
        }
    }
}
