//! The app's event stream: `GET /api/v1/events` (WebSocket). One JSON text
//! message per event, see [`AppEvent`]. Nothing is replayed: the app connects
//! first, then reads the lists, and applies events on top.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{Message, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use serde::Serialize;
use serde_json::Value;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::broadcast::{self, Receiver, Sender};
use tokio::sync::watch;
use tokio::time::{Instant, MissedTickBehavior, interval_at};
use utoipa::ToSchema;

use crate::agents::registry::HubEvent;
use crate::app::AppState;
use crate::auth::guard::{Guard, KeyGuard, SessionGuard, app_socket, guarded};
use crate::auth::session::unix;
use crate::clock::Clock;
use crate::error::ApiError;
use crate::hosts::status::HostStatus;
use crate::instances::model::InstanceSummary;
use crate::jobs::{self, Job};
use crate::keys::access::{Area, KeyGrant, KeyHosts, Level};
use crate::keys::extract::Caller;
use crate::projects::{AllProjects, DEFAULT, Project};
use crate::updates::{RolloutSummary, UpdateRunSummary};

/// How often the hub pings an app socket, so idle proxies keep it open.
pub const PING_EVERY: Duration = Duration::from_secs(20);

/// How long one send may take. A client that does not read (a zero TCP window)
/// would otherwise hold its task for as long as the connection lives.
pub const SEND_TIMEOUT: Duration = Duration::from_secs(2 * PING_EVERY.as_secs());

/// The largest message an app may send (all of them are ignored).
pub const MAX_CLIENT_MESSAGE: usize = 4096;

/// Capacity of the broadcast channels. A client that falls this far behind
/// gets `resync`.
const CAPACITY: usize = 1024;

/// A message to the app.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(tag = "type")]
pub enum AppEvent {
    /// A host's status changed (same shape as `status` in `GET /hosts`).
    #[schema(title = "HostStatus")]
    #[serde(rename = "host.status")]
    HostStatus { host_id: String, status: HostStatus },
    /// The host was deleted.
    #[schema(title = "HostRemoved")]
    #[serde(rename = "host.removed")]
    HostRemoved { host_id: String },
    /// The agent's latest `host.info` data, as Incus gives it.
    #[schema(title = "HostStats")]
    #[serde(rename = "host.stats")]
    HostStats {
        host_id: String,
        #[schema(value_type = Object)]
        data: Value,
    },
    /// An instance appeared or changed (including `stale` flipping).
    #[schema(title = "InstanceUpdated")]
    #[serde(rename = "instance.updated")]
    InstanceUpdated { instance: InstanceSummary },
    /// Something about an instance changed on its host (its state, config or
    /// snapshots): read what is on screen again.
    #[schema(title = "InstanceChanged")]
    #[serde(rename = "instance.changed")]
    InstanceChanged {
        host_id: String,
        #[schema(required = false)]
        project: String,
        name: String,
    },
    /// An instance is gone.
    #[schema(title = "InstanceRemoved")]
    #[serde(rename = "instance.removed")]
    InstanceRemoved {
        host_id: String,
        #[schema(required = false)]
        project: String,
        name: String,
    },
    /// A volume, bucket or pool of a host changed: read its storage again.
    #[schema(title = "StorageChanged")]
    #[serde(rename = "storage.changed")]
    StorageChanged { host_id: String },
    /// A network of a host changed: read its networks again.
    #[schema(title = "NetworksChanged")]
    #[serde(rename = "networks.changed")]
    NetworksChanged { host_id: String },
    /// A project of a host was made, changed or deleted: read its projects again.
    #[schema(title = "ProjectsChanged")]
    #[serde(rename = "projects.changed")]
    ProjectsChanged { host_id: String },
    /// A profile of a host was made, changed, renamed or deleted: read its
    /// profiles again.
    #[schema(title = "ProfilesChanged")]
    #[serde(rename = "profiles.changed")]
    ProfilesChanged { host_id: String },
    /// An image or an image alias of a host was made, changed or deleted: read
    /// the images it keeps again.
    #[schema(title = "LocalImagesChanged")]
    #[serde(rename = "local_images.changed")]
    LocalImagesChanged { host_id: String },
    /// A job started, got on or ended (same shape as `GET /jobs/{id}`).
    #[schema(title = "JobUpdated")]
    #[serde(rename = "job.updated")]
    JobUpdated { job: Job },
    /// A host's update check status changed (refresh `GET /updates`).
    #[schema(title = "UpdateStatus")]
    #[serde(rename = "update.status")]
    UpdateStatus { host_id: String },
    /// A host update or rollback run changed state.
    #[schema(title = "UpdateRun")]
    #[serde(rename = "update.run")]
    UpdateRun { run: UpdateRunSummary },
    /// New log output appended to an update or rollback run.
    #[schema(title = "UpdateLog")]
    #[serde(rename = "update.log")]
    UpdateLog {
        run_id: String,
        host_id: String,
        chunk: String,
    },
    /// A multi-host update rollout started, advanced, or ended.
    #[schema(title = "UpdateRollout")]
    #[serde(rename = "update.rollout")]
    UpdateRollout { rollout: RolloutSummary },
    /// The client was too slow and missed events: read the lists again.
    #[schema(title = "Resync")]
    #[serde(rename = "resync")]
    Resync,
}

