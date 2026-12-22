//! A fake Incus behind a hand-rolled agent, and a hub with one host on it.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::StatusCode;
use futures_util::StreamExt;
use protocol::{AgentMsg, HubMsg};
use serde_json::{Value, json};
use server::instances::cache;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

use super::hub::{Hub, TestAgent};
use super::tls::AgentCert;

pub const FIXTURE: &str = include_str!("../fixtures/instances_recursion2.json");
/// A refresh period too long to matter, so tests see only the refreshes they cause.
pub const NEVER: Duration = Duration::from_secs(3600);

#[derive(Debug, Clone)]
pub struct Call {
    pub method: String,
    pub path: String,
    pub body: Value,
    /// Asked for as text, not JSON.
    pub text: bool,
}

/// The agent end, answering every `incus.request` from `handler` (which gives
/// the HTTP status and Incus's body) and pushing events given to it.
pub struct Fake {
    pub calls: Arc<Mutex<Vec<Call>>>,
    pub events: mpsc::UnboundedSender<Value>,
}

impl Fake {
    pub fn new(
        mut agent: TestAgent,
        mut handler: impl FnMut(&Call) -> (u16, Value) + Send + 'static,
    ) -> Fake {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let (events, mut event_rx) = mpsc::unbounded_channel::<Value>();
        let log = calls.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    msg = agent.ws.next() => {
                        let Some(Ok(Message::Text(text))) = msg else {
                            match msg {
                                Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                                _ => return,
                            }
                        };
                        let HubMsg::Req { id, op, args } = serde_json::from_str(&text).unwrap()
                        else {
                            continue;
                        };
                        assert_eq!(op, "incus.request");
                        let call = Call {
                            method: args["method"].as_str().unwrap().to_owned(),
                            path: args["path"].as_str().unwrap().to_owned(),
                            body: args["body"].clone(),
                            text: args["text"] == true,
                        };
                        let (status, body) = handler(&call);
                        // A real `wait` takes a while. Without this, a fake that
                        // says "still running" is polled 120 times in a few ms
                        // and the job gives up before a slow machine (or the
                        // Nix sandbox) lets a test react.
                        if call.path.contains("/wait") {
                            tokio::time::sleep(Duration::from_millis(20)).await;
                        }
                        log.lock().unwrap().push(call);
                        let res = AgentMsg::Res {
                            id,
                            ok: true,
                            data: Some(json!({"status": status, "body": body})),
                            error: None,
                        };
                        agent.send(&res).await;
                    }
                    Some(data) = event_rx.recv() => agent.send(&AgentMsg::Event { data }).await,
                }
            }
        });
        Fake { calls, events }
    }

    pub fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap().clone()
    }

    pub fn count(&self, method: &str, path: &str) -> usize {
        self.calls()
            .iter()
            .filter(|c| c.method == method && c.path == path)
            .count()
    }

    pub fn lifecycle(&self, action: &str) {
        let data = json!({"type": "lifecycle", "metadata": {"action": action}});
        self.events.send(data).unwrap();
    }
}

pub const LIST: &str = "/1.0/instances?recursion=2";

pub fn sync(metadata: Value) -> (u16, Value) {
    (
        200,
        json!({"type": "sync", "status_code": 200, "metadata": metadata}),
    )
}

pub fn fixture() -> Value {
    serde_json::from_str(FIXTURE).unwrap()
}

/// An Incus that lists the fixture and answers `rest` for anything else.
pub fn incus(
    rest: impl Fn(&Call) -> (u16, Value) + Send + 'static,
) -> impl FnMut(&Call) -> (u16, Value) + Send + 'static {
    move |call| {
        if call.method == "GET" && call.path == LIST {
            sync(fixture())
        } else {
            rest(call)
        }
    }
}

pub fn operation(status_code: u16, err: &str) -> (u16, Value) {
    sync(json!({"id": "op1", "status_code": status_code, "err": err}))
}

pub struct Env {
    pub hub: Hub,
    pub host: String,
    pub fake: Fake,
}

/// A hub with the cache worker and one connected host named `web-1`.
pub async fn env(handler: impl FnMut(&Call) -> (u16, Value) + Send + 'static) -> Env {
    let hub = Hub::new().await;
    cache::spawn_every(hub.state.clone(), NEVER);
    let cert = AgentCert::new();
    let host = hub.host("web-1", Some(&cert)).await;
    let agent = hub.agent(&host, &cert).await;
    Env {
        hub,
        host,
        fake: Fake::new(agent, handler),
    }
}

impl Env {
    pub async fn instances(&self, query: &str) -> Vec<Value> {
        let (status, body) = self.hub.get(&format!("/api/v1/instances{query}")).await;
        assert_eq!(status, StatusCode::OK);
        body.as_array().unwrap().clone()
    }

    /// Wait until the list has `n` entries.
    pub async fn wait_instances(&self, n: usize) -> Vec<Value> {
        for _ in 0..500 {
            let list = self.instances("").await;
            if list.len() == n {
                return list;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the list never reached {n} instances");
    }

    pub async fn action(&self, name: &str, body: Value) -> (StatusCode, Value) {
        self.hub
            .post(
                &format!("/api/v1/hosts/{}/instances/{name}/actions", self.host),
                body,
            )
            .await
    }

    /// Poll the job until it is not running.
    pub async fn finished(&self, job_id: &str) -> Value {
        for _ in 0..500 {
            let (status, job) = self.hub.get(&format!("/api/v1/jobs/{job_id}")).await;
            assert_eq!(status, StatusCode::OK);
            if job["state"] != "running" {
                return job;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the job never finished");
    }
}

/// Poll the async condition until it holds, for up to 5 s.
pub async fn wait_until_async<F, Fut>(mut f: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    tokio::time::timeout(Duration::from_secs(5), async {
        while !f().await {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("condition not reached within 5 s");
}
