//! Open WebSockets (events and shells) following an API key's permissions.

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::time::Duration;

use axum::http::{Method, StatusCode};
use futures_util::StreamExt;
use protocol::{AgentMsg, HubMsg, RpcError};
use serde_json::{Value, json};
use server::auth::session::unix;
use server::clock::Clock;
use server::events::AppEvent;
use server::jobs::NewJob;
use server::keys::access::{HOST_SHELL_SECS, KeyHosts, Level, Permissions, ReadLevel};
use server::keys::store::{self, NewKey};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;

mod common;

use common::hub::{Auth, Hub, TestAgent, Ws, refusal, res_ok, serve, try_connect_to};
use common::tls::AgentCert;

const DAY: i64 = 86_400;

/// The hub sends Close `1008` `access ended` within 1 s.
async fn expect_access_ended(ws: &mut Ws) {
    timeout(Duration::from_secs(1), async {
        loop {
            match ws.next().await {
                Some(Ok(Message::Close(Some(frame)))) => {
                    assert_eq!(u16::from(frame.code), 1008);
                    assert_eq!(frame.reason.as_str(), "access ended");
                    return;
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                Some(Ok(Message::Text(_) | Message::Binary(_))) => {}
                other => panic!("expected Close 1008 access ended, got {other:?}"),
            }
        }
    })
    .await
    .expect("no Close 1008 access ended within 1 s");
}

/// The next JSON text frame (skipping pings/pongs), within 5 s.
async fn next_json(ws: &mut Ws) -> Value {
    timeout(Duration::from_secs(5), async {
        loop {
            match ws.next().await.expect("socket ended").unwrap() {
                Message::Text(t) => return serde_json::from_str(&t).unwrap(),
                Message::Ping(_) | Message::Pong(_) => {}
                other => panic!("unexpected frame {other:?}"),
            }
        }
    })
    .await
    .expect("no JSON message within 5 s")
}

async fn make_key(
    hub: &Hub,
    name: &str,
    hosts: KeyHosts,
    permissions: Permissions,
    host_shell_until: Option<i64>,
) -> (i64, String) {
    let now = unix(hub.clock.now());
    store::create(
        &hub.state.db,
        &NewKey {
            name: name.into(),
            hosts,
            permissions,
            host_shell_until,
            expires_at: now + 30 * DAY,
        },
        now,
    )
    .await
    .unwrap()
}

/// Answer one `incus.request` on `agent` with an instance record (`expanded_config`, `expanded_devices`),
/// then expect `StreamOpen` and reply `StreamOpened`.
async fn accept_key_instance_shell(
    agent: &mut TestAgent,
    app: &mut Ws,
    expanded_config: Value,
    expanded_devices: Value,
) -> u32 {
    let (req_id, op, args) = agent.req().await;
    assert_eq!(op, "incus.request");
    assert_eq!(args["method"], "GET");
    agent
        .send(&res_ok(
            req_id,
            json!({
                "status_code": 200,
                "body": {
                    "type": "sync",
                    "status_code": 200,
                    "metadata": {
                        "name": "web",
                        "expanded_config": expanded_config,
                        "expanded_devices": expanded_devices,
                    }
                }
            }),
        ))
        .await;
    let stream_id = match agent.msg().await {
        HubMsg::StreamOpen { stream_id, .. } => stream_id,
        other => panic!("expected stream_open, got {other:?}"),
    };
    agent.send(&AgentMsg::StreamOpened { stream_id }).await;
    assert_eq!(next_json(app).await, json!({"type": "opened"}));
    stream_id
}

async fn open_shell_setup(session_check: Option<Duration>) -> (Hub, SocketAddr, String, TestAgent) {
    let mut hub = Hub::new().await;
    if let Some(every) = session_check {
        hub.state.session_check = every;
    }
    let cert = AgentCert::new();
    let host = hub.host("phone-1", Some(&cert)).await;
    let agent = hub.agent(&host, &cert).await;
    let addr = serve(&hub).await;
    (hub, addr, host, agent)
}

#[tokio::test]
async fn events_follow_a_change() {
    let hub = Hub::new().await;
    let host_a = hub.host("phone-1", None).await;
    let host_b = hub.host("phone-2", None).await;
    let addr = serve(&hub).await;

    let (key_id, token) = make_key(
        &hub,
        "events-key",
        KeyHosts::Only(BTreeSet::from([host_a.clone()])),
        Permissions {
            hosts: ReadLevel::Read,
            instances: Level::Read,
            ..Default::default()
        },
        None,
    )
    .await;

    let mut ws = try_connect_to(addr, "/api/v1/events", Auth::Bearer(&token))
        .await
        .unwrap();

    // Events on another host are filtered out; events on host_a arrive.
    hub.state
        .changes
        .send(AppEvent::InstanceRemoved {
            host_id: host_b.clone(),
            project: "default".into(),
            name: "other".into(),
        })
        .unwrap();
    hub.state
        .changes
        .send(AppEvent::InstanceRemoved {
            host_id: host_a.clone(),
            project: "default".into(),
            name: "web".into(),
        })
        .unwrap();
    assert_eq!(
        next_json(&mut ws).await,
        json!({"type": "instance.removed", "host_id": host_a, "project": "default", "name": "web"})
    );

    // Turn off `instances` -> client gets `resync`, then no more `instance.*`.
    let (status, _) = hub
        .request(
            Method::PATCH,
            &format!("/api/v1/keys/{key_id}"),
            Some(&hub.session),
            &[],
            Some(json!({"permissions": {"instances": "none"}})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(next_json(&mut ws).await, json!({"type": "resync"}));

    hub.state
        .changes
        .send(AppEvent::InstanceRemoved {
            host_id: host_a.clone(),
            project: "default".into(),
            name: "hidden".into(),
        })
        .unwrap();
    hub.state
        .changes
        .send(AppEvent::HostRemoved {
            host_id: host_a.clone(),
        })
        .unwrap();
    assert_eq!(
        next_json(&mut ws).await,
        json!({"type": "host.removed", "host_id": host_a})
    );

    // Turn `instances` back on -> client gets `resync`, then `instance.*` resumes on the same socket.
    let (status, _) = hub
        .request(
            Method::PATCH,
            &format!("/api/v1/keys/{key_id}"),
            Some(&hub.session),
            &[],
            Some(json!({"permissions": {"instances": "read"}})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(next_json(&mut ws).await, json!({"type": "resync"}));

    hub.state
        .changes
        .send(AppEvent::InstanceRemoved {
            host_id: host_a.clone(),
            project: "default".into(),
            name: "back".into(),
        })
        .unwrap();
    assert_eq!(
        next_json(&mut ws).await,
        json!({"type": "instance.removed", "host_id": host_a, "project": "default", "name": "back"})
    );
}

#[tokio::test]
async fn events_without_any_area_are_refused() {
    let hub = Hub::new().await;
    let addr = serve(&hub).await;

    let (_, empty_tok) = make_key(&hub, "empty", KeyHosts::All, Permissions::default(), None).await;
    let (_, non_event_tok) = make_key(
        &hub,
        "non-event",
        KeyHosts::All,
        Permissions {
            logs: ReadLevel::Read,
            snippets: Level::Write,
            delete: true,
            shell: true,
            ..Default::default()
        },
        None,
    )
    .await;

    for tok in [&empty_tok, &non_event_tok] {
        let (status, body) =
            refusal(try_connect_to(addr, "/api/v1/events", Auth::Bearer(tok)).await);
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["error"]["code"], "key_forbidden");
    }
}

#[tokio::test]
async fn a_shell_ends_with_its_permission() {
    // Default session_check (5 s): only the `key_changes` announcement can end it within 1 s.
    let (hub, addr, host, mut agent) = open_shell_setup(None).await;
    let path = format!("/api/v1/hosts/{host}/instances/web/shell?kind=exec");

    let cases: [(&str, Method, Option<Value>); 4] = [
        (
            "shell-off",
            Method::PATCH,
            Some(json!({"permissions": {"shell": false}})),
        ),
        (
            "host-removed",
            Method::PATCH,
            Some(json!({"all_hosts": false, "host_ids": []})),
        ),
        ("key-off", Method::PATCH, Some(json!({"enabled": false}))),
        ("key-deleted", Method::DELETE, None),
    ];

    for (name, method, body) in cases {
        let (key_id, token) = make_key(
            &hub,
            name,
            KeyHosts::Only(BTreeSet::from([host.clone()])),
            Permissions {
                shell: true,
                ..Default::default()
            },
            None,
        )
        .await;

        let mut app = try_connect_to(addr, &path, Auth::Bearer(&token))
            .await
            .unwrap();
        let stream_id = accept_key_instance_shell(&mut agent, &mut app, json!({}), json!({})).await;

        let (status, res) = hub
            .request(
                method,
                &format!("/api/v1/keys/{key_id}"),
                Some(&hub.session),
                &[],
                body,
            )
            .await;
        assert!(
            status == StatusCode::OK || status == StatusCode::NO_CONTENT,
            "{name}: {status} {res}"
        );

        expect_access_ended(&mut app).await;
        // The agent stream is closed as well.
        let closed = agent.msg().await;
        assert!(
            matches!(closed, HubMsg::StreamClose { stream_id: id, .. } if id == stream_id),
            "{name}: expected stream_close for {stream_id}, got {closed:?}"
        );
    }
}

#[tokio::test]
async fn the_check_catches_what_nobody_announced() {
    let (hub, addr, host, mut agent) = open_shell_setup(Some(Duration::from_millis(50))).await;
    let path = format!("/api/v1/hosts/{host}/instances/web/shell?kind=exec");

    let (_, token) = make_key(
        &hub,
        "db-off",
        KeyHosts::All,
        Permissions {
            shell: true,
            ..Default::default()
        },
        None,
    )
    .await;

    let mut app = try_connect_to(addr, &path, Auth::Bearer(&token))
        .await
        .unwrap();
    let _stream_id = accept_key_instance_shell(&mut agent, &mut app, json!({}), json!({})).await;

    // Straight in the database, as `admin sign-out-all` does, with no broadcast.
    store::turn_off_all(&hub.state.db).await.unwrap();

    expect_access_ended(&mut app).await;
}

#[tokio::test]
async fn a_host_shell_ends_with_its_hour() {
    let (hub, addr, host, mut agent) = open_shell_setup(Some(Duration::from_millis(50))).await;
    let now = unix(hub.clock.now());
    let (_, token) = make_key(
        &hub,
        "host-shell-hour",
        KeyHosts::All,
        Permissions::default(),
        Some(now + HOST_SHELL_SECS),
    )
    .await;

    let mut app = try_connect_to(
        addr,
        &format!("/api/v1/hosts/{host}/shell"),
        Auth::Bearer(&token),
    )
    .await
    .unwrap();
    let stream_id = match agent.msg().await {
        HubMsg::StreamOpen {
            stream_id, kind, ..
        } => {
            assert_eq!(kind, "host.shell");
            stream_id
        }
        other => panic!("expected stream_open, got {other:?}"),
    };
    agent.send(&AgentMsg::StreamOpened { stream_id }).await;
    assert_eq!(next_json(&mut app).await, json!({"type": "opened"}));

    // One second before the hour ends: still open.
    hub.clock
        .advance(Duration::from_secs(HOST_SHELL_SECS as u64 - 1));
    assert!(
        timeout(Duration::from_millis(150), app.next())
            .await
            .is_err(),
        "host shell closed before its hour ended"
    );

    // At 3600 s: closed at the next check with 1008 access ended.
    hub.clock.advance(Duration::from_secs(1));
    expect_access_ended(&mut app).await;
}

#[tokio::test]
async fn a_privileged_container_needs_host_shell() {
    let (hub, addr, host, mut agent) = open_shell_setup(None).await;
    let path = format!("/api/v1/hosts/{host}/instances/web/shell?kind=exec");

    let (key_id, token) = make_key(
        &hub,
        "shell-only",
        KeyHosts::All,
        Permissions {
            shell: true,
            ..Default::default()
        },
        None,
    )
    .await;

    // 1. security.privileged=true -> error key_forbidden, no stream_open.
    let mut app = try_connect_to(addr, &path, Auth::Bearer(&token))
        .await
        .unwrap();
    let (req_id, op, _) = agent.req().await;
    assert_eq!(op, "incus.request");
    agent
        .send(&res_ok(
            req_id,
            json!({
                "status_code": 200,
                "body": {
                    "type": "sync",
                    "status_code": 200,
                    "metadata": {
                        "name": "web",
                        "expanded_config": {"security.privileged": "true"},
                        "expanded_devices": {},
                    }
                }
            }),
        ))
        .await;
    let msg = next_json(&mut app).await;
    assert_eq!(msg["type"], "error");
    assert_eq!(msg["code"], "key_forbidden");
    assert!(
        timeout(Duration::from_millis(150), agent.msg())
            .await
            .is_err(),
        "agent must not be asked to open a stream"
    );

    // 2. Host path device -> error key_forbidden, no stream_open.
    let mut app = try_connect_to(addr, &path, Auth::Bearer(&token))
        .await
        .unwrap();
    let (req_id, op, _) = agent.req().await;
    assert_eq!(op, "incus.request");
    agent
        .send(&res_ok(
            req_id,
            json!({
                "status_code": 200,
                "body": {
                    "type": "sync",
                    "status_code": 200,
                    "metadata": {
                        "name": "web",
                        "expanded_config": {},
                        "expanded_devices": {
                            "hostdir": {"type": "disk", "source": "/srv/data", "path": "/data"}
                        },
                    }
                }
            }),
        ))
        .await;
    let msg = next_json(&mut app).await;
    assert_eq!(msg["type"], "error");
    assert_eq!(msg["code"], "key_forbidden");
    assert!(
        timeout(Duration::from_millis(150), agent.msg())
            .await
            .is_err(),
        "agent must not be asked to open a stream"
    );

    // 3. Instance read fails -> fail closed with error key_forbidden, no stream_open.
    let mut app = try_connect_to(addr, &path, Auth::Bearer(&token))
        .await
        .unwrap();
    let (req_id, op, _) = agent.req().await;
    assert_eq!(op, "incus.request");
    agent
        .send(&AgentMsg::Res {
            id: req_id,
            ok: false,
            data: None,
            error: Some(RpcError {
                code: "incus_error".into(),
                message: "boom".into(),
            }),
        })
        .await;
    let msg = next_json(&mut app).await;
    assert_eq!(msg["type"], "error");
    assert_eq!(msg["code"], "key_forbidden");
    assert!(
        timeout(Duration::from_millis(150), agent.msg())
            .await
            .is_err(),
        "agent must not be asked to open a stream"
    );

    // 4. With host_shell turned on, the privileged container shell opens.
    let (status, _) = hub
        .request(
            Method::PATCH,
            &format!("/api/v1/keys/{key_id}"),
            Some(&hub.session),
            &[],
            Some(json!({"host_shell": true})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    let mut app = try_connect_to(addr, &path, Auth::Bearer(&token))
        .await
        .unwrap();
    let _stream_id = accept_key_instance_shell(
        &mut agent,
        &mut app,
        json!({"security.privileged": "true"}),
        json!({}),
    )
    .await;
}

#[tokio::test]
async fn a_shell_is_noted_twice() {
    let (hub, addr, host, mut agent) = open_shell_setup(None).await;

    let (key_id, token) = make_key(
        &hub,
        "shell-activity",
        KeyHosts::Only(BTreeSet::from([host.clone()])),
        Permissions {
            shell: true,
            ..Permissions::default()
        },
        None,
    )
    .await;

    let path = format!("/api/v1/hosts/{host}/instances/web/shell?kind=exec");
    let mut app = try_connect_to(addr, &path, Auth::Bearer(&token))
        .await
        .unwrap();
    let stream_id = accept_key_instance_shell(&mut agent, &mut app, json!({}), json!({})).await;

    // Close the shell cleanly from the agent side.
    agent
        .send(&AgentMsg::StreamClose {
            stream_id,
            code: Some(0),
            error: None,
        })
        .await;
    assert_eq!(
        next_json(&mut app).await,
        json!({"type": "exit", "code": 0})
    );
    // Wait for the WebSocket close frame so the hub's serve() has finished noting the close.
    let _ = timeout(Duration::from_secs(2), async {
        while app.next().await.is_some() {}
    })
    .await;

    let (status, body) = hub
        .request(
            Method::GET,
            &format!("/api/v1/keys/{key_id}/activity"),
            Some(&hub.session),
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let entries = body.as_array().expect("activity array");
    assert_eq!(
        entries.len(),
        2,
        "expected open and close entries: {entries:#?}"
    );
    // Newest first: close, then open. Neither has the query string.
    let expected_path = format!("/api/v1/hosts/{host}/instances/web/shell");
    assert_eq!(entries[0]["path"], expected_path);
    assert_eq!(entries[1]["path"], expected_path);
    assert_eq!(entries[0]["area"], "shell");
    assert_eq!(entries[1]["area"], "shell");
    assert_ne!(entries[0]["method"], entries[1]["method"]);
}

#[tokio::test]
async fn dropped_sockets_free_their_place() {
    let hub = Hub::new().await;
    let addr = serve(&hub).await;

    let (_key_id, token) = make_key(
        &hub,
        "socket-limit",
        KeyHosts::All,
        Permissions {
            hosts: ReadLevel::Read,
            ..Permissions::default()
        },
        None,
    )
    .await;

    // Open 4 concurrent WebSockets (events).
    let mut open = Vec::new();
    for _ in 0..4 {
        let ws = try_connect_to(addr, "/api/v1/events", Auth::Bearer(&token))
            .await
            .unwrap();
        open.push(ws);
    }

    // 5th concurrent socket -> 429 rate_limited.
    let (status, body) =
        refusal(try_connect_to(addr, "/api/v1/events", Auth::Bearer(&token)).await);
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert_eq!(body["error"]["code"], "rate_limited");
    assert_eq!(
        body["error"]["message"],
        "at most 4 open connections with this key"
    );

    // Drop the 4 TCP connections abruptly without sending a WebSocket Close frame.
    drop(open);

    // A new socket can now open once the hub observes EOF and drops the slots.
    timeout(Duration::from_secs(2), async {
        loop {
            match try_connect_to(addr, "/api/v1/events", Auth::Bearer(&token)).await {
                Ok(_ws) => return,
                Err(_) => tokio::time::sleep(Duration::from_millis(20)).await,
            }
        }
    })
    .await
    .expect("dropped sockets should free their places");
}

#[tokio::test]
async fn keys_hear_nothing_of_storage_networks_profiles_and_images() {
    let hub = Hub::new().await;
    let host = hub.host("phone-1", None).await;
    let addr = serve(&hub).await;
    let all = Permissions {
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
    let (_, token) = make_key(&hub, "all", KeyHosts::All, all, None).await;
    let mut ws = try_connect_to(addr, "/api/v1/events", Auth::Bearer(&token))
        .await
        .unwrap();
    for event in [
        AppEvent::StorageChanged {
            host_id: host.clone(),
        },
        AppEvent::NetworksChanged {
            host_id: host.clone(),
        },
        AppEvent::ProfilesChanged {
            host_id: host.clone(),
        },
        AppEvent::LocalImagesChanged {
            host_id: host.clone(),
        },
    ] {
        hub.state.changes.send(event).unwrap();
    }
    let id = hub
        .state
        .jobs
        .spawn(NewJob::new("volume.create", &host), async { Ok(()) });
    for kind in [
        "profile.create",
        "profile.update",
        "profile.rename",
        "profile.delete",
        "image.update",
        "image.delete",
        "image.publish",
        "image.upload",
    ] {
        hub.state
            .jobs
            .spawn(NewJob::new(kind, &host), async { Ok(()) });
    }
    hub.state
        .changes
        .send(AppEvent::HostRemoved {
            host_id: host.clone(),
        })
        .unwrap();
    // The first thing the key hears is what came after all of them.
    loop {
        let event = next_json(&mut ws).await;
        assert_ne!(event["type"], "storage.changed");
        assert_ne!(event["type"], "networks.changed");
        assert_ne!(event["type"], "profiles.changed");
        assert_ne!(event["type"], "local_images.changed");
        assert_ne!(event["type"], "job.updated");
        if event["type"] == "host.removed" {
            break;
        }
    }
    let (status, body) = hub
        .request(
            Method::GET,
            &format!("/api/v1/jobs/{id}"),
            Some(&token),
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "key_forbidden");
    // A person reads it.
    let (status, body) = hub.get(&format!("/api/v1/jobs/{id}")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// A new secret is for when the old one is in the wrong hands, so what was
/// opened with that one ends. What the new one opens stays.
#[tokio::test]
async fn a_new_secret_ends_what_the_old_one_opened() {
    // Default session_check (5 s): only the announcement can end it within 1 s.
    let (hub, addr, host, mut agent) = open_shell_setup(None).await;
    let shell_path = format!("/api/v1/hosts/{host}/instances/web/shell?kind=exec");
    let permissions = || Permissions {
        hosts: ReadLevel::Read,
        shell: true,
        ..Default::default()
    };
    let (id, old) = make_key(&hub, "leaked", KeyHosts::All, permissions(), None).await;
    let (_, other) = make_key(&hub, "other", KeyHosts::All, permissions(), None).await;

    let events = "/api/v1/events";
    let mut old_events = try_connect_to(addr, events, Auth::Bearer(&old))
        .await
        .unwrap();
    let mut other_events = try_connect_to(addr, events, Auth::Bearer(&other))
        .await
        .unwrap();
    let mut shell = try_connect_to(addr, &shell_path, Auth::Bearer(&old))
        .await
        .unwrap();
    let stream = accept_key_instance_shell(&mut agent, &mut shell, json!({}), json!({})).await;

    let url = format!("/api/v1/keys/{id}/secret");
    let (status, reply) = hub.post(&url, json!({})).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    let new = reply["token"].as_str().unwrap().to_owned();
    assert_ne!(new, old);

    expect_access_ended(&mut old_events).await;
    expect_access_ended(&mut shell).await;
    let closed = agent.msg().await;
    assert!(
        matches!(closed, HubMsg::StreamClose { stream_id, .. } if stream_id == stream),
        "{closed:?}"
    );

    let mut new_events = try_connect_to(addr, events, Auth::Bearer(&new))
        .await
        .unwrap();
    let removed = AppEvent::HostRemoved {
        host_id: "gone".into(),
    };
    hub.state.changes.send(removed).unwrap();
    for ws in [&mut other_events, &mut new_events] {
        assert_eq!(next_json(ws).await["type"], "host.removed");
    }
}

/// A download that the old secret began doesn't go on either.
#[tokio::test]
async fn a_new_secret_ends_a_download() {
    let (hub, addr, host, mut agent) = open_shell_setup(None).await;
    let permissions = Permissions {
        shell: true,
        ..Default::default()
    };
    let (id, old) = make_key(&hub, "leaked", KeyHosts::All, permissions, None).await;
    let mut tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
    let request = format!(
        "GET /api/v1/hosts/{host}/instances/web/files/content?path=/a HTTP/1.1\r\n\
         Host: hub\r\nAuthorization: Bearer {old}\r\n\r\n"
    );
    tcp.write_all(request.as_bytes()).await.unwrap();
    let stream = loop {
        match agent.msg().await {
            HubMsg::Req { id, .. } => {
                let web = json!({"name": "web", "expanded_config": {}, "expanded_devices": {}});
                let body = json!({"type": "sync", "status_code": 200, "metadata": web});
                let data = json!({"status": 200, "body": body});
                agent.send(&res_ok(id, data)).await;
            }
            HubMsg::StreamOpen { stream_id, .. } => break stream_id,
            other => panic!("expected stream_open, got {other:?}"),
        }
    };
    agent
        .send(&AgentMsg::StreamOpened { stream_id: stream })
        .await;
    agent
        .binary(stream, b"{\"type\":\"file\",\"size\":1000}\npart")
        .await;
    let mut got = Vec::new();
    let part = async {
        while !got.ends_with(b"part") && !got.windows(4).any(|w| w == b"part") {
            assert_ne!(tcp.read_buf(&mut got).await.unwrap(), 0, "it ended");
        }
    };
    timeout(Duration::from_secs(5), part)
        .await
        .unwrap_or_else(|_| panic!("no download"));

    let url = format!("/api/v1/keys/{id}/secret");
    assert_eq!(hub.post(&url, json!({})).await.0, StatusCode::OK);
    let closed = async {
        loop {
            match agent.msg().await {
                HubMsg::StreamClose { stream_id, .. } if stream_id == stream => return,
                HubMsg::StreamAck { .. } => {}
                other => panic!("expected stream_close, got {other:?}"),
            }
        }
    };
    timeout(Duration::from_secs(1), closed)
        .await
        .expect("the download goes on");
}

/// A change that isn't about it doesn't end it: not each socket of a changed key.
#[tokio::test]
async fn a_shell_ends_only_as_the_key_loses_its_own_host() {
    let (hub, addr, host, mut agent) = open_shell_setup(None).await;
    let other = hub.host("phone-2", None).await;
    let (key_id, token) = make_key(
        &hub,
        "two-hosts",
        KeyHosts::Only(BTreeSet::from([host.clone(), other.clone()])),
        Permissions {
            shell: true,
            ..Default::default()
        },
        None,
    )
    .await;
    let path = format!("/api/v1/hosts/{host}/instances/web/shell?kind=exec");
    let mut ws = try_connect_to(addr, &path, Auth::Bearer(&token))
        .await
        .unwrap();
    accept_key_instance_shell(&mut agent, &mut ws, json!({}), json!({})).await;

    let hosts = async |ids: &[&String]| {
        let (status, reply) = hub
            .request(
                Method::PATCH,
                &format!("/api/v1/keys/{key_id}"),
                Some(&hub.session),
                &[],
                Some(json!({"all_hosts": false, "host_ids": ids})),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{reply}");
    };
    // Losing the other one changes nothing here.
    hosts(&[&host]).await;
    let quiet = timeout(Duration::from_millis(300), ws.next()).await;
    assert!(quiet.is_err(), "{quiet:?}");
    hosts(&[&other]).await;
    expect_access_ended(&mut ws).await;
}

/// It is as good as a shell on the host, so it ends with that permission too,
/// although the key may still open shells in other containers.
#[tokio::test]
async fn a_privileged_containers_shell_ends_with_host_shell() {
    let (hub, addr, host, mut agent) = open_shell_setup(Some(Duration::from_millis(50))).await;
    let now = unix(hub.clock.now());
    let permissions = Permissions {
        shell: true,
        ..Default::default()
    };
    let until = Some(now + HOST_SHELL_SECS);
    let (_, token) = make_key(&hub, "both", KeyHosts::All, permissions, until).await;
    let path = format!("/api/v1/hosts/{host}/instances/web/shell?kind=exec");
    let mut shells = Vec::new();
    for privileged in ["true", "false"] {
        let mut ws = try_connect_to(addr, &path, Auth::Bearer(&token))
            .await
            .unwrap();
        let config = json!({"security.privileged": privileged});
        accept_key_instance_shell(&mut agent, &mut ws, config, json!({})).await;
        shells.push(ws);
    }
    let [privileged, plain] = &mut shells[..] else {
        unreachable!()
    };
    let quiet = timeout(Duration::from_millis(300), privileged.next()).await;
    assert!(quiet.is_err(), "closed too early: {quiet:?}");
    hub.clock
        .advance(Duration::from_secs(HOST_SHELL_SECS as u64));
    expect_access_ended(privileged).await;
    let quiet = timeout(Duration::from_millis(300), plain.next()).await;
    assert!(quiet.is_err(), "the other one closed too: {quiet:?}");
}