/// The channel for changes the hub itself makes (jobs and the instance cache).
pub fn channel() -> Sender<AppEvent> {
    broadcast::channel(CAPACITY).0
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/v1/events", get(events))
}

/// The action and the source of a raw Incus lifecycle event. Reads (`...-retrieved`) change nothing, and passing them on would
/// make a page that reads on every change loop.
fn change(data: &Value) -> Option<(&str, &str)> {
    if data["type"] != "lifecycle" {
        return None;
    }
    let event = &data["metadata"];
    let action = event["action"].as_str()?;
    if action.ends_with("-retrieved") {
        return None;
    }
    Some((action, event["source"].as_str().unwrap_or_default()))
}

/// The instance a raw Incus event says something about: its own changes and
/// those of its snapshots. Its project and name.
fn changed_instance(data: &Value) -> Option<(String, String)> {
    let (_, source) = change(data)?;
    let path = source.split_once('?').map_or(source, |(path, _)| path);
    let name = path.strip_prefix("/1.0/instances/")?.split('/').next()?;
    (!name.is_empty()).then(|| (Project::of(data).name().to_owned(), name.to_owned()))
}

/// What the app hears of a raw Incus event.
fn from_incus(host_id: String, data: &Value) -> Option<AppEvent> {
    let (action, _) = change(data)?;
    if action.starts_with("storage-") {
        Some(AppEvent::StorageChanged { host_id })
    } else if action.starts_with("network-") {
        Some(AppEvent::NetworksChanged { host_id })
    } else if action.starts_with("project-") {
        Some(AppEvent::ProjectsChanged { host_id })
    } else if action.starts_with("profile-") {
        Some(AppEvent::ProfilesChanged { host_id })
    } else if action.starts_with("image-") {
        Some(AppEvent::LocalImagesChanged { host_id })
    } else {
        changed_instance(data).map(|(project, name)| AppEvent::InstanceChanged {
            host_id,
            project,
            name,
        })
    }
}

/// The hub's own events (what the app sees), from `HubEvent`. Raw Incus
/// events stay inside the hub.
fn from_hub(event: HubEvent) -> Option<AppEvent> {
    match event {
        HubEvent::HostStatus { host_id, status } => Some(AppEvent::HostStatus { host_id, status }),
        HubEvent::HostRemoved { host_id } => Some(AppEvent::HostRemoved { host_id }),
        HubEvent::HostStats { host_id, data } => Some(AppEvent::HostStats { host_id, data }),
        HubEvent::IncusEvent { host_id, data } => from_incus(host_id, &data),
    }
}

