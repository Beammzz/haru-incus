//! Terminals for the app over WebSockets: an instance's shell or console, or a
//! root shell on a host itself. Each is one stream on the host's agent. What is
//! typed and shown is never logged.

pub mod relay;

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::rejection::QueryRejection;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{Message, WebSocketUpgrade};
use axum::extract::{ConnectInfo, Path, Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use axum::routing::get;
use futures_util::{Sink, Stream};
use protocol::RpcError;
use serde::Deserialize;
use serde_json::{Value, json};
use utoipa::{IntoParams, ToSchema};

use crate::access_log::cut;
use crate::agents::rpc;
use crate::app::AppState;
use crate::auth::guard::{
    Guard, KeyCheck, KeyGuard, SessionCheck, SessionGuard, app_query, app_socket, guarded,
};
use crate::client_ip;
use crate::error::{ApiError, ErrorResponse};
use crate::images::create::gives_host_access;
use crate::instances::model::Kind;
use crate::instances::{read, target};
use crate::keys::access::{Area, Level};
use crate::keys::extract::{Allow, Caller, HostShell, Shell};
use crate::projects::{InProject, Project, ProjectQuery};
use crate::shells::relay::{Ended, Limits, MAX_CLIENT_MESSAGE, SIZES, refuse, relay};

/// How long a shell is kept for a client that is silent, pongs included, or
/// doesn't read: a phone that shows another app.
pub const SILENCE: Duration = Duration::from_secs(5 * 60);

/// How long a host shell may go without typing: a root shell left open.
pub const HOST_IDLE: Duration = Duration::from_secs(60 * 60);

const LOGIN_SHELL: &str = "command -v bash >/dev/null && exec bash -l || exec sh -l";
/// For OCI containers: a login shell reads `/etc/profile`, which replaces the
/// `PATH` set by the image.
const PLAIN_SHELL: &str = "command -v bash >/dev/null && exec bash || exec sh";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/hosts/{host}/instances/{name}/shell",
            get(instance_shell),
        )
        .route("/api/v1/hosts/{host}/shell", get(host_shell))
}

#[derive(Debug, Clone, Copy, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ShellKind {
    /// A shell started in the instance.
    Exec,
    /// The instance's own console.
    Console,
    /// A VM's graphical console, as pictures: see `docs/specs/spec-screen.md`.
    Screen,
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct ShellQuery {
    kind: ShellKind,
    /// Take the console or screen over from whoever has it open.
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

/// The size again: serde can't flatten numbers out of a query string.
#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct HostShellQuery {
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
    summary = "Shell, console or screen of an instance (WebSocket)",
    tag = "shells",
    security(("bearer" = []), ("cookie" = [])),
    params(
        ("host" = String, Path, description = "Host id"),
        ("name" = String, Path, description = "Instance name"),
        ProjectQuery,
        ShellQuery,
    ),
    responses(
        (status = 101, description = "Switching protocols: a WebSocket whose binary messages are the \
            terminal's bytes, both ways (at most 64 KiB from the app). Text messages are JSON. The hub \
            sends `{\"type\":\"opened\"}` first and at the end `{\"type\":\"exit\",\"code\":0}` (`null` \
            without a code) or `{\"type\":\"error\",\"code\":\"...\",\"message\":\"...\"}`, then Close \
            `1000`. The app sends `{\"type\":\"resize\",\"cols\":80,\"rows\":24}`. With `kind=screen` the binary messages \
            are those of `docs/specs/spec-screen.md`, and there is no `resize`."),
        (status = 400, description = "Not a WebSocket upgrade, or a bad query", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "Cookie without the right Origin, or API key without shell permission", body = ErrorResponse),
        (status = 404, description = "Host outside API key scope", body = ErrorResponse),
    ),
)]
#[allow(clippy::too_many_arguments)]
async fn instance_shell(
    State(state): State<AppState>,
    Allow(caller, _): Allow<Shell>,
    Path((host, name)): Path<(String, String)>,
    InProject(project): InProject,
    extensions: axum::http::Extensions,
    headers: HeaderMap,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
    query: Result<Query<ShellQuery>, QueryRejection>,
) -> Result<Response, ApiError> {
    let ws = app_socket(&headers, ws)?;
    let ShellQuery {
        kind,
        force,
        cols,
        rows,
    } = app_query(query)?;
    let ip = extensions
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(p)| client_ip::resolve(p.ip(), &headers, &state.config.trusted_proxies));
    let path = format!("/api/v1/hosts/{host}/instances/{name}/shell");
    let of = Of::Instance {
        project,
        name,
        kind,
        force,
    };
    upgrade(
        ws,
        state,
        &headers,
        caller,
        host,
        of,
        ip,
        path,
        (cols, rows),
    )
}

