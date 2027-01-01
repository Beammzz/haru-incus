//! The agent registry over the real mTLS listener: hello, RPC, liveness,
//! host status and the hosts API. The agent is a hand-rolled WebSocket client.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use futures_util::{SinkExt, StreamExt};
use http_body_util::BodyExt;
use protocol::{AgentMsg, PROTOCOL_VERSION};
use serde_json::{Value, json};
use server::agents::listener::Limits;
use server::agents::registry::{HubEvent, Registry};
use server::agents::rpc::LinkTiming;
use server::app::router;
use server::auth::session;
use server::clock::Clock;
use server::hosts::status::HostStatus;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::tungstenite::{self, Message};
use tower::ServiceExt;

mod common;

use common::hub::{Hub, T, at, next_event, res_ok};
use common::tls::{self, AgentCert};

#[tokio::test]
async fn call_roundtrip() {
    let hub = Hub::new().await;
    let cert = AgentCert::new();
    let id = hub.host("web-1", Some(&cert)).await;
    let mut agent = hub.agent(&id, &cert).await;

    let registry = hub.state.registry.clone();
    let host = id.clone();
    let call = tokio::spawn(async move {
        registry
            .call(&host, "host.info", json!({"x": 1}), Duration::from_secs(5))
            .await
    });
    let (req_id, op, args) = agent.req().await;
    assert_eq!(op, "host.info");
    assert_eq!(args, json!({"x": 1}));
    agent.send(&res_ok(req_id, json!({"uptime_s": 5}))).await;
    assert_eq!(call.await.unwrap().unwrap(), json!({"uptime_s": 5}));

    // The agent's own error comes back as is, and ids are not reused.
    let registry = hub.state.registry.clone();
    let host = id.clone();
    let call = tokio::spawn(async move {
        registry
            .call(&host, "nope", json!({}), Duration::from_secs(5))
            .await
    });
    let (second, _, _) = agent.req().await;
    assert_ne!(second, req_id);
    agent
        .send(&AgentMsg::Res {
            id: second,
            ok: false,
            data: None,
            error: Some(protocol::RpcError {
                code: "unknown_op".into(),
                message: "unknown op".into(),
            }),
        })
        .await;
    let err = call.await.unwrap().unwrap_err();
    assert_eq!(err.code, "unknown_op");
}

#[tokio::test]
async fn call_on_unconnected_host_is_host_offline_immediately() {
    let hub = Hub::new().await;
    let cert = AgentCert::new();
    let id = hub.host("web-1", Some(&cert)).await;
    for host in [id.as_str(), "no-such-host"] {
        let err = tokio::time::timeout(
            Duration::from_secs(1),
            hub.state
                .registry
                .call(host, "host.info", json!({}), Duration::from_secs(30)),
        )
        .await
        .expect("must not wait for the timeout")
        .unwrap_err();
        assert_eq!(err.code, "host_offline");
    }
}

#[tokio::test]
async fn agent_dies_mid_call_fails_within_timeout() {
    let hub = Hub::new().await;
    let cert = AgentCert::new();
    let id = hub.host("web-1", Some(&cert)).await;
    let mut agent = hub.agent(&id, &cert).await;

    let registry = hub.state.registry.clone();
    let host = id.clone();
    let call = tokio::spawn(async move {
        let started = tokio::time::Instant::now();
        let r = registry
            .call(&host, "host.info", json!({}), Duration::from_secs(20))
            .await;
        (r, started.elapsed())
    });
    agent.req().await;
    drop(agent);
    let (result, took) = call.await.unwrap();
    assert_eq!(result.unwrap_err().code, "host_offline");
    assert!(took < Duration::from_secs(5), "took {took:?}");
    // The link dropped: the host is offline at once, last seen at the hello.
    hub.wait_status(&id, HostStatus::Offline { last_seen: at(T) })
        .await;
}