/// One client's view of both broadcast channels.
struct Feed {
    hub: Receiver<HubEvent>,
    changes: Receiver<AppEvent>,
}

impl Feed {
    /// The next message for the client; `None` when the hub is shutting down.
    /// A receiver that lagged gives `Resync` (once per lag) and then carries on.
    async fn next(&mut self) -> Option<AppEvent> {
        loop {
            tokio::select! {
                event = self.hub.recv() => match event {
                    Ok(event) => {
                        if let Some(event) = from_hub(event) {
                            return Some(event);
                        }
                    }
                    Err(RecvError::Lagged(_)) => return Some(AppEvent::Resync),
                    Err(RecvError::Closed) => return None,
                },
                event = self.changes.recv() => match event {
                    Ok(event) => return Some(event),
                    Err(RecvError::Lagged(_)) => return Some(AppEvent::Resync),
                    Err(RecvError::Closed) => return None,
                },
            }
        }
    }
}

impl AppEvent {
    /// The project of the instance that it is about.
    fn project(&self) -> Option<&str> {
        match self {
            AppEvent::InstanceUpdated { instance } => Some(&instance.project),
            AppEvent::InstanceChanged { project, .. }
            | AppEvent::InstanceRemoved { project, .. } => Some(project),
            _ => None,
        }
    }
}

/// Whether `event` may be sent to an API key with `grant` at `now`.
pub fn visible(event: &AppEvent, grant: &KeyGrant, now: i64) -> bool {
    match event {
        AppEvent::HostStatus { host_id, .. }
        | AppEvent::HostRemoved { host_id }
        | AppEvent::HostStats { host_id, .. } => {
            grant.may(Area::Hosts, Level::Read, now) && grant.sees(host_id)
        }
        AppEvent::InstanceUpdated { instance } => {
            grant.may(Area::Instances, Level::Read, now)
                && grant.sees_instance(&instance.host_id, &instance.project)
        }
        AppEvent::InstanceChanged {
            host_id, project, ..
        }
        | AppEvent::InstanceRemoved {
            host_id, project, ..
        } => grant.may(Area::Instances, Level::Read, now) && grant.sees_instance(host_id, project),
        // No key may use the endpoints of storage, networks, projects,
        // profiles and the images a host keeps.
        AppEvent::StorageChanged { .. }
        | AppEvent::NetworksChanged { .. }
        | AppEvent::ProjectsChanged { .. }
        | AppEvent::ProfilesChanged { .. }
        | AppEvent::LocalImagesChanged { .. } => false,
        AppEvent::JobUpdated { job } => jobs::area(&job.kind).is_some_and(|area| {
            let project = job.project.as_deref().unwrap_or(DEFAULT);
            grant.may(area, Level::Read, now) && grant.sees_instance(&job.host_id, project)
        }),
        AppEvent::UpdateStatus { host_id } | AppEvent::UpdateLog { host_id, .. } => {
            grant.may(Area::Updates, Level::Read, now) && grant.sees(host_id)
        }
        AppEvent::UpdateRun { run } => {
            grant.may(Area::Updates, Level::Read, now) && grant.sees(&run.host_id)
        }
        AppEvent::UpdateRollout { .. } => {
            grant.may(Area::Updates, Level::Read, now) && matches!(grant.hosts, KeyHosts::All)
        }
        AppEvent::Resync => true,
    }
}

fn has_any_event_area(grant: &KeyGrant, now: i64) -> bool {
    grant.may(Area::Hosts, Level::Read, now)
        || grant.may(Area::Instances, Level::Read, now)
        || grant.may(Area::Updates, Level::Read, now)
}