/// `GET /api/v1/hosts/{host}/shell`: the same for a root shell on the host
/// itself. A person needs a fresh session (an `error` message when it isn't);
/// an API key needs `host_shell` on this host.
#[utoipa::path(
    get,
    path = "/api/v1/hosts/{host}/shell",
    operation_id = "hostShell",
    summary = "Shell on a host itself, by default as root (WebSocket)",
    tag = "shells",
    security(("bearer" = []), ("cookie" = [])),
    params(("host" = String, Path, description = "Host id"), HostShellQuery),
    responses(
        (status = 101, description = "Switching protocols: the same messages as for an instance's \
            shell. Without a TOTP code in the last 10 minutes the only one is an `error` with the code \
            `reauth_required`: send a code to `/api/v1/auth/reauth` and open it again. Closed with the \
            error `idle` after 1 hour without a binary message from the app."),
        (status = 400, description = "Not a WebSocket upgrade, or a bad query", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 403, description = "Cookie without the right Origin, or API key without host_shell permission", body = ErrorResponse),
        (status = 404, description = "Host outside API key scope", body = ErrorResponse),
    ),
)]
async fn host_shell(
    State(state): State<AppState>,
    Allow(caller, _): Allow<HostShell>,
    Path(host): Path<String>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
    query: Result<Query<HostShellQuery>, QueryRejection>,
) -> Result<Response, ApiError> {
    let ws = app_socket(&headers, ws)?;
    let HostShellQuery { cols, rows } = app_query(query)?;
    let ip = client_ip::resolve(peer.ip(), &headers, &state.config.trusted_proxies);
    let path = format!("/api/v1/hosts/{host}/shell");
    let of = Of::Host { ip };
    upgrade(
        ws,
        state,
        &headers,
        caller,
        host,
        of,
        Some(ip),
        path,
        (cols, rows),
    )
}

/// The last checks that a browser can't be told about, then the upgrade.
#[allow(clippy::too_many_arguments)]
fn upgrade(
    ws: WebSocketUpgrade,
    state: AppState,
    headers: &HeaderMap,
    caller: Caller,
    host: String,
    of: Of,
    ip: Option<IpAddr>,
    path: String,
    size: (u16, u16),
) -> Result<Response, ApiError> {
    if !SIZES.contains(&size.0) || !SIZES.contains(&size.1) {
        return Err(ApiError::BAD_QUERY);
    }
    let (guard, who, slot) = match caller {
        Caller::Person(user) => {
            let guard = SessionGuard::new(&state, headers)?;
            let who = Who::Session {
                check: guard.session(),
                session_id: user.session_id,
            };
            (Guard::Session(guard), who, None)
        }
        Caller::Key(grant) => {
            let key_id = grant.id;
            let slot = state.key_limits.socket(key_id)?;
            let area = match of {
                Of::Instance { .. } => Area::Shell,
                Of::Host { .. } => Area::HostShell,
            };
            let guard = KeyGuard::new(&state, headers, grant, Some((area, host.clone())))?;
            let who = Who::Key {
                check: guard.check(),
                key_id,
                host_shell_flag: guard.host_shell_flag(),
            };
            (Guard::Key(guard), who, Some(slot))
        }
    };
    let wanted = Wanted {
        who,
        host,
        of,
        ip,
        path,
        size,
    };
    Ok(ws
        .max_message_size(MAX_CLIENT_MESSAGE)
        .max_frame_size(MAX_CLIENT_MESSAGE)
        .on_upgrade(move |socket| async move {
            let _slot = slot;
            guarded(socket, guard, async move |socket| {
                serve(socket, state, wanted).await
            })
            .await
        }))
}

/// Who opened the shell: a person's session or an API key.
enum Who {
    Session {
        check: SessionCheck,
        session_id: i64,
    },
    Key {
        check: KeyCheck,
        key_id: i64,
        host_shell_flag: Arc<AtomicBool>,
    },
}