#[tokio::test]
async fn call_times_out_and_late_reply_is_ignored() {
    let hub = Hub::new().await;
    let cert = AgentCert::new();
    let id = hub.host("web-1", Some(&cert)).await;
    let mut agent = hub.agent(&id, &cert).await;

    let registry = hub.state.registry.clone();
    let host = id.clone();
    let call = tokio::spawn(async move {
        registry
            .call(&host, "host.info", json!({}), Duration::from_millis(200))
            .await
    });
    let (req_id, _, _) = agent.req().await;
    assert_eq!(call.await.unwrap().unwrap_err().code, "timeout");
    // A reply after the timeout goes nowhere and the link stays up.
    agent.send(&res_ok(req_id, json!(1))).await;
    let registry = hub.state.registry.clone();
    let call = tokio::spawn(async move {
        registry
            .call(&id, "host.info", json!({}), Duration::from_secs(5))
            .await
    });
    let (next, _, _) = agent.req().await;
    agent.send(&res_ok(next, json!(2))).await;
    assert_eq!(call.await.unwrap().unwrap(), json!(2));
}

#[tokio::test]
async fn offline_after_30s_silence() {
    let hub = Hub::new().await;
    let cert = AgentCert::new();
    let id = hub.host("web-1", Some(&cert)).await;
    let mut agent = hub.agent(&id, &cert).await;
    let mut events = hub.state.registry.subscribe();

    // A message refreshes last_seen.
    hub.clock.advance(Duration::from_secs(20));
    agent
        .send(&AgentMsg::Stats {
            data: json!({"load1": 0.5}),
        })
        .await;
    next_event(&mut events, |e| matches!(e, HubEvent::HostStats { .. })).await;
    hub.clock.advance(Duration::from_secs(29));
    hub.state.registry.sweep();
    assert_eq!(hub.status(&id), Some(HostStatus::Online));

    hub.clock.advance(Duration::from_secs(1));
    hub.state.registry.sweep();
    let offline = HostStatus::Offline {
        last_seen: at(T + 20),
    };
    assert_eq!(hub.status(&id), Some(offline.clone()));
    next_event(&mut events, |e| {
        matches!(e, HubEvent::HostStatus { host_id, status } if *host_id == id && *status == offline)
    })
    .await;
    // The silent link is dropped, so the agent reconnects.
    agent.expect_closed().await;
}

#[tokio::test]
async fn reconnect_replaces_old_connection() {
    let hub = Hub::new().await;
    let cert = AgentCert::new();
    let id = hub.host("web-1", Some(&cert)).await;
    let mut first = hub.agent(&id, &cert).await;
    let mut events = hub.state.registry.subscribe();

    let mut second = hub.agent_v(&cert, PROTOCOL_VERSION).await;
    first.expect_closed().await;
    // Calls now go to the new link.
    let registry = hub.state.registry.clone();
    let host = id.clone();
    let call = tokio::spawn(async move {
        registry
            .call(&host, "host.info", json!({}), Duration::from_secs(5))
            .await
    });
    let (req_id, _, _) = second.req().await;
    second.send(&res_ok(req_id, json!("new"))).await;
    assert_eq!(call.await.unwrap().unwrap(), json!("new"));
    // No offline flap in between.
    assert_eq!(hub.status(&id), Some(HostStatus::Online));
    while let Ok(e) = events.try_recv() {
        if let HubEvent::HostStatus { status, .. } = e {
            assert_eq!(status, HostStatus::Online);
        }
    }
}

#[tokio::test]
async fn incompatible_protocol_sets_error_status() {
    let hub = Hub::new().await;
    let cert = AgentCert::new();
    let id = hub.host("web-1", Some(&cert)).await;
    let mut agent = hub.agent_v(&cert, PROTOCOL_VERSION + 1).await;
    agent.expect_closed().await;
    let Some(HostStatus::Error { message }) = hub.status(&id) else {
        panic!("expected an error status, got {:?}", hub.status(&id));
    };
    assert!(
        message.contains("version 4") && message.contains("speaks 3"),
        "{message}"
    );
    // The host row stays; the list shows the error.
    let (status, list) = hub.get("/api/v1/hosts").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list[0]["status"]["state"], "error");
    assert_eq!(list[0]["status"]["message"], message.as_str());
    let err = hub
        .state
        .registry
        .call(&id, "host.info", json!({}), Duration::from_secs(5))
        .await
        .unwrap_err();
    assert_eq!(err.code, "host_offline");
}

