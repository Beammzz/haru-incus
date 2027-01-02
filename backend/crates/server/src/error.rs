//! API errors: a status and a JSON body `{"error": {"code", "message"}}`.

use std::borrow::Cow;

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use utoipa::ToSchema;

use crate::incus::{self, INCUS_ERROR, IncusError};

/// The body of every error response.
#[derive(Debug, Serialize, ToSchema)]
pub struct ErrorResponse {
    pub error: ErrorBody,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ErrorBody {
    /// One of a fixed list: `unauthorized`, `bad_credentials`, `rate_limited`,
    /// `csrf`, `reauth_required`, `bad_request`, `not_found`, `conflict`,
    /// `not_updatable`, `host_offline`, `incus_error`, `timeout`, `busy`,
    /// `image_not_found`, `registry_error`, `not_configured`,
    /// `reboot_disabled`, `agent_too_old`, `agent_error`, `internal`, ...
    pub code: &'static str,
    pub message: Cow<'static, str>,
}

/// The `code` of an error response, left on it for the access log.
#[derive(Debug, Clone, Copy)]
pub struct ErrorCode(pub &'static str);

#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    /// One of a fixed list of codes the app can match on.
    pub code: &'static str,
    /// A fixed text, or Incus's own for `incus_error`.
    pub message: Cow<'static, str>,
}

impl ApiError {
    const fn new(status: StatusCode, code: &'static str, message: &'static str) -> Self {
        Self {
            status,
            code,
            message: Cow::Borrowed(message),
        }
    }