/// The shell an app asked for.
struct Wanted {
    who: Who,
    /// The host's id, as the app gave it.
    host: String,
    of: Of,
    /// Client IP, for key activity entries.
    ip: Option<IpAddr>,
    /// Request path without query string, for key activity entries.
    path: String,
    /// Columns and rows.
    size: (u16, u16),
}

/// Whose shell it is.
#[derive(Clone)]
enum Of {
    Instance {
        project: Project,
        name: String,
        kind: ShellKind,
        force: bool,
    },
    /// The host's own, for the client at `ip`.
    Host { ip: IpAddr },
}

/// Check, open and relay. `guarded` may drop this at any await.
async fn serve<S>(socket: &mut S, state: AppState, wanted: Wanted)
where
    S: Stream<Item = Result<Message, axum::Error>> + Sink<Message> + Unpin,
{
    let mut log = ShellLog::new(&state, &wanted);
    let host_name = match check(&state, &wanted).await {
        Ok(Some(host_name)) => host_name,
        // The guard sees the same and closes the socket with its reason.
        Ok(None) => return std::future::pending().await,
        Err(e) => {
            if let Who::Key { key_id, .. } = wanted.who {
                crate::keys::activity::note(
                    &state,
                    key_id,
                    crate::keys::activity::Entry {
                        method: "GET".into(),
                        path: wanted.path.clone(),
                        status: e.status.as_u16(),
                        area: Some(shell_area(&wanted.of)),
                        ip: wanted.ip.map(|ip| ip.to_string()),
                    },
                )
                .await;
            }
            let e = rpc::error(e.code, e.message);
            log.close(Ended::Error(e.clone()));
            return refuse(socket, &e).await;
        }
    };
    let (kind, args) = agent_stream(&state, &wanted);
    let stream = match state.registry.open_stream(&wanted.host, kind, args) {
        Ok(stream) => {
            log.open(host_name);
            if let Who::Key { key_id, .. } = wanted.who {
                crate::keys::activity::note(
                    &state,
                    key_id,
                    crate::keys::activity::Entry {
                        method: "OPEN".into(),
                        path: wanted.path.clone(),
                        status: 101,
                        area: Some(shell_area(&wanted.of)),
                        ip: wanted.ip.map(|ip| ip.to_string()),
                    },
                )
                .await;
            }
            stream
        }
        Err(e) => {
            log.close(Ended::Error(e.clone()));
            return refuse(socket, &e).await;
        }
    };
    let limits = Limits {
        ping_every: state.ping_every,
        silence: state.shell_silence,
        idle: match wanted.of {
            Of::Instance { .. } => None,
            Of::Host { .. } => Some(state.host_shell_idle),
        },
    };
    let ended = relay(socket, stream, limits).await;
    if let Who::Key { key_id, .. } = wanted.who {
        log.close_noted = true;
        crate::keys::activity::note(
            &state,
            key_id,
            crate::keys::activity::Entry {
                method: "CLOSE".into(),
                path: wanted.path.clone(),
                status: 200,
                area: Some(shell_area(&wanted.of)),
                ip: wanted.ip.map(|ip| ip.to_string()),
            },
        )
        .await;
    }
    log.close(ended);
}

fn shell_area(of: &Of) -> Area {
    match of {
        Of::Instance { .. } => Area::Shell,
        Of::Host { .. } => Area::HostShell,
    }
}

