//! The app's event stream: `GET /api/v1/events` (WebSocket). One JSON text
//! message per event, see [`AppEvent`]. Nothing is replayed: the app connects
//! first, then reads the lists, and applies events on top.

use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde::Serialize;
use serde_json::Value;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::broadcast::{self, Receiver, Sender};
use tokio::time::{Instant, MissedTickBehavior, interval_at};
use utoipa::ToSchema;

use crate::agents::registry::HubEvent;
use crate::app::AppState;
use crate::auth::extract::AuthUser;
use crate::error::ApiError;
use crate::hosts::status::HostStatus;
use crate::instances::model::InstanceSummary;
use crate::jobs::Job;

/// How often the hub pings an app socket, so idle proxies keep it open.
pub const PING_EVERY: Duration = Duration::from_secs(20);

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
    #[serde(rename = "host.status")]
    HostStatus { host_id: String, status: HostStatus },
    /// The host was deleted.
    #[serde(rename = "host.removed")]
    HostRemoved { host_id: String },
    /// The agent's latest `host.info` data, as Incus gives it.
    #[serde(rename = "host.stats")]
    HostStats {
        host_id: String,
        #[schema(value_type = Object)]
        data: Value,
    },
    /// An instance appeared or changed (including `stale` flipping).
    #[serde(rename = "instance.updated")]
    InstanceUpdated { instance: InstanceSummary },
    /// An instance is gone.
    #[serde(rename = "instance.removed")]
    InstanceRemoved { host_id: String, name: String },
    /// A job started or ended (same shape as `GET /jobs/{id}`).
    #[serde(rename = "job.updated")]
    JobUpdated { job: Job },
    /// The client was too slow and missed events: read the lists again.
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

/// The hub's own events (what the app sees), from `HubEvent`. Raw Incus
/// events stay inside the hub.
fn from_hub(event: HubEvent) -> Option<AppEvent> {
    match event {
        HubEvent::HostStatus { host_id, status } => Some(AppEvent::HostStatus { host_id, status }),
        HubEvent::HostRemoved { host_id } => Some(AppEvent::HostRemoved { host_id }),
        HubEvent::HostStats { host_id, data } => Some(AppEvent::HostStats { host_id, data }),
        HubEvent::IncusEvent { .. } => None,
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

/// `GET /api/v1/events`: upgrade to a WebSocket that pushes [`AppEvent`]s.
///
/// Auth is the usual `AuthUser` (a bearer token, or the session cookie whose
/// `Origin` must be `public_origin`). Browsers always send an `Origin` on a
/// WebSocket, so a cookie request without one is refused too: `403 csrf`.
#[utoipa::path(
    get,
    path = "/api/v1/events",
    operation_id = "connectEvents",
    summary = "Event stream (WebSocket)",
    tag = "events",
    security(("bearer" = []), ("cookie" = [])),
    responses(
        (status = 101, description = "Switching protocols: a WebSocket that sends one JSON text \
            message per `AppEvent`, and pings every 20 s. Messages from the client are ignored \
            (at most 4 KiB; more closes the socket)."),
        (status = 400, description = "Not a WebSocket upgrade", body = crate::error::ErrorResponse),
        (status = 401, description = "Not signed in", body = crate::error::ErrorResponse),
        (status = 403, description = "Cookie without the right Origin", body = crate::error::ErrorResponse),
    ),
)]
async fn events(
    State(state): State<AppState>,
    _user: AuthUser,
    headers: HeaderMap,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<Response, ApiError> {
    let cookie_auth = !headers.contains_key(header::AUTHORIZATION);
    if cookie_auth && !headers.contains_key(header::ORIGIN) {
        return Err(ApiError::CSRF);
    }
    let Ok(ws) = ws else {
        return Err(ApiError::NOT_WEBSOCKET);
    };
    // Subscribe before the upgrade completes, so nothing in between is missed.
    let feed = Feed {
        hub: state.registry.subscribe(),
        changes: state.changes.subscribe(),
    };
    Ok(ws
        .max_message_size(MAX_CLIENT_MESSAGE)
        .max_frame_size(MAX_CLIENT_MESSAGE)
        .on_upgrade(move |socket| run(socket, feed))
        .into_response())
}

/// Push events and pings until the client goes or sends something too big.
async fn run(mut socket: WebSocket, mut feed: Feed) {
    let mut ping = interval_at(Instant::now() + PING_EVERY, PING_EVERY);
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            event = feed.next() => {
                let Some(event) = event else { return };
                let text = serde_json::to_string(&event).expect("events serialize");
                if socket.send(Message::text(text)).await.is_err() {
                    return;
                }
            }
            _ = ping.tick() => {
                if socket.send(Message::Ping(Vec::new().into())).await.is_err() {
                    return;
                }
            }
            frame = socket.recv() => match frame {
                // Whatever the app says is ignored; a message over the limit
                // is an error here and ends the socket.
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return,
                Some(Ok(_)) => {}
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
            name: "a".into(),
        };
        assert_eq!(
            serde_json::to_value(&event).unwrap(),
            json!({"type": "instance.removed", "host_id": "h", "name": "a"})
        );
        assert_eq!(
            serde_json::to_value(AppEvent::Resync).unwrap(),
            json!({"type": "resync"})
        );
    }
}
