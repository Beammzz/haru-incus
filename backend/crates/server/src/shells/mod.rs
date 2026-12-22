//! Terminals for the app over WebSockets: an instance's shell or console. Each
//! is one stream on the host's agent. What is typed and shown is never logged.

pub mod relay;

use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::rejection::QueryRejection;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{Message, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use axum::routing::get;
use futures_util::{Sink, Stream};
use protocol::RpcError;
use serde::Deserialize;
use serde_json::{Value, json};
use utoipa::{IntoParams, ToSchema};

use crate::agents::rpc;
use crate::app::AppState;
use crate::auth::extract::AuthUser;
use crate::auth::guard::{SessionCheck, SessionGuard, app_query, app_socket, guarded};
use crate::error::{ApiError, ErrorResponse};
use crate::instances::model::Kind;
use crate::instances::target;
use crate::shells::relay::{Ended, Limits, MAX_CLIENT_MESSAGE, SIZES, refuse, relay};

/// How long a shell is kept for a client that is silent, pongs included, or
/// doesn't read: a phone that shows another app.
pub const SILENCE: Duration = Duration::from_secs(5 * 60);

const LOGIN_SHELL: &str = "command -v bash >/dev/null && exec bash -l || exec sh -l";
/// For OCI containers: a login shell reads `/etc/profile`, which replaces the
/// `PATH` set by the image.
const PLAIN_SHELL: &str = "command -v bash >/dev/null && exec bash || exec sh";

pub fn routes() -> Router<AppState> {
    Router::new().route(
        "/api/v1/hosts/{host}/instances/{name}/shell",
        get(instance_shell),
    )
}

#[derive(Debug, Clone, Copy, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ShellKind {
    /// A shell started in the instance.
    Exec,
    /// The instance's own console.
    Console,
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct ShellQuery {
    kind: ShellKind,
    /// Take the console over from whoever has it open.
    #[serde(default)]
    force: bool,
    /// Width of the terminal.
    #[serde(default = "default_cols")]
    #[param(minimum = 1, maximum = 1000, default = 80)]
    cols: u16,
    /// Height of the terminal.
    #[serde(default = "default_rows")]
    #[param(minimum = 1, maximum = 1000, default = 24)]
    rows: u16,
}

fn default_cols() -> u16 {
    80
}

fn default_rows() -> u16 {
    24
}

/// `GET /api/v1/hosts/{host}/instances/{name}/shell`: upgrade to a WebSocket
/// with a terminal. Once upgraded, a refusal is a message: browsers hide the
/// status and body of a failed upgrade.
#[utoipa::path(
    get,
    path = "/api/v1/hosts/{host}/instances/{name}/shell",
    operation_id = "instanceShell",
    summary = "Shell or console of an instance (WebSocket)",
    tag = "shells",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
        ShellQuery,
    ),
    responses(
        (status = 101, description = "Switching protocols: a WebSocket whose binary messages are the \
            terminal's bytes, both ways (at most 64 KiB from the app). Text messages are JSON. The hub \
            sends `{\"type\":\"opened\"}` first and at the end `{\"type\":\"exit\",\"code\":0}` (`null` \
            without a code) or `{\"type\":\"error\",\"code\":\"...\",\"message\":\"...\"}`, then Close \
            `1000`. The app sends `{\"type\":\"resize\",\"cols\":80,\"rows\":24}`."),
        (status = 400, description = "Not a WebSocket upgrade, or a bad query", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "Cookie without the right Origin", body = ErrorResponse),
    ),
)]
async fn instance_shell(
    State(state): State<AppState>,
    user: AuthUser,
    Path((host, name)): Path<(String, String)>,
    headers: HeaderMap,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
    query: Result<Query<ShellQuery>, QueryRejection>,
) -> Result<Response, ApiError> {
    let ws = app_socket(&headers, ws)?;
    let query = app_query(query)?;
    if !SIZES.contains(&query.cols) || !SIZES.contains(&query.rows) {
        return Err(ApiError::BAD_QUERY);
    }
    let guard = SessionGuard::new(&state, &headers)?;
    let wanted = Wanted {
        session: guard.session(),
        session_id: user.session_id,
        host,
        name,
        query,
    };
    Ok(ws
        .max_message_size(MAX_CLIENT_MESSAGE)
        .max_frame_size(MAX_CLIENT_MESSAGE)
        .on_upgrade(move |socket| {
            guarded(socket, guard, async move |socket| {
                serve(socket, state, wanted).await
            })
        }))
}