/// Whether the shell may be opened now: the host's name, or `None` if the
/// session or API key access is gone.
async fn check(state: &AppState, wanted: &Wanted) -> Result<Option<String>, ApiError> {
    // First, so a session that isn't fresh learns nothing about the hosts.
    if matches!(wanted.of, Of::Host { .. }) && !may_open(wanted).await? {
        return Ok(None);
    }
    // In a task of its own: the pool loses the connection of a dropped query.
    let host_name = tokio::spawn({
        let (state, host, of) = (state.clone(), wanted.host.clone(), wanted.of.clone());
        async move {
            match of {
                Of::Instance { project, name, .. } => {
                    target::check(&state, &host, &project, &name).await
                }
                Of::Host { .. } => target::check_host(&state, &host).await,
            }
        }
    })
    .await
    .map_err(ApiError::internal)??;
    // For API keys only, an instance whose expanded config or devices give host
    // access needs `host_shell` as well (fail closed if the read fails).
    if let (
        Who::Key {
            check,
            host_shell_flag,
            ..
        },
        Of::Instance { project, name, .. },
    ) = (&wanted.who, &wanted.of)
    {
        let needs_host = match read::one(&state.registry, &wanted.host, project, name).await {
            Ok(record) => {
                gives_host_access(&record["expanded_config"], &record["expanded_devices"])
            }
            Err(_) => true,
        };
        if needs_host {
            let Some(grant) = check.peek().await? else {
                return Ok(None);
            };
            let now = check.now();
            if !grant.live(now)
                || !grant.sees(&wanted.host)
                || !grant.may(Area::Shell, Level::Write, now)
            {
                return Ok(None);
            }
            if !grant.may(Area::HostShell, Level::Write, now) {
                return Err(ApiError::key_forbidden(Area::HostShell, Level::Write));
            }
            host_shell_flag.store(true, Ordering::Release);
        }
    }
    // Last, so no shell starts for a session or key that has just lost access.
    Ok(may_open(wanted).await?.then_some(host_name))
}

/// Whether the session or key still has access. A person's host shell needs
/// freshness by its row now and not when the request came in.
async fn may_open(wanted: &Wanted) -> Result<bool, ApiError> {
    match &wanted.who {
        Who::Session { check, .. } => match (check.peek().await?, &wanted.of) {
            (None, _) => Ok(false),
            (Some(session), Of::Host { .. }) if !session.fresh => Err(ApiError::REAUTH_REQUIRED),
            (Some(_), _) => Ok(true),
        },
        Who::Key {
            check,
            host_shell_flag,
            ..
        } => {
            let Some(grant) = check.peek().await? else {
                return Ok(false);
            };
            let now = check.now();
            let area = match wanted.of {
                Of::Instance { .. } => Area::Shell,
                Of::Host { .. } => Area::HostShell,
            };
            let ok = grant.live(now)
                && grant.sees(&wanted.host)
                && grant.may(area, Level::Write, now)
                && (!host_shell_flag.load(Ordering::Acquire)
                    || grant.may(Area::HostShell, Level::Write, now));
            Ok(ok)
        }
    }
}

/// The kind and arguments of the agent's stream.
fn agent_stream(state: &AppState, wanted: &Wanted) -> (&'static str, Value) {
    let (cols, rows) = wanted.size;
    let (project, name, kind, force) = match &wanted.of {
        Of::Host { .. } => return ("host.shell", json!({"cols": cols, "rows": rows})),
        Of::Instance {
            project,
            name,
            kind,
            force,
        } => (project, name, kind, force),
    };
    let (kind, mut args) = match kind {
        ShellKind::Exec => {
            let instances = state.instances.list(Some(&wanted.host));
            let oci = instances
                .iter()
                .any(|i| i.project == project.name() && i.name == *name && i.kind == Kind::Oci);
            let shell = if oci { PLAIN_SHELL } else { LOGIN_SHELL };
            let command = ["sh", "-c", shell];
            (
                "incus.exec",
                json!({"command": command, "cols": cols, "rows": rows}),
            )
        }
        ShellKind::Console => (
            "incus.console",
            json!({"cols": cols, "rows": rows, "force": force}),
        ),
        ShellKind::Screen => ("incus.screen", json!({"force": force})),
    };
    args["instance"] = json!(name);
    if !project.is_default() {
        args["project"] = json!(project.name());
    }
    (kind, args)
}

/// A shell in the log: a line at the opening and one at the end, which is when
/// this is dropped, since the end of the session just drops everything.
///
/// It is opened once the agent has been asked: if the link is lost before the
/// answer, nobody knows whether it started. An agent that refuses shows as its
/// error code in the closing line. A host shell that the hub refuses itself has
/// one line, "shell refused".
struct ShellLog {
    of: Of,
    /// The host's id as the app gave it, which can be any text.
    host_id: String,
    session: Option<i64>,
    key: Option<i64>,
    /// Context for noting an API key shell close if `serve` is cancelled by `guarded`.
    key_activity: Option<(AppState, i64, String, Option<String>)>,
    close_noted: bool,
    /// The host's name, and since when.
    opened: Option<(String, Instant)>,
    ended: Option<Ended>,
}