    pub const UNAUTHORIZED: Self = Self::new(
        StatusCode::UNAUTHORIZED,
        "unauthorized",
        "not signed in or the session has expired",
    );
    pub const BAD_CREDENTIALS: Self = Self::new(
        StatusCode::UNAUTHORIZED,
        "bad_credentials",
        "wrong username, password or code",
    );
    pub const RATE_LIMITED: Self = Self::new(
        StatusCode::TOO_MANY_REQUESTS,
        "rate_limited",
        "too many failed attempts; try again later",
    );
    pub const CSRF: Self = Self::new(
        StatusCode::FORBIDDEN,
        "csrf",
        "cookie-authenticated writes need the X-Incus-UI: 1 header",
    );
    pub const REAUTH_REQUIRED: Self = Self::new(
        StatusCode::FORBIDDEN,
        "reauth_required",
        "enter a fresh TOTP code first",
    );
    pub const KEY_FORBIDDEN: Self = Self::new(
        StatusCode::FORBIDDEN,
        "key_forbidden",
        "API keys may not use this endpoint",
    );
    pub const ENROLL_REFUSED: Self = Self::new(
        StatusCode::FORBIDDEN,
        "enroll_refused",
        "enrollment refused; make a new token on the hub",
    );
    pub const AGENT_REFUSED: Self = Self::new(
        StatusCode::FORBIDDEN,
        "forbidden",
        "this agent certificate is not enrolled",
    );
    pub const NOT_WEBSOCKET: Self = Self::new(
        StatusCode::BAD_REQUEST,
        "bad_request",
        "expected a WebSocket upgrade",
    );
    pub const BAD_QUERY: Self = Self::new(
        StatusCode::BAD_REQUEST,
        "bad_request",
        "bad query parameters",
    );
    pub const BAD_HOST_NAME: Self = Self::new(
        StatusCode::BAD_REQUEST,
        "bad_request",
        "host name must be 1 to 64 characters of letters, digits, '-', '_' or '.'",
    );
    pub const HOST_EXISTS: Self = Self::new(
        StatusCode::CONFLICT,
        "conflict",
        "a host with that name already exists",
    );
    pub const HOST_NOT_FOUND: Self = Self::new(StatusCode::NOT_FOUND, "not_found", "no such host");
    pub const BAD_INSTANCE_NAME: Self = Self::new(
        StatusCode::BAD_REQUEST,
        "bad_request",
        "instance name must be 1 to 63 characters of letters, digits or '-'",
    );
    pub const INSTANCE_NOT_FOUND: Self = Self::new(
        StatusCode::NOT_FOUND,
        "not_found",
        "no such instance or snapshot",
    );
    pub const HOST_TIMEOUT: Self = Self::new(
        StatusCode::GATEWAY_TIMEOUT,
        "timeout",
        "the host did not answer in time",
    );
    pub const HOST_BUSY: Self = Self::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "busy",
        "the host is handling too many requests; try again",
    );
    pub const BAD_SNAPSHOT_NAME: Self = Self::new(
        StatusCode::BAD_REQUEST,
        "bad_request",
        "a new snapshot name must be 1 to 63 letters, digits, '-', '_' or '.'; an existing one has no '/'",
    );
    pub const BAD_ACTION: Self = Self::new(
        StatusCode::BAD_REQUEST,
        "bad_request",
        "expected {\"action\": \"start\"|\"stop\"|\"restart\"|\"freeze\"|\"unfreeze\", \"force\": bool}",
    );
    pub const HOST_OFFLINE: Self = Self::new(
        StatusCode::CONFLICT,
        "host_offline",
        "the host's agent is not connected",
    );
    pub const NOT_UPDATABLE: Self = Self::new(
        StatusCode::CONFLICT,
        "not_updatable",
        "only containers made by HaruIncus can be updated",
    );
    /// The name is locked by an update or rollback.
    pub const SWAP_RUNNING: Self = Self::new(
        StatusCode::CONFLICT,
        "conflict",
        "an update or rollback of it is running",
    );
    /// The name is held by a rename, as the one it has or the one it gets.
    pub const RENAMING: Self = Self::new(
        StatusCode::CONFLICT,
        "conflict",
        "it is being renamed; try again when that is done",
    );
    /// The answer to a write on the name of a copy that is being made.
    pub const COPYING: Self = Self::new(
        StatusCode::CONFLICT,
        "conflict",
        "it is being copied; try again when that is done",
    );
    /// The answer to a write on the name of an instance that is being imported.
    pub const IMPORTING: Self = Self::new(
        StatusCode::CONFLICT,
        "conflict",
        "it is being imported; try again when that is done",
    );
    /// The name is held by a publish of the instance as it is.
    pub const PUBLISHING: Self = Self::new(
        StatusCode::CONFLICT,
        "conflict",
        "it is being published as an image; try again when that is done",
    );
    /// Another change has the host's turn for longer than a request waits.
    pub const TURN_TAKEN: Self = Self::new(
        StatusCode::CONFLICT,
        "conflict",
        "something else is being changed on this host; try again",
    );
    /// A write is in the way of an update, rollback, rename or publish.
    pub const WRITE_RUNNING: Self = Self::new(
        StatusCode::CONFLICT,
        "conflict",
        "something else is running on it; try again",
    );
    /// An `/api/` path no route answers.
    pub const NO_SUCH_ENDPOINT: Self =
        Self::new(StatusCode::NOT_FOUND, "not_found", "no such endpoint");
    pub const JOB_NOT_FOUND: Self = Self::new(StatusCode::NOT_FOUND, "not_found", "no such job");
    pub const SNIPPET_NOT_FOUND: Self =
        Self::new(StatusCode::NOT_FOUND, "not_found", "no such snippet");
    pub const SNIPPET_EXISTS: Self = Self::new(
        StatusCode::CONFLICT,
        "conflict",
        "there is already a snippet with this name",
    );
    pub const KEY_NOT_FOUND: Self =
        Self::new(StatusCode::NOT_FOUND, "not_found", "no such API key");
    pub const KEY_EXISTS: Self = Self::new(
        StatusCode::CONFLICT,
        "conflict",
        "an API key with that name already exists",
    );
    pub const TOO_MANY_KEYS: Self = Self::new(
        StatusCode::CONFLICT,
        "conflict",
        "at most 20 API keys may exist",
    );
    pub const RUN_NOT_FOUND: Self = Self::new(StatusCode::NOT_FOUND, "not_found", "no such run");
    pub const BAD_UPDATE_BODY: Self = Self::new(
        StatusCode::BAD_REQUEST,
        "bad_request",
        "expected a JSON body with the documented fields only",
    );
    /// The same for a body with a `scope`.
    pub const BAD_SCOPE_BODY: Self = Self::new(
        StatusCode::BAD_REQUEST,
        "bad_request",
        "expected {\"scope\": \"incus_ui\"|\"all\"}",
    );
    pub const AGENT_TOO_OLD: Self = Self::new(
        StatusCode::CONFLICT,
        "agent_too_old",
        "this host's agent is too old for updates; update it",
    );
    /// `AGENT_TOO_OLD` for what an update of HaruIncus on the host brings.
    pub const AGENT_OUTDATED: Self = Self::new(
        StatusCode::CONFLICT,
        "agent_too_old",
        "update HaruIncus on this host first",
    );
    pub const NOT_CONFIGURED: Self = Self::new(
        StatusCode::CONFLICT,
        "not_configured",
        "updates are not configured on this host",
    );
    pub const REBOOT_DISABLED: Self = Self::new(
        StatusCode::CONFLICT,
        "reboot_disabled",
        "reboot is disabled on this host",
    );
    pub const ROLLOUT_ACTIVE: Self = Self::new(
        StatusCode::CONFLICT,
        "conflict",
        "a rollout is already running",
    );
    pub const RUN_ACTIVE: Self = Self::new(
        StatusCode::CONFLICT,
        "conflict",
        "an update or rollback is already running",
    );
    pub const HOST_RUN_ACTIVE: Self = Self::new(
        StatusCode::CONFLICT,
        "conflict",
        "an update or rollback is already running on this host",
    );
    pub const RUN_STARTING: Self = Self::new(
        StatusCode::CONFLICT,
        "conflict",
        "an update or rollback is already starting",
    );
    pub const HOST_RUN_STARTING: Self = Self::new(
        StatusCode::CONFLICT,
        "conflict",
        "an update or rollback is already starting on this host",
    );
    pub const NOTHING_TO_ROLL_OUT: Self = Self::new(
        StatusCode::CONFLICT,
        "conflict",
        "no online update-enabled hosts have updates available",
    );
    pub const INTERNAL: Self = Self::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal",
        "internal error",
    );

    /// A `400 bad_request` whose message says which field is wrong.
    pub fn bad_request(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: "bad_request",
            message: message.into(),
        }
    }

    /// The same status and code under another text, such as the agent's own.
    pub fn with_message(self, message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            message: message.into(),
            ..self
        }
    }

    /// A `409 conflict` whose message says what is in the way.
    pub fn conflict(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            code: "conflict",
            message: message.into(),
        }
    }

    /// A `404 not_found` whose message says what is missing.
    pub fn not_found(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            code: "not_found",
            message: message.into(),
        }
    }

    /// A `502 agent_error`: the host's agent failed or answered nonsense.
    pub fn agent_error(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            status: StatusCode::BAD_GATEWAY,
            code: "agent_error",
            message: message.into(),
        }
    }

    /// A `403 key_forbidden` naming the missing area and level.
    pub fn key_forbidden(
        area: crate::keys::access::Area,
        level: crate::keys::access::Level,
    ) -> Self {
        let level_text = if area.is_toggle() {
            match level {
                crate::keys::access::Level::None => "off",
                crate::keys::access::Level::Read | crate::keys::access::Level::Write => "on",
            }
        } else {
            match level {
                crate::keys::access::Level::None => "none",
                crate::keys::access::Level::Read => "read",
                crate::keys::access::Level::Write => "write",
            }
        };
        Self {
            status: StatusCode::FORBIDDEN,
            code: "key_forbidden",
            message: Cow::Owned(format!("this key may not: {}, {level_text}", area.title())),
        }
    }

    /// Log `err` and return a generic 500; details never reach the client.
    pub fn internal(err: impl std::fmt::Display) -> Self {
        tracing::error!("internal error: {err:#}");
        Self::INTERNAL
    }
}