/// The shell an app asked for.
struct Wanted {
    session: SessionCheck,
    session_id: i64,
    host: String,
    name: String,
    query: ShellQuery,
}

/// Check, open and relay. `guarded` may drop this at any await.
async fn serve<S>(socket: &mut S, state: AppState, wanted: Wanted)
where
    S: Stream<Item = Result<Message, axum::Error>> + Sink<Message> + Unpin,
{
    let Wanted {
        session,
        session_id,
        host,
        name,
        query,
    } = wanted;
    // In a task of its own: the pool loses the connection of a dropped query.
    let checked = tokio::spawn({
        let (state, host, name) = (state.clone(), host.clone(), name.clone());
        async move { target::check(&state, &host, &name).await }
    });
    let checked = checked.await.unwrap_or_else(|e| Err(ApiError::internal(e)));
    let host_name = match checked {
        Ok(host_name) => host_name,
        Err(e) => return refuse(socket, &rpc::error(e.code, e.message)).await,
    };
    let (kind, args) = agent_stream(&state, &host, &name, &query);
    // Last, so no shell starts for a session that has just been signed out.
    match session.is_live().await {
        Ok(true) => {}
        // The guard sees the same and closes the socket with its reason.
        Ok(false) => return std::future::pending().await,
        Err(e) => {
            let e = ApiError::from(e);
            return refuse(socket, &rpc::error(e.code, e.message)).await;
        }
    }
    let log = ShellLog::open(query.kind, host_name, name, session_id);
    let stream = match state.registry.open_stream(&host, kind, args) {
        Ok(stream) => stream,
        Err(e) => {
            log.close(Ended::Error(e.clone()));
            return refuse(socket, &e).await;
        }
    };
    let limits = Limits {
        ping_every: state.ping_every,
        silence: state.shell_silence,
        idle: None,
    };
    log.close(relay(socket, stream, limits).await);
}

/// The kind and arguments of the agent's stream.
fn agent_stream(
    state: &AppState,
    host: &str,
    name: &str,
    query: &ShellQuery,
) -> (&'static str, Value) {
    let ShellQuery {
        force, cols, rows, ..
    } = query;
    match query.kind {
        ShellKind::Exec => {
            let instances = state.instances.list(Some(host));
            let oci = instances
                .iter()
                .any(|i| i.name == name && i.kind == Kind::Oci);
            let shell = if oci { PLAIN_SHELL } else { LOGIN_SHELL };
            let command = ["sh", "-c", shell];
            (
                "incus.exec",
                json!({"instance": name, "command": command, "cols": cols, "rows": rows}),
            )
        }
        ShellKind::Console => (
            "incus.console",
            json!({"instance": name, "cols": cols, "rows": rows, "force": force}),
        ),
    }
}

/// A shell in the log: a line at the opening and one at the end, which is when
/// this is dropped, since the end of the session just drops everything.
struct ShellLog {
    kind: ShellKind,
    host: String,
    instance: String,
    session: i64,
    opened: Instant,
    ended: Option<Ended>,
}

impl ShellLog {
    fn open(kind: ShellKind, host: String, instance: String, session: i64) -> Self {
        let log = Self {
            kind,
            host,
            instance,
            session,
            opened: Instant::now(),
            ended: None,
        };
        tracing::info!(
            kind = log.kind(),
            host = log.host.as_str(),
            instance = log.instance.as_str(),
            session,
            "shell opened"
        );
        log
    }

    fn close(mut self, ended: Ended) {
        self.ended = Some(ended);
    }

    fn kind(&self) -> &'static str {
        match self.kind {
            ShellKind::Exec => "exec",
            ShellKind::Console => "console",
        }
    }
}