#[tokio::test]
async fn one_older_protocol_accepted() {
    let hub = Hub::new().await;
    let cert = AgentCert::new();
    let id = hub.host("web-1", Some(&cert)).await;
    let _agent = hub.agent_v(&cert, PROTOCOL_VERSION - 1).await;
    hub.wait_status(&id, HostStatus::Online).await;
}

#[tokio::test]
async fn hello_must_come_first_and_in_time() {
    let timing = LinkTiming {
        hello_timeout: Duration::from_millis(300),
        ..LinkTiming::default()
    };
    let hub = Hub::with(timing, Limits::default()).await;
    let cert = AgentCert::new();
    let id = hub.host("web-1", Some(&cert)).await;

    let mut agent = hub.raw_agent(&cert).await;
    agent.send(&AgentMsg::Stats { data: json!({}) }).await;
    agent.expect_closed().await;

    let mut silent = hub.raw_agent(&cert).await;
    silent.expect_closed().await;
    assert_eq!(hub.status(&id), None);
}

#[tokio::test]
async fn hub_pings_the_agent() {
    let timing = LinkTiming {
        ping_every: Duration::from_millis(100),
        ..LinkTiming::default()
    };
    let hub = Hub::with(timing, Limits::default()).await;
    let cert = AgentCert::new();
    let id = hub.host("web-1", Some(&cert)).await;
    let mut agent = hub.agent(&id, &cert).await;
    let frame = tokio::time::timeout(Duration::from_secs(2), agent.ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(matches!(frame, Message::Ping(_)), "{frame:?}");
}

#[tokio::test]
async fn events_and_stats_are_broadcast_and_cached() {
    let hub = Hub::new().await;
    let cert = AgentCert::new();
    let id = hub.host("web-1", Some(&cert)).await;
    let mut agent = hub.agent(&id, &cert).await;
    let mut events = hub.state.registry.subscribe();
    agent
        .send(&AgentMsg::Event {
            data: json!({"type": "lifecycle"}),
        })
        .await;
    next_event(&mut events, |e| {
        matches!(e, HubEvent::IncusEvent { host_id, data } if *host_id == id && data["type"] == "lifecycle")
    })
    .await;
    agent
        .send(&AgentMsg::Stats {
            data: json!({"load1": 0.25}),
        })
        .await;
    next_event(&mut events, |e| {
        matches!(e, HubEvent::HostStats { host_id, data } if *host_id == id && data["load1"] == 0.25)
    })
    .await;
    assert_eq!(
        hub.state.registry.host(&id).unwrap().stats,
        Some(json!({"load1": 0.25}))
    );
}

#[tokio::test]
async fn stats_of_an_old_link_are_dropped() {
    let hub = Hub::new().await;
    let cert = AgentCert::new();
    let id = hub.host("web-1", Some(&cert)).await;
    let mut agent = hub.agent(&id, &cert).await;
    let mut events = hub.state.registry.subscribe();
    let stats = AgentMsg::Stats {
        data: json!({"mem_used": 1, "mem_total": 2}),
    };
    agent.send(&stats).await;
    next_event(&mut events, |e| matches!(e, HubEvent::HostStats { .. })).await;
    let (_, list) = hub.get("/api/v1/hosts").await;
    assert_eq!(list[0]["host_info"], json!({"mem_used": 1, "mem_total": 2}));

    drop(agent);
    hub.wait_status(&id, HostStatus::Offline { last_seen: at(T) })
        .await;
    let mut agent = hub.agent(&id, &cert).await;
    let (_, list) = hub.get("/api/v1/hosts").await;
    assert_eq!(list[0]["status"], json!({"state": "online"}));
    assert_eq!(list[0]["host_info"], Value::Null);
    agent.send(&stats).await;
    next_event(&mut events, |e| matches!(e, HubEvent::HostStats { .. })).await;
    let (_, list) = hub.get("/api/v1/hosts").await;
    assert_eq!(list[0]["host_info"]["mem_used"], 1);
}

#[tokio::test]
async fn hosts_list_and_detail() {
    let hub = Hub::new().await;
    let cert = AgentCert::new();
    let online = hub.host("b-online", Some(&cert)).await;
    let pending = hub.host("a-pending", None).await;
    let mut agent = hub.agent(&online, &cert).await;

    let (status, list) = hub.get("/api/v1/hosts").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        list,
        json!([
            {"id": pending, "name": "a-pending", "status": {"state": "pending"}, "last_seen": null,
             "arch": null, "os": null, "incus_version": null, "agent_version": null,
             "protocol_version": null, "is_hub_host": false, "update_enabled": false,
             "host_info": null},
            {"id": online, "name": "b-online", "status": {"state": "online"}, "last_seen": T,
             "arch": "aarch64", "os": "NixOS 26.05", "incus_version": "7.0", "agent_version": "0.1.0",
             "protocol_version": PROTOCOL_VERSION, "is_hub_host": false, "update_enabled": false,
             "host_info": null},
        ])
    );

    // Detail: no stats yet, then the latest cached ones.
    let (status, detail) = hub.get(&format!("/api/v1/hosts/{online}")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["host_info"], Value::Null);
    assert_eq!(detail["hostname"], "host-a");
    assert_eq!(detail["kernel"], "7.3.8");
    assert_eq!(detail["system"], "/nix/store/abc-system");
    assert_eq!(detail["booted_kernel"], Value::Null);
    assert_eq!(detail["current_kernel"], Value::Null);
    assert_eq!(detail["update_enabled"], false);
    assert_eq!(detail["allow_reboot"], false);
    assert_eq!(detail["reboot_note"], Value::Null);
    assert_eq!(detail["is_hub_host"], false);
    assert_eq!(detail["protocol_version"], PROTOCOL_VERSION);
    let mut events = hub.state.registry.subscribe();
    agent
        .send(&AgentMsg::Stats {
            data: json!({"uptime_s": 9}),
        })
        .await;
    next_event(&mut events, |e| matches!(e, HubEvent::HostStats { .. })).await;
    let (_, detail) = hub.get(&format!("/api/v1/hosts/{online}")).await;
    assert_eq!(detail["host_info"], json!({"uptime_s": 9}));
    assert_eq!(detail["status"], json!({"state": "online"}));

    // After the link drops: offline, with the last hello's data kept.
    drop(agent);
    hub.wait_status(&online, HostStatus::Offline { last_seen: at(T) })
        .await;
    let (_, detail) = hub.get(&format!("/api/v1/hosts/{online}")).await;
    assert_eq!(
        detail["status"],
        json!({"state": "offline", "last_seen": T})
    );
    assert_eq!(detail["arch"], "aarch64");

    // A fresh registry (a hub restart) shows a host that said hello as offline.
    let mut restarted = hub.state.clone();
    restarted.registry = Arc::new(Registry::new(
        Arc::new(hub.clock.clone()),
        LinkTiming::default(),
    ));
    let res = router(restarted)
        .oneshot(
            Request::get("/api/v1/hosts")
                .header(header::AUTHORIZATION, format!("Bearer {}", hub.session))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let list: Value =
        serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(
        list[1]["status"],
        json!({"state": "offline", "last_seen": T})
    );
    assert_eq!(list[1]["last_seen"], T);

    let (status, body) = hub.get("/api/v1/hosts/nope").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"]["code"], "not_found");
    let (status, _) = hub.api(Method::GET, "/api/v1/hosts", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn delete_host_disconnects_agent() {
    let hub = Hub::new().await;
    let cert = AgentCert::new();
    let id = hub.host("web-1", Some(&cert)).await;
    sqlx::query("INSERT INTO enroll_tokens (host_id, secret_hash, expires_at) VALUES (?, 'x', 0)")
        .bind(&id)
        .execute(&hub.state.db)
        .await
        .unwrap();
    let path = format!("/api/v1/hosts/{id}");

    // Needs a fresh session.
    hub.clock.advance(Duration::from_secs(11 * 60));
    let (status, body) = hub.api(Method::DELETE, &path, Some(&hub.session)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["error"]["code"], "reauth_required");
    let fresh = session::create(&hub.state.db, 1, hub.clock.now())
        .await
        .unwrap();

    let mut agent = hub.agent(&id, &cert).await;
    let mut events = hub.state.registry.subscribe();

    let (status, _) = hub.api(Method::DELETE, &path, Some(&fresh)).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    agent.expect_closed().await;
    next_event(
        &mut events,
        |e| matches!(e, HubEvent::HostRemoved { host_id } if *host_id == id),
    )
    .await;
    assert_eq!(hub.status(&id), None);
    let tokens: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM enroll_tokens")
        .fetch_one(&hub.state.db)
        .await
        .unwrap();
    assert_eq!(tokens, 0);
    let (status, body) = hub.api(Method::GET, &path, Some(&fresh)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"]["code"], "not_found");
    let (status, _) = hub.api(Method::DELETE, &path, Some(&fresh)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // The pin is gone: the agent cannot come back.
    let stream = hub.tls(&cert).await.unwrap();
    match tokio_tungstenite::client_async("ws://localhost/agent", stream).await {
        Err(tungstenite::Error::Http(res)) => assert_eq!(res.status(), StatusCode::FORBIDDEN),
        other => panic!("expected 403, got {:?}", other.map(|_| ())),
    }
}

#[tokio::test]
async fn listener_caps_concurrent_connections() {
    let limits = Limits {
        max_connections: 1,
        ..Limits::default()
    };
    let hub = Hub::with(LinkTiming::default(), limits).await;
    let cert = AgentCert::new();
    let first = hub.tls(&cert).await.unwrap();
    let addr = hub.addr;
    let fp = hub.state.identity.fingerprint.clone();
    let second = tokio::spawn(async move {
        let cert = AgentCert::new();
        tls::connect(addr, &fp, &cert).await.map(|_| ())
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !second.is_finished(),
        "second connection got in over the cap"
    );
    drop(first);
    tokio::time::timeout(Duration::from_secs(5), second)
        .await
        .expect("second connection should get in once the first is gone")
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn enroll_body_must_arrive_in_time() {
    let limits = Limits {
        enroll_body_timeout: Duration::from_millis(200),
        ..Limits::default()
    };
    let hub = Hub::with(LinkTiming::default(), limits).await;
    let mut stream = hub.tls(&AgentCert::new()).await.unwrap();
    stream
        .write_all(b"POST /enroll HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\n{")
        .await
        .unwrap();
    let mut buf = vec![0u8; 1024];
    let n = tokio::time::timeout(Duration::from_secs(3), stream.read(&mut buf))
        .await
        .expect("the hub must answer a stalled body")
        .unwrap();
    let head = String::from_utf8_lossy(&buf[..n]);
    assert!(head.starts_with("HTTP/1.1 403"), "{head}");
}

/// 4 MiB of text: the largest Incus body, which then travels JSON-wrapped.
fn big() -> String {
    "a".repeat(4 << 20)
}

#[tokio::test]
async fn four_mib_bodies_cross_the_link_both_ways() {
    let hub = Hub::new().await;
    let cert = AgentCert::new();
    let id = hub.host("web-1", Some(&cert)).await;
    let mut agent = hub.agent(&id, &cert).await;

    let registry = hub.state.registry.clone();
    let host = id.clone();
    let call = tokio::spawn(async move {
        registry
            .call(
                &host,
                "incus.request",
                json!({"body": big()}),
                Duration::from_secs(20),
            )
            .await
    });
    let (req_id, _, args) = agent.req().await;
    assert_eq!(args["body"].as_str().unwrap().len(), 4 << 20);
    agent.send(&res_ok(req_id, json!({"body": big()}))).await;
    let reply = call.await.unwrap().unwrap();
    assert_eq!(reply["body"].as_str().unwrap().len(), 4 << 20);
    assert_eq!(hub.status(&id), Some(HostStatus::Online));
}

#[tokio::test]
async fn messages_over_16_mib_are_refused_both_ways() {
    let hub = Hub::new().await;
    let cert = AgentCert::new();
    let id = hub.host("web-1", Some(&cert)).await;
    let mut agent = hub.agent(&id, &cert).await;

    // Outgoing: refused before it reaches the link, which stays up.
    let err = hub
        .state
        .registry
        .call(
            &id,
            "incus.request",
            json!({"body": "a".repeat(17 << 20)}),
            Duration::from_secs(5),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code, "too_large");
    assert_eq!(hub.status(&id), Some(HostStatus::Online));

    // Incoming: the hub drops a link that sends more.
    let _ = agent.ws.send(Message::text("x".repeat(17 << 20))).await;
    hub.wait_status(&id, HostStatus::Offline { last_seen: at(T) })
        .await;
}

/// Both ends send more than the sockets hold, and this agent (like a version 1
/// one) reads nothing while it sends: the hub must read while its own sends wait.
#[tokio::test]
async fn big_transfers_both_ways_do_not_block_each_other() {
    let hub = Hub::new().await;
    let cert = AgentCert::new();
    let id = hub.host("web-1", Some(&cert)).await;
    let mut agent = hub.agent(&id, &cert).await;
    let calls: Vec<_> = (0..4)
        .map(|_| {
            let (registry, host) = (hub.state.registry.clone(), id.clone());
            tokio::spawn(async move {
                let args = json!({"body": "a".repeat(8 << 20)});
                registry
                    .call(&host, "incus.request", args, Duration::from_secs(20))
                    .await
            })
        })
        .collect();
    let both = async {
        // The hub is stuck in a send by now.
        tokio::time::sleep(Duration::from_millis(200)).await;
        for _ in 0..4 {
            let data = json!("b".repeat(8 << 20));
            agent.send(&AgentMsg::Stats { data }).await;
        }
        for _ in 0..4 {
            let (req, _, _) = agent.req().await;
            agent.send(&res_ok(req, json!(1))).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(15), both)
        .await
        .expect("both ends wait for each other");
    for call in calls {
        assert_eq!(call.await.unwrap().unwrap(), json!(1));
    }
}

#[tokio::test]
async fn full_queue_is_busy() {
    let hub = Hub::new().await;
    let cert = AgentCert::new();
    let id = hub.host("web-1", Some(&cert)).await;
    // The agent never reads, so the link's socket fills up and requests queue.
    let agent = hub.agent(&id, &cert).await;

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    for _ in 0..600 {
        let registry = hub.state.registry.clone();
        let host = id.clone();
        let tx = tx.clone();
        tokio::spawn(async move {
            let r = registry
                .call(
                    &host,
                    "incus.request",
                    json!({"body": "a".repeat(256 << 10)}),
                    Duration::from_secs(60),
                )
                .await;
            let _ = tx.send(r);
        });
    }
    let first = tokio::time::timeout(Duration::from_secs(10), rx.recv())
        .await
        .expect("no call was refused within 10 s")
        .unwrap();
    assert_eq!(first.unwrap_err().code, "busy");
    // The rest fail with host_offline once the link goes.
    drop(agent);
    hub.state.registry.remove(&id);
}

#[tokio::test]
async fn delete_host_needs_the_csrf_header_with_a_cookie_session() {
    let hub = Hub::new().await;
    let cert = AgentCert::new();
    let id = hub.host("web-1", Some(&cert)).await;
    let delete = |csrf: bool| {
        let mut req = Request::builder()
            .method(Method::DELETE)
            .uri(format!("/api/v1/hosts/{id}"))
            .header(header::COOKIE, format!("__Host-session={}", hub.session));
        if csrf {
            req = req.header("x-incus-ui", "1");
        }
        router(hub.state.clone()).oneshot(req.body(Body::empty()).unwrap())
    };
    let res = delete(false).await.unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let body = res.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap()["error"]["code"],
        "csrf"
    );
    let still: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM hosts")
        .fetch_one(&hub.state.db)
        .await
        .unwrap();
    assert_eq!(still, 1);
    let res = delete(true).await.unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn an_agents_link_takes_no_connection_slot() {
    let limits = Limits {
        max_connections: 1,
        ..Limits::default()
    };
    let hub = Hub::with(LinkTiming::default(), limits).await;
    // Each has the one slot only until it is known.
    let mut agents = Vec::new();
    for name in ["web-1", "web-2", "web-3"] {
        let cert = AgentCert::new();
        let id = hub.host(name, Some(&cert)).await;
        let agent = tokio::time::timeout(Duration::from_secs(5), hub.agent(&id, &cert));
        agents.push(agent.await.expect("the slot should be free again"));
    }
}

#[tokio::test]
async fn a_connection_that_says_nothing_is_ended() {
    let limits = Limits {
        max_connections: 1,
        connection_timeout: Duration::from_millis(300),
        ..Limits::default()
    };
    let hub = Hub::with(LinkTiming::default(), limits).await;
    let mut silent = hub.tls(&AgentCert::new()).await.unwrap();
    let mut buf = [0u8; 16];
    let end = tokio::time::timeout(Duration::from_secs(5), silent.read(&mut buf)).await;
    // Closed, with or without TLS's goodbye.
    assert!(matches!(end.expect("still open"), Ok(0) | Err(_)));
}

#[tokio::test]
async fn a_connection_is_for_one_request() {
    let hub = Hub::new().await;
    let mut stream = hub.tls(&AgentCert::new()).await.unwrap();
    let get = b"GET /nothing HTTP/1.1\r\nHost: localhost\r\n\r\n";
    stream.write_all(get).await.unwrap();
    let mut answer = Vec::new();
    let end = tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut answer)).await;
    let _ = end.expect("kept for another request");
    assert!(answer.starts_with(b"HTTP/1.1 404"));
}

#[tokio::test]
async fn one_address_cant_take_every_slot() {
    let limits = Limits {
        max_per_address: 2,
        ..Limits::default()
    };
    let hub = Hub::with(LinkTiming::default(), limits).await;
    let first = hub.tls(&AgentCert::new()).await.unwrap();
    let _second = hub.tls(&AgentCert::new()).await.unwrap();
    assert!(hub.tls(&AgentCert::new()).await.is_err());
    drop(first);
    tokio::time::timeout(Duration::from_secs(5), async {
        while hub.tls(&AgentCert::new()).await.is_err() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("a slot should be free again");
}

#[tokio::test]
async fn silent_host_goes_offline_without_a_manual_sweep() {
    let hub = Hub::new().await;
    let cert = AgentCert::new();
    let id = hub.host("web-1", Some(&cert)).await;
    let _agent = hub.agent(&id, &cert).await;
    hub.clock.advance(Duration::from_secs(30));
    // The listener's own sweep notices within about a second.
    tokio::time::timeout(Duration::from_millis(2500), async {
        while !matches!(hub.status(&id), Some(HostStatus::Offline { .. })) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("not offline within 2.5 s of the deadline");
}

#[tokio::test]
async fn sweeping_stops_with_the_listener() {
    let hub = Hub::new().await;
    let cert = AgentCert::new();
    let id = hub.host("web-1", Some(&cert)).await;
    let _agent = hub.agent(&id, &cert).await;
    hub.server.abort();
    tokio::time::sleep(Duration::from_millis(100)).await;
    hub.clock.advance(Duration::from_secs(60));
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(hub.status(&id), Some(HostStatus::Online));
}

#[tokio::test]
async fn incompatible_agent_does_not_spoil_a_good_link() {
    let hub = Hub::new().await;
    let cert = AgentCert::new();
    let id = hub.host("web-1", Some(&cert)).await;
    let mut good = hub.agent(&id, &cert).await;

    let mut bad = hub.agent_v(&cert, PROTOCOL_VERSION + 1).await;
    bad.expect_closed().await;
    assert_eq!(hub.status(&id), Some(HostStatus::Online));
    // Calls still go through the compatible link.
    let registry = hub.state.registry.clone();
    let host = id.clone();
    let call = tokio::spawn(async move {
        registry
            .call(&host, "host.info", json!({}), Duration::from_secs(5))
            .await
    });
    let (req_id, _, _) = good.req().await;
    good.send(&res_ok(req_id, json!("still here"))).await;
    assert_eq!(call.await.unwrap().unwrap(), json!("still here"));
}