/// For reads, which answer at once. Jobs carry the message themselves.
impl From<IncusError> for ApiError {
    fn from(err: IncusError) -> Self {
        match (err.http, err.code.as_str()) {
            (Some(404), _) => Self::INSTANCE_NOT_FOUND,
            (_, "host_offline") => Self::HOST_OFFLINE,
            (_, "timeout") => Self::HOST_TIMEOUT,
            (_, "busy") => Self::HOST_BUSY,
            (_, incus::AGENT_TOO_OLD) => Self::AGENT_OUTDATED,
            _ => Self {
                status: StatusCode::BAD_GATEWAY,
                code: INCUS_ERROR,
                message: Cow::Owned(err.message),
            },
        }
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(err: anyhow::Error) -> Self {
        Self::internal(format!("{err:#}"))
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(err: sqlx::Error) -> Self {
        Self::internal(err)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = ErrorResponse {
            error: ErrorBody {
                code: self.code,
                message: self.message,
            },
        };
        let mut res = (self.status, Json(body)).into_response();
        res.extensions_mut().insert(ErrorCode(self.code));
        res
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::{Arc, Mutex, OnceLock};

    use super::*;

    /// Collects what a `tracing` subscriber writes.
    #[derive(Clone, Default)]
    pub(crate) struct Sink(Arc<Mutex<Vec<u8>>>);

    impl Sink {
        pub(crate) fn subscriber(&self) -> impl tracing::Subscriber + Send + Sync + 'static {
            // While `tracing` knows only one subscriber, the first thread to log a
            // line decides whether it is ever logged, even if that thread has none.
            static SECOND: OnceLock<tracing::Dispatch> = OnceLock::new();
            SECOND.get_or_init(|| tracing::Dispatch::new(tracing_subscriber::registry()));

            let sink = self.clone();
            tracing_subscriber::fmt()
                .with_writer(move || sink.clone())
                .with_ansi(false)
                .finish()
        }

        pub(crate) fn text(&self) -> String {
            String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
        }
    }

    impl std::io::Write for Sink {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Other tests run beside one that captures, and may log a line first.
    #[test]
    fn a_line_first_logged_by_another_thread_is_captured() {
        let line = || tracing::warn!("the line");
        let sink = Sink::default();
        let _guard = tracing::subscriber::set_default(sink.subscriber());
        std::thread::spawn(line).join().unwrap();
        line();
        assert_eq!(sink.text().matches("the line").count(), 1);
    }

    #[test]
    fn internal_errors_are_logged_through_tracing_not_sent_to_the_client() {
        let sink = Sink::default();
        let err = tracing::subscriber::with_default(sink.subscriber(), || {
            ApiError::internal("disk on fire")
        });
        assert_eq!(err.code, "internal");
        assert_eq!(err.message, "internal error");
        let log = sink.text();
        assert!(
            log.contains("ERROR") && log.contains("disk on fire"),
            "{log}"
        );
    }
}