impl Drop for ShellLog {
    fn drop(&mut self) {
        let (exit, error) = match &self.ended {
            Some(Ended::Exit(code)) => (*code, None),
            // Only the code: a message can have anything in it.
            Some(Ended::Error(RpcError { code, .. })) => (None, Some(code.as_str())),
            Some(Ended::Idle) => (None, Some("idle")),
            Some(Ended::ClientSilent) => (None, Some("client_silent")),
            Some(Ended::ClientClosed) => (None, Some("client_closed")),
            Some(Ended::TooLarge) => (None, Some(rpc::TOO_LARGE)),
            None if std::thread::panicking() => (None, Some("internal")),
            None => (None, Some("session_ended")),
        };
        tracing::info!(
            kind = self.kind(),
            host = self.host.as_str(),
            instance = self.instance.as_str(),
            session = self.session,
            duration_s = self.opened.elapsed().as_secs(),
            exit,
            error,
            "shell closed"
        );
    }
}

#[cfg(test)]
mod tests {
    use protocol::{Hello, HubMsg, PROTOCOL_VERSION};

    use super::*;
    use crate::agents::streams::tests::{parse, queued};
    use crate::auth::guard::tests::guard_every;
    use crate::error::tests::Sink as Log;
    use crate::events::tests::Stuck;

    /// The guard's own check runs beside `serve`, so it can't be what keeps a
    /// shell from starting.
    #[tokio::test]
    async fn no_shell_starts_for_a_session_that_is_gone() {
        let (state, guard) = guard_every(Duration::from_secs(60)).await;
        sqlx::query("INSERT INTO hosts (id, name, created_at) VALUES ('h', 'homelab', 0)")
            .execute(&state.db)
            .await
            .unwrap();
        let hello = Hello {
            agent_version: "0.1.0".into(),
            protocol_version: PROTOCOL_VERSION,
            hostname: "homelab".into(),
            arch: "x86_64".into(),
            os: "NixOS".into(),
            kernel: "7.3.8".into(),
            incus_version: "7.0".into(),
            system: None,
            booted_kernel: None,
        };
        let mut link = state.registry.attach("h", hello).unwrap();
        let wanted = || Wanted {
            session: guard.session(),
            session_id: 1,
            host: "h".into(),
            name: "web".into(),
            query: ShellQuery {
                kind: ShellKind::Exec,
                force: false,
                cols: 80,
                rows: 24,
            },
        };
        let mut socket = Stuck;
        let half_a_second = Duration::from_millis(500);
        let served = serve(&mut socket, state.clone(), wanted());
        assert!(tokio::time::timeout(half_a_second, served).await.is_err());
        let sent: Vec<_> = queued(&link.streams, &mut link.stream_outbox)
            .into_iter()
            .map(parse)
            .collect();
        assert!(
            matches!(
                sent[..],
                [HubMsg::StreamOpen { .. }, HubMsg::StreamClose { .. }]
            ),
            "{sent:?}"
        );

        sqlx::query("DELETE FROM sessions")
            .execute(&state.db)
            .await
            .unwrap();
        let served = serve(&mut socket, state.clone(), wanted());
        assert!(tokio::time::timeout(half_a_second, served).await.is_err());
        assert_eq!(queued(&link.streams, &mut link.stream_outbox), []);
    }

    /// Not taken for a sign-out, which drops the shell as well.
    #[tokio::test]
    async fn a_panic_is_logged_as_one() {
        let log = Log::default();
        let _guard = tracing::subscriber::set_default(log.subscriber());
        let shell = |fail: bool| async move {
            let shell = ShellLog::open(ShellKind::Exec, "homelab".into(), "web".into(), 1);
            let relayed = async {
                tokio::task::yield_now().await;
                assert!(!fail, "on purpose");
                std::future::pending::<Ended>().await
            };
            shell.close(relayed.await);
        };
        assert!(tokio::spawn(shell(true)).await.unwrap_err().is_panic());
        let dropped = tokio::time::timeout(Duration::from_millis(50), shell(false)).await;
        assert!(dropped.is_err());
        let log = log.text();
        let closed: Vec<_> = log.lines().filter(|l| l.contains("shell closed")).collect();
        assert_eq!(closed.len(), 2, "{log}");
        assert!(closed[0].contains("error=\"internal\""), "{log}");
        assert!(closed[1].contains("error=\"session_ended\""), "{log}");
    }
}