/// `GET /api/v1/events`: upgrade to a WebSocket that pushes [`AppEvent`]s.
///
/// Accepts a person's session (a bearer token, or the session cookie whose
/// `Origin` must be `public_origin`; a cookie request without an `Origin` is
/// refused with `403 csrf`) or a live API key that has at least one of
/// `hosts`, `instances` or `updates` at `read` or above (`403 key_forbidden`
/// otherwise).
#[utoipa::path(
    get,
    path = "/api/v1/events",
    operation_id = "connectEvents",
    summary = "Event stream (WebSocket)",
    tag = "events",
    security(("bearer" = []), ("cookie" = [])),
    params(AllProjects),
    responses(
        (status = 101, description = "Switching protocols: a WebSocket that sends one JSON text \
            message per `AppEvent`, and pings every 20 s. Messages from the client are ignored \
            (at most 4 KiB; more closes the socket)."),
        (status = 400, description = "Not a WebSocket upgrade", body = crate::error::ErrorResponse),
        (status = 401, description = "Not signed in", body = crate::error::ErrorResponse),
        (status = 403, description = "Cookie without the right Origin, or API key with no event area", body = crate::error::ErrorResponse),
    ),
)]
async fn events(
    State(state): State<AppState>,
    caller: Caller,
    Query(all): Query<AllProjects>,
    headers: HeaderMap,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<Response, ApiError> {
    if let Caller::Key(grant) = &caller
        && !has_any_event_area(grant, unix(state.clock.now()))
    {
        return Err(ApiError::KEY_FORBIDDEN);
    }
    let ws = app_socket(&headers, ws)?;
    let (guard, grant, slot) = match caller {
        Caller::Person(_) => (
            Guard::Session(SessionGuard::new(&state, &headers)?),
            None,
            None,
        ),
        Caller::Key(grant) => {
            let slot = state.key_limits.socket(grant.id)?;
            let key_guard = KeyGuard::new(&state, &headers, grant, None)?;
            let rx = key_guard.grant();
            (Guard::Key(key_guard), Some(rx), Some(slot))
        }
    };
    // Subscribe before the upgrade completes, so nothing in between is missed.
    let feed = Feed {
        hub: state.registry.subscribe(),
        changes: state.changes.subscribe(),
    };
    let clock = state.clock.clone();
    let ping_every = state.ping_every;
    Ok(ws
        .max_message_size(MAX_CLIENT_MESSAGE)
        .max_frame_size(MAX_CLIENT_MESSAGE)
        .on_upgrade(move |socket| async move {
            let _slot = slot;
            guarded(socket, guard, async move |socket| {
                run(socket, feed, grant, all, clock, ping_every).await
            })
            .await
        })
        .into_response())
}

async fn grant_changed(grant: &mut Option<watch::Receiver<KeyGrant>>) -> Option<()> {
    match grant {
        Some(rx) => rx.changed().await.ok(),
        None => std::future::pending().await,
    }
}

/// Push events and pings until the client goes, sends something too big or
/// does not take a message within [`SEND_TIMEOUT`].
async fn run<S>(
    socket: &mut S,
    mut feed: Feed,
    mut grant: Option<watch::Receiver<KeyGrant>>,
    all: AllProjects,
    clock: Arc<dyn Clock>,
    ping_every: Duration,
) where
    S: Stream<Item = Result<Message, axum::Error>> + Sink<Message> + Unpin,
{
    let mut ping = interval_at(Instant::now() + ping_every, ping_every);
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            changed = grant_changed(&mut grant) => {
                if changed.is_none() {
                    return std::future::pending().await;
                }
                let text = serde_json::to_string(&AppEvent::Resync).expect("events serialize");
                if !send(socket, Message::text(text)).await {
                    return;
                }
            }
            event = feed.next() => {
                let Some(event) = event else { return };
                if !event.project().is_none_or(|project| all.shows(project)) {
                    continue;
                }
                if let Some(rx) = &grant {
                    let current = rx.borrow().clone();
                    if !visible(&event, &current, unix(clock.now())) {
                        continue;
                    }
                }
                let text = serde_json::to_string(&event).expect("events serialize");
                if !send(socket, Message::text(text)).await {
                    return;
                }
            }
            _ = ping.tick() => {
                if !send(socket, Message::Ping(Vec::new().into())).await {
                    return;
                }
            }
            frame = socket.next() => match frame {
                // Whatever the app says is ignored; a message over the limit
                // is an error here and ends the socket.
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return,
                Some(Ok(_)) => {}
            },
        }
    }
}