impl ShellLog {
    fn new(state: &AppState, wanted: &Wanted) -> Self {
        let (session, key, key_activity) = match wanted.who {
            Who::Session { session_id, .. } => (Some(session_id), None, None),
            Who::Key { key_id, .. } => (
                None,
                Some(key_id),
                Some((
                    state.clone(),
                    key_id,
                    wanted.path.clone(),
                    wanted.ip.map(|ip| ip.to_string()),
                )),
            ),
        };
        Self {
            of: wanted.of.clone(),
            host_id: wanted.host.clone(),
            session,
            key,
            key_activity,
            close_noted: false,
            opened: None,
            ended: None,
        }
    }

    fn open(&mut self, host: String) {
        let (kind, instance, ip) = self.shell();
        tracing::info!(
            kind,
            host = host.as_str(),
            instance = instance.as_deref(),
            session = self.session,
            key = self.key,
            ip = ip.as_deref(),
            "shell opened"
        );
        self.opened = Some((host, Instant::now()));
    }

    fn close(mut self, ended: Ended) {
        self.ended = Some(ended);
    }

    /// Its kind, its instance (`media/web` outside of `default`) if it is one's, and the client if it is a host's.
    fn shell(&self) -> (&'static str, Option<String>, Option<String>) {
        match &self.of {
            Of::Instance {
                project,
                name,
                kind,
                ..
            } => {
                let kind = match kind {
                    ShellKind::Exec => "exec",
                    ShellKind::Console => "console",
                    ShellKind::Screen => "screen",
                };
                (kind, Some(project.key(name)), None)
            }
            Of::Host { ip } => ("host", None, Some(ip.to_string())),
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
            None if self.key.is_some() => (None, Some("access_ended")),
            None => (None, Some("session_ended")),
        };
        if self.opened.is_some()
            && !self.close_noted
            && let Some((state, key_id, path, ip)) = self.key_activity.take()
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            let area = shell_area(&self.of);
            handle.spawn(async move {
                crate::keys::activity::note(
                    &state,
                    key_id,
                    crate::keys::activity::Entry {
                        method: "CLOSE".into(),
                        path,
                        status: 200,
                        area: Some(area),
                        ip,
                    },
                )
                .await;
            });
        }
        let (kind, instance, ip) = self.shell();
        match &self.opened {
            Some((host, since)) => tracing::info!(
                kind,
                host = host.as_str(),
                instance = instance.as_deref(),
                session = self.session,
                key = self.key,
                ip = ip.as_deref(),
                duration_s = since.elapsed().as_secs(),
                exit,
                error,
                "shell closed"
            ),
            // An instance's is only in the access log.
            None if instance.is_some() => {}
            None => tracing::info!(
                kind,
                host_id = cut(&self.host_id),
                session = self.session,
                key = self.key,
                ip = ip.as_deref(),
                error,
                "shell refused"
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::SystemTime;

    use protocol::{Hello, HubMsg, PROTOCOL_VERSION};
    use tokio::time::timeout;

    use super::*;
    use crate::agents::registry::Attached;
    use crate::agents::streams::tests::{parse, queued};
    use crate::auth::guard::tests::guard_every;
    use crate::auth::session;
    use crate::clock::Clock;
    use crate::error::tests::Sink as Log;
    use crate::events::tests::Stuck;
    use crate::shells::relay::tests::Reader;

    fn web() -> Of {
        Of::Instance {
            project: Project::default(),
            name: "web".into(),
            kind: ShellKind::Exec,
            force: false,
        }
    }

    fn host() -> Of {
        Of::Host {
            ip: "192.0.2.7".parse().unwrap(),
        }
    }

    /// A signed-in session and the online host `h`.
    async fn online() -> (AppState, SessionGuard, Attached) {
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
            current_kernel: None,
            update_enabled: false,
            allow_reboot: false,
            reboot_note: None,
            is_hub_host: false,
            projects: true,
        };
        let link = state.registry.attach("h", hello).unwrap();
        (state, guard, link)
    }

    fn wanted(guard: &SessionGuard, of: Of) -> Wanted {
        Wanted {
            who: Who::Session {
                check: guard.session(),
                session_id: 1,
            },
            host: "h".into(),
            of,
            ip: None,
            path: "/api/v1/hosts/h/shell".into(),
            size: (80, 24),
        }
    }

    const HALF_A_SECOND: Duration = Duration::from_millis(500);

    /// The guard's own check runs beside `serve`, so it can't be what keeps a
    /// shell from starting.
    #[tokio::test]
    async fn no_shell_starts_for_a_session_that_is_gone() {
        for of in [web(), host()] {
            let (state, guard, mut link) = online().await;
            let mut socket = Stuck;
            let served = serve(&mut socket, state.clone(), wanted(&guard, of.clone()));
            assert!(timeout(HALF_A_SECOND, served).await.is_err());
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
            let served = serve(&mut socket, state.clone(), wanted(&guard, of));
            assert!(timeout(HALF_A_SECOND, served).await.is_err());
            assert_eq!(queued(&link.streams, &mut link.stream_outbox), []);
        }
    }

    /// The request was let in with a fresh session: what counts is its row
    /// when the shell would open.
    #[tokio::test]
    async fn a_session_that_went_stale_after_the_request_opens_no_host_shell() {
        let (state, guard, mut link) = online().await;
        sqlx::query("UPDATE sessions SET fresh_until = 0")
            .execute(&state.db)
            .await
            .unwrap();
        let mut client = Reader::default();
        let served = serve(&mut client, state.clone(), wanted(&guard, host()));
        assert!(
            timeout(HALF_A_SECOND, served).await.is_ok(),
            "it was opened"
        );
        let said = client.got[0].to_text().unwrap();
        assert!(said.contains("\"reauth_required\""), "{said}");
        assert_eq!(queued(&link.streams, &mut link.stream_outbox), []);
    }

    /// The first time it is asked it is now, then ten minutes later.
    struct TenMinutesOn(AtomicBool);

    impl Clock for TenMinutesOn {
        fn now(&self) -> SystemTime {
            let asked = self.0.swap(true, Ordering::Relaxed);
            SystemTime::now()
                + if asked {
                    session::FRESH
                } else {
                    Duration::ZERO
                }
        }
    }

    #[tokio::test]
    async fn a_session_that_goes_stale_during_the_checks_opens_no_host_shell() {
        let (state, guard, mut link) = online().await;
        let mut wanted = wanted(&guard, host());
        if let Who::Session { check, .. } = &mut wanted.who {
            *check = check
                .clone()
                .with_clock(TenMinutesOn(AtomicBool::new(false)));
        }
        assert!(may_open(&wanted).await.unwrap(), "it was fresh at first");
        if let Who::Session { check, .. } = &mut wanted.who {
            *check = check
                .clone()
                .with_clock(TenMinutesOn(AtomicBool::new(false)));
        }
        let mut client = Reader::default();
        let served = serve(&mut client, state.clone(), wanted);
        assert!(
            timeout(HALF_A_SECOND, served).await.is_ok(),
            "it was opened"
        );
        let said = client.got[0].to_text().unwrap();
        assert!(said.contains("\"reauth_required\""), "{said}");
        assert_eq!(queued(&link.streams, &mut link.stream_outbox), []);
    }

    /// Not taken for a sign-out, which drops the shell as well.
    #[tokio::test]
    async fn a_panic_is_logged_as_one() {
        let log = Log::default();
        let _guard = tracing::subscriber::set_default(log.subscriber());
        let shell = |fail: bool| async move {
            let mut shell = ShellLog {
                of: web(),
                host_id: "h".into(),
                session: Some(1),
                key: None,
                key_activity: None,
                close_noted: false,
                opened: None,
                ended: None,
            };
            shell.open("homelab".into());
            let relayed = async {
                tokio::task::yield_now().await;
                assert!(!fail, "on purpose");
                std::future::pending::<Ended>().await
            };
            shell.close(relayed.await);
        };
        assert!(tokio::spawn(shell(true)).await.unwrap_err().is_panic());
        let dropped = timeout(Duration::from_millis(50), shell(false)).await;
        assert!(dropped.is_err());
        let log = log.text();
        let closed: Vec<_> = log.lines().filter(|l| l.contains("shell closed")).collect();
        assert_eq!(closed.len(), 2, "{log}");
        assert!(closed[0].contains("error=\"internal\""), "{log}");
        assert!(closed[1].contains("error=\"session_ended\""), "{log}");
    }
}