/// `true` if the client took the message in time.
async fn send<S: Sink<Message> + Unpin>(socket: &mut S, message: Message) -> bool {
    matches!(
        tokio::time::timeout(SEND_TIMEOUT, socket.send(message)).await,
        Ok(Ok(()))
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;
    use std::pin::Pin;
    use std::task::{Context, Poll};

    /// A lifecycle event as the agent forwards it.
    fn lifecycle(action: &str, source: &str) -> Value {
        json!({
            "type": "lifecycle",
            "project": "default",
            "metadata": {"action": action, "source": source},
        })
    }

    fn in_project(project: &str, name: &str) -> Option<(String, String)> {
        Some((project.into(), name.into()))
    }

    #[test]
    fn snapshot_event_names_its_instance() {
        let e = lifecycle(
            "instance-snapshot-created",
            "/1.0/instances/web/snapshots/snap0",
        );
        assert_eq!(changed_instance(&e), in_project("default", "web"));
    }

    #[test]
    fn instance_event_ignores_query() {
        let e = lifecycle("instance-started", "/1.0/instances/web?project=default");
        assert_eq!(changed_instance(&e), in_project("default", "web"));
        // Older events have no project at all.
        let mut e = lifecycle("instance-started", "/1.0/instances/web");
        e.as_object_mut().unwrap().remove("project");
        assert_eq!(changed_instance(&e), in_project("default", "web"));
    }

    #[test]
    fn instance_event_names_its_project() {
        let mut e = lifecycle("instance-started", "/1.0/instances/web?project=media");
        e["project"] = json!("media");
        assert_eq!(changed_instance(&e), in_project("media", "web"));
    }

    #[test]
    fn other_events_change_no_instance() {
        let mut operation = lifecycle("instance-started", "/1.0/instances/web");
        operation["type"] = json!("operation");
        for e in [
            lifecycle("network-updated", "/1.0/networks/br0"),
            lifecycle("instance-console-retrieved", "/1.0/instances/web/console"),
            lifecycle("instance-created", "/1.0/instances/"),
            json!({"type": "lifecycle", "metadata": {"action": "instance-started"}}),
            operation,
        ] {
            assert_eq!(changed_instance(&e), None, "{e}");
        }
    }

    fn app_event(data: Value) -> Option<AppEvent> {
        from_hub(HubEvent::IncusEvent {
            host_id: "h".into(),
            data,
        })
    }

    #[test]
    fn image_events_are_passed_on() {
        let images = Some(AppEvent::LocalImagesChanged {
            host_id: "h".into(),
        });
        for action in ["image-created", "image-deleted", "image-alias-renamed"] {
            let e = lifecycle(action, "/1.0/images/abc");
            assert_eq!(app_event(e), images, "{action}");
        }
        // Another server reading one changes nothing.
        let read = lifecycle("image-retrieved", "/1.0/images/abc");
        assert_eq!(app_event(read), None);
    }

    #[test]
    fn storage_and_network_events_are_passed_on() {
        let storage = Some(AppEvent::StorageChanged {
            host_id: "h".into(),
        });
        for action in [
            "storage-volume-created",
            "storage-bucket-key-deleted",
            "storage-pool-updated",
        ] {
            let e = lifecycle(action, "/1.0/storage-pools/default");
            assert_eq!(app_event(e), storage, "{action}");
        }
        assert_eq!(
            app_event(lifecycle("network-updated", "/1.0/networks/br0")),
            Some(AppEvent::NetworksChanged {
                host_id: "h".into()
            })
        );
        assert_eq!(
            app_event(lifecycle("project-updated", "/1.0/projects/media")),
            Some(AppEvent::ProjectsChanged {
                host_id: "h".into()
            })
        );
        assert_eq!(
            app_event(lifecycle("profile-renamed", "/1.0/profiles/web")),
            Some(AppEvent::ProfilesChanged {
                host_id: "h".into()
            })
        );
        for action in [
            "storage-volume-backup-retrieved",
            "network-retrieved",
            "profile-retrieved",
        ] {
            assert_eq!(app_event(lifecycle(action, "/1.0/x")), None, "{action}");
        }
        let mut e = lifecycle("storage-volume-created", "/1.0/x");
        e["project"] = json!("other");
        assert_eq!(app_event(e), storage);
    }

    /// A client that never reads: nothing arrives and nothing can be sent.
    pub(crate) struct Stuck;

    impl Stream for Stuck {
        type Item = Result<Message, axum::Error>;
        fn poll_next(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            Poll::Pending
        }
    }

    impl Sink<Message> for Stuck {
        type Error = axum::Error;
        fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
            Poll::Pending
        }
        fn start_send(self: Pin<&mut Self>, _: Message) -> Result<(), Self::Error> {
            unreachable!("never ready")
        }
        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
            Poll::Pending
        }
        fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
            Poll::Pending
        }
    }

    #[tokio::test(start_paused = true)]
    async fn client_that_does_not_read_is_dropped() {
        let (_hub_tx, hub) = broadcast::channel(8);
        let (changes_tx, changes) = broadcast::channel(8);
        changes_tx.send(AppEvent::Resync).unwrap();
        let started = Instant::now();
        // The socket is stuck on the first send; `run` must give up by itself.
        tokio::time::timeout(
            SEND_TIMEOUT * 2,
            run(
                &mut Stuck,
                Feed { hub, changes },
                None,
                AllProjects::default(),
                Arc::new(crate::clock::SystemClock),
                PING_EVERY,
            ),
        )
        .await
        .expect("run gave up on a client that does not read");
        assert!(started.elapsed() >= SEND_TIMEOUT);
    }

    fn host_removed(id: &str) -> HubEvent {
        HubEvent::HostRemoved {
            host_id: id.to_owned(),
        }
    }

    #[tokio::test]
    async fn lagging_client_gets_one_resync_then_carries_on() {
        let (hub_tx, hub) = broadcast::channel(2);
        let (changes_tx, changes) = broadcast::channel(2);
        let mut feed = Feed { hub, changes };
        for i in 0..5 {
            hub_tx.send(host_removed(&format!("h{i}"))).unwrap();
        }
        assert_eq!(feed.next().await, Some(AppEvent::Resync));
        // The two newest survived.
        for id in ["h3", "h4"] {
            assert_eq!(
                feed.next().await,
                Some(AppEvent::HostRemoved { host_id: id.into() })
            );
        }
        // And the other channel is still live.
        changes_tx
            .send(AppEvent::InstanceRemoved {
                host_id: "h".into(),
                project: "default".into(),
                name: "a".into(),
            })
            .unwrap();
        assert!(matches!(
            feed.next().await,
            Some(AppEvent::InstanceRemoved { .. })
        ));
    }

    #[tokio::test]
    async fn raw_incus_events_are_not_forwarded() {
        let (hub_tx, hub) = broadcast::channel(8);
        let (_changes_tx, changes) = broadcast::channel(8);
        let mut feed = Feed { hub, changes };
        hub_tx
            .send(HubEvent::IncusEvent {
                host_id: "h".into(),
                data: json!({"type": "lifecycle"}),
            })
            .unwrap();
        hub_tx.send(host_removed("h")).unwrap();
        assert_eq!(
            feed.next().await,
            Some(AppEvent::HostRemoved {
                host_id: "h".into()
            })
        );
    }

    #[test]
    fn events_serialise_with_dotted_types() {
        let event = AppEvent::InstanceRemoved {
            host_id: "h".into(),
            project: "default".into(),
            name: "a".into(),
        };
        assert_eq!(
            serde_json::to_value(&event).unwrap(),
            json!({"type": "instance.removed", "host_id": "h", "project": "default", "name": "a"})
        );
        assert_eq!(
            serde_json::to_value(AppEvent::Resync).unwrap(),
            json!({"type": "resync"})
        );
    }

    #[test]
    fn visible_matches_area_and_host() {
        use std::collections::BTreeSet;

        use crate::instances::model::Kind;
        use crate::keys::access::{Permissions, ReadLevel};
        use crate::updates::{RolloutState, UpdateRunKind, UpdateRunState, UpdateScope};

        const NOW: i64 = 1_700_000_000;

        let grant = |hosts: KeyHosts, permissions: Permissions| KeyGrant {
            id: 1,
            name: "k".into(),
            enabled: true,
            expires_at: NOW + 86_400,
            hosts,
            permissions,
            host_shell_until: None,
        };
        let only_a = || KeyHosts::Only(BTreeSet::from(["host-a".to_owned()]));
        let only_b = || KeyHosts::Only(BTreeSet::from(["host-b".to_owned()]));
        let with_area = |area: Area| {
            let mut p = Permissions::default();
            match area {
                Area::Hosts => p.hosts = ReadLevel::Read,
                Area::Instances => p.instances = Level::Read,
                Area::Updates => p.updates = Level::Read,
                _ => unreachable!(),
            }
            p
        };
        let without_area = |area: Area| {
            let mut p = Permissions {
                hosts: ReadLevel::Read,
                instances: Level::Write,
                settings: ReadLevel::Read,
                logs: ReadLevel::Read,
                system_logs: ReadLevel::Read,
                snippets: Level::Write,
                updates: Level::Write,
                delete: true,
                shell: true,
            };
            match area {
                Area::Hosts => p.hosts = ReadLevel::None,
                Area::Instances => p.instances = Level::None,
                Area::Updates => p.updates = Level::None,
                _ => unreachable!(),
            }
            p
        };

        let cases: Vec<(&str, AppEvent, Option<Area>, bool)> = vec![
            (
                "host.status",
                AppEvent::HostStatus {
                    host_id: "host-a".into(),
                    status: HostStatus::Online,
                },
                Some(Area::Hosts),
                false,
            ),
            (
                "host.removed",
                AppEvent::HostRemoved {
                    host_id: "host-a".into(),
                },
                Some(Area::Hosts),
                false,
            ),
            (
                "host.stats",
                AppEvent::HostStats {
                    host_id: "host-a".into(),
                    data: json!({}),
                },
                Some(Area::Hosts),
                false,
            ),
            (
                "instance.updated",
                AppEvent::InstanceUpdated {
                    instance: InstanceSummary {
                        host_id: "host-a".into(),
                        host_name: "phone-1".into(),
                        project: "default".into(),
                        name: "web".into(),
                        kind: Kind::Container,
                        status: "Running".into(),
                        ipv4: vec![],
                        networks: vec![],
                        image: None,
                        previous_of: None,
                        new_for: None,
                        stale: false,
                    },
                },
                Some(Area::Instances),
                false,
            ),
            (
                "instance.changed",
                AppEvent::InstanceChanged {
                    host_id: "host-a".into(),
                    project: "default".into(),
                    name: "web".into(),
                },
                Some(Area::Instances),
                false,
            ),
            (
                "instance.removed",
                AppEvent::InstanceRemoved {
                    host_id: "host-a".into(),
                    project: "default".into(),
                    name: "web".into(),
                },
                Some(Area::Instances),
                false,
            ),
            (
                "job.updated (instance.action)",
                AppEvent::JobUpdated {
                    job: Job::dummy("instance.action", "host-a"),
                },
                Some(Area::Instances),
                false,
            ),
            (
                "job.updated (host.reboot)",
                AppEvent::JobUpdated {
                    job: Job::dummy("host.reboot", "host-a"),
                },
                Some(Area::Updates),
                false,
            ),
            (
                "update.status",
                AppEvent::UpdateStatus {
                    host_id: "host-a".into(),
                },
                Some(Area::Updates),
                false,
            ),
            (
                "update.run",
                AppEvent::UpdateRun {
                    run: UpdateRunSummary {
                        id: "r1".into(),
                        host_id: "host-a".into(),
                        rollout_id: None,
                        kind: UpdateRunKind::Update,
                        scope: Some(UpdateScope::All),
                        state: UpdateRunState::Running,
                        previous_system: None,
                        target_system: None,
                        message: None,
                        started_at: NOW,
                        finished_at: None,
                        by_key: false,
                    },
                },
                Some(Area::Updates),
                false,
            ),
            (
                "update.log",
                AppEvent::UpdateLog {
                    run_id: "r1".into(),
                    host_id: "host-a".into(),
                    chunk: "ok\n".into(),
                },
                Some(Area::Updates),
                false,
            ),
            (
                "update.rollout",
                AppEvent::UpdateRollout {
                    rollout: RolloutSummary {
                        id: "ro1".into(),
                        scope: UpdateScope::All,
                        state: RolloutState::Running,
                        host_ids: vec!["host-a".into()],
                        current_index: 0,
                        message: None,
                        started_at: NOW,
                        finished_at: None,
                        by_key: false,
                    },
                },
                Some(Area::Updates),
                true,
            ),
            ("resync", AppEvent::Resync, None, false),
        ];
        // Kinds and events that no key may have, whatever it is allowed.
        let everything = grant(
            KeyHosts::All,
            Permissions {
                hosts: ReadLevel::Read,
                instances: Level::Write,
                settings: ReadLevel::Read,
                logs: ReadLevel::Read,
                system_logs: ReadLevel::Read,
                snippets: Level::Write,
                updates: Level::Write,
                delete: true,
                shell: true,
            },
        );
        for event in [
            AppEvent::StorageChanged {
                host_id: "host-a".into(),
            },
            AppEvent::NetworksChanged {
                host_id: "host-a".into(),
            },
            AppEvent::ProjectsChanged {
                host_id: "host-a".into(),
            },
            AppEvent::ProfilesChanged {
                host_id: "host-a".into(),
            },
            AppEvent::LocalImagesChanged {
                host_id: "host-a".into(),
            },
            AppEvent::JobUpdated {
                job: Job::dummy("volume.create", "host-a"),
            },
        ] {
            assert!(!visible(&event, &everything, NOW), "{event:?}");
        }

        for (label, event, area, needs_all_hosts) in cases {
            match area {
                None => {
                    assert!(
                        visible(&event, &grant(only_b(), Permissions::default()), NOW),
                        "{label} should always pass"
                    );
                }
                Some(area) => {
                    let ok_hosts = if needs_all_hosts {
                        KeyHosts::All
                    } else {
                        only_a()
                    };
                    assert!(
                        visible(&event, &grant(ok_hosts, with_area(area)), NOW),
                        "{label}: expected visible with {area:?} on allowed host"
                    );
                    assert!(
                        !visible(&event, &grant(KeyHosts::All, without_area(area)), NOW),
                        "{label}: expected hidden without {area:?}"
                    );
                    assert!(
                        !visible(&event, &grant(only_b(), with_area(area)), NOW),
                        "{label}: expected hidden on another host"
                    );
                    if needs_all_hosts {
                        assert!(
                            !visible(&event, &grant(only_a(), with_area(area)), NOW),
                            "{label}: expected hidden without all_hosts"
                        );
                    }
                }
            }
        }
    }
}
