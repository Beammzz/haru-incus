//! Requests from the hub over a link session, forwarded to a fake Incus on a
//! unix socket, and Incus events pushed back.

use std::time::Duration;

use protocol::{AgentMsg, RpcError};
use serde_json::{Value, json};

mod common;
use common::{FakeIncus, Seen, ctx, fixture_root, start_session, until};

fn res_of(id: u64) -> impl FnMut(&AgentMsg) -> bool {
    move |m| matches!(m, AgentMsg::Res { id: got, .. } if *got == id)
}

fn error_code(m: &AgentMsg) -> Option<&str> {
    match m {
        AgentMsg::Res {
            ok: false,
            error: Some(RpcError { code, .. }),
            ..
        } => Some(code),
        _ => None,
    }
}

#[tokio::test]
async fn incus_request_forwards_method_path_body() {
    let incus = FakeIncus::start(vec![]).await;
    let mut hub = start_session(ctx(&incus.socket, &fixture_root())).await;
    assert!(matches!(hub.next().await, AgentMsg::Hello(_)));

    hub.send(
        json!({"type": "req", "id": 1, "op": "incus.request", "args": {
            "method": "POST",
            "path": "/1.0/instances?project=default",
            "body": {"name": "c1", "source": {"type": "none"}},
        }}),
    )
    .await;
    let res = until(&mut hub, res_of(1)).await;
    assert_eq!(
        res,
        AgentMsg::Res {
            id: 1,
            ok: true,
            data: Some(json!({"status": 201, "body": {"echo": true}})),
            error: None,
        }
    );
    let seen = incus.seen();
    assert_eq!(seen.len(), 1);
    let Seen {
        method,
        path,
        content_type,
        body,
    } = &seen[0];
    assert_eq!(method, "POST");
    assert_eq!(path, "/1.0/instances?project=default");
    assert_eq!(content_type.as_deref(), Some("application/json"));
    assert_eq!(
        serde_json::from_str::<Value>(body).unwrap(),
        json!({"name": "c1", "source": {"type": "none"}})
    );

    // No body: nothing sent, no content type. A non-JSON reply comes back as a string.
    hub.send(json!({"type": "req", "id": 2, "op": "incus.request",
        "args": {"method": "DELETE", "path": "/1.0/instances/c1"}}))
        .await;
    let res = until(&mut hub, res_of(2)).await;
    assert!(matches!(res, AgentMsg::Res { ok: true, .. }), "{res:?}");
    let seen = incus.seen();
    assert_eq!(seen[1].method, "DELETE");
    assert_eq!(seen[1].content_type, None);
    assert_eq!(seen[1].body, "");

    hub.send(json!({"type": "req", "id": 3, "op": "incus.request",
        "args": {"method": "GET", "path": "/1.0/plain"}}))
        .await;
    let AgentMsg::Res { data, .. } = until(&mut hub, res_of(3)).await else {
        unreachable!()
    };
    assert_eq!(data, Some(json!({"status": 200, "body": "plain text"})));

    // Outside /1.0 or with an unknown method: refused without reaching Incus.
    for (id, method, path, code) in [
        (4, "GET", "/2.0/x", "bad_path"),
        (5, "GET", "/1.0evil", "bad_path"),
        (6, "GET", "1.0", "bad_path"),
        (7, "HEAD", "/1.0", "bad_args"),
    ] {
        hub.send(json!({"type": "req", "id": id, "op": "incus.request",
            "args": {"method": method, "path": path}}))
            .await;
        let res = until(&mut hub, res_of(id)).await;
        assert_eq!(error_code(&res), Some(code), "{path}: {res:?}");
    }
    assert_eq!(incus.seen().len(), 2);
}

#[tokio::test]
async fn if_match_is_sent_and_etag_returned() {
    let incus = FakeIncus::start(vec![]).await;
    let mut hub = start_session(ctx(&incus.socket, &fixture_root())).await;
    assert!(matches!(hub.next().await, AgentMsg::Hello(_)));
    for (id, args, sent) in [
        (
            1,
            json!({"method": "GET", "path": "/1.0/etag"}),
            json!(null),
        ),
        (
            2,
            json!({"method": "PUT", "path": "/1.0/etag", "body": {}, "if_match": "\"v0\""}),
            json!("\"v0\""),
        ),
    ] {
        hub.send(json!({"type": "req", "id": id, "op": "incus.request", "args": args}))
            .await;
        let AgentMsg::Res {
            ok: true,
            data: Some(data),
            ..
        } = until(&mut hub, res_of(id)).await
        else {
            panic!("the request failed")
        };
        assert_eq!(data["etag"], "\"v1\"");
        assert_eq!(data["body"]["metadata"]["if_match"], sent);
    }
}

#[tokio::test]
async fn host_info_reads_the_host() {
    let incus = FakeIncus::start(vec![]).await;
    let mut hub = start_session(ctx(&incus.socket, &fixture_root())).await;
    hub.send(json!({"type": "req", "id": 9, "op": "host.info", "args": {}}))
        .await;
    let AgentMsg::Res {
        ok: true,
        data: Some(data),
        ..
    } = until(&mut hub, res_of(9)).await
    else {
        panic!("host.info failed")
    };
    assert_eq!(data["hostname"], "host-a");
    assert_eq!(data["uptime_s"], 12345);
    assert_eq!(data["load1"], 0.52);
    assert_eq!(data["mem_total"], 16384 * 1024);
    assert_eq!(data["mem_used"], (16384 - 4096) * 1024);
    let (total, used) = (
        data["disk_total"].as_u64().unwrap(),
        data["disk_used"].as_u64().unwrap(),
    );
    assert!(total > 0 && used <= total, "{data}");
}

#[tokio::test]
async fn unknown_op_returns_error() {
    let incus = FakeIncus::start(vec![]).await;
    let mut hub = start_session(ctx(&incus.socket, &fixture_root())).await;
    hub.send(json!({"type": "req", "id": 42, "op": "host.selfdestruct", "args": {}}))
        .await;
    let res = until(&mut hub, res_of(42)).await;
    assert_eq!(error_code(&res), Some("unknown_op"), "{res:?}");
    assert!(matches!(res, AgentMsg::Res { data: None, .. }));

    // Stream messages aren't handled yet: no reply, and the link stays up.
    hub.send(json!({"type": "stream_close", "stream_id": 1}))
        .await;
    hub.send(json!({"type": "req", "id": 43, "op": "nope", "args": null}))
        .await;
    let res = until(&mut hub, |_| true).await;
    assert_eq!(error_code(&res), Some("unknown_op"));
    assert!(matches!(res, AgentMsg::Res { id: 43, .. }));
}

#[tokio::test]
async fn requests_are_handled_concurrently() {
    // Incus never answers id 1; host.info (id 2) must not wait behind it.
    let incus = FakeIncus::start(vec![]).await;
    let mut hub = start_session(ctx(&incus.socket, &fixture_root())).await;
    hub.send(json!({"type": "req", "id": 1, "op": "incus.request",
        "args": {"method": "GET", "path": "/1.0/slow"}}))
        .await;
    hub.send(json!({"type": "req", "id": 2, "op": "host.info", "args": {}}))
        .await;
    let first = tokio::time::timeout(
        Duration::from_secs(5),
        until(&mut hub, |m| matches!(m, AgentMsg::Res { .. })),
    )
    .await
    .expect("a reply within 5 s");
    assert!(
        matches!(
            first,
            AgentMsg::Res {
                id: 2,
                ok: true,
                ..
            }
        ),
        "{first:?}"
    );
}

#[tokio::test]
async fn oversized_or_binary_bodies_are_refused() {
    let incus = FakeIncus::start(vec![]).await;
    let mut hub = start_session(ctx(&incus.socket, &fixture_root())).await;
    for (id, path, code) in [(1, "/1.0/big", "too_large"), (2, "/1.0/binary", "bad_body")] {
        hub.send(json!({"type": "req", "id": id, "op": "incus.request",
            "args": {"method": "GET", "path": path}}))
            .await;
        let res = tokio::time::timeout(Duration::from_secs(10), until(&mut hub, res_of(id)))
            .await
            .expect("a reply within 10 s");
        assert_eq!(error_code(&res), Some(code), "{path}: {res:?}");
    }
}

/// The data of the reply to `GET path` with `text: true`.
async fn text_request(path: &str) -> Value {
    let incus = FakeIncus::start(vec![]).await;
    let mut hub = start_session(ctx(&incus.socket, &fixture_root())).await;
    hub.send(json!({"type": "req", "id": 1, "op": "incus.request",
        "args": {"method": "GET", "path": path, "text": true}}))
        .await;
    match until(&mut hub, res_of(1)).await {
        AgentMsg::Res {
            ok: true,
            data: Some(data),
            ..
        } => data,
        other => panic!("{path}: {other:?}"),
    }
}

#[tokio::test]
async fn text_request_keeps_json_as_text() {
    // The fake echoes `{"echo":true}` as JSON.
    let data = text_request("/1.0/anything").await;
    assert_eq!(data, json!({"status": 201, "body": "{\"echo\":true}"}));
}

#[tokio::test]
async fn text_request_replaces_bad_utf8() {
    let data = text_request("/1.0/binary").await;
    assert_eq!(data["status"], 200);
    assert_eq!(data["body"], "\u{fffd}\u{fffd}\0");
}

#[tokio::test]
async fn text_request_still_parses_errors() {
    let data = text_request("/1.0/missing").await;
    assert_eq!(
        data,
        json!({"status": 404, "body": {"type": "error", "error": "not found"}})
    );
}

/// A fake Incus and an agent client whose log dir holds `name`'s console log.
async fn with_console_log(name: &str, log: &[u8]) -> (FakeIncus, agent::incus::Incus) {
    let fake = FakeIncus::start(vec![]).await;
    let logs = common::temp_dir("logs");
    std::fs::create_dir(logs.join(name)).unwrap();
    std::fs::write(logs.join(name).join("console.log"), log).unwrap();
    let incus = agent::incus::Incus::new(&fake.socket).with_log_dir(logs);
    (fake, incus)
}

async fn console(incus: &agent::incus::Incus, name: &str) -> Value {
    let path = format!("/1.0/instances/{name}/console");
    incus
        .handle_request(json!({"method": "GET", "path": path, "text": true}))
        .await
        .unwrap()
}

#[tokio::test]
async fn container_log_is_the_same_on_every_read() {
    // Asking a running container for its console empties Incus's buffer.
    let (fake, incus) = with_console_log("c1", b"login: \xff\r\n").await;
    for _ in 0..2 {
        assert_eq!(
            console(&incus, "c1").await,
            json!({"status": 200, "body": "login: \u{fffd}\r\n"})
        );
    }
    assert_eq!(fake.seen(), vec![], "Incus's console was not asked");
}

#[tokio::test]
async fn a_log_is_that_of_its_project() {
    let (fake, incus) = with_console_log("media_c1", b"of media").await;
    let ask = async |query: &str| {
        let path = format!("/1.0/instances/c1/console{query}");
        let args = json!({"method": "GET", "path": path, "text": true});
        incus.handle_request(args).await.unwrap()["body"].clone()
    };
    assert_eq!(ask("?project=media").await, "of media");
    assert_eq!(ask("?project=default").await, "{\"echo\":true}");
    assert_eq!(ask("").await, "{\"echo\":true}");
    assert_eq!(fake.seen().len(), 2);
}

#[tokio::test]
async fn long_container_log_gives_its_end() {
    let mut log = b"start".to_vec();
    log.resize(3 * agent::incus::MAX_CONSOLE_LOG, b'x');
    log.extend(b"end");
    let (_fake, incus) = with_console_log("c1", &log).await;
    let data = console(&incus, "c1").await;
    let text = data["body"].as_str().unwrap();
    assert_eq!(text.len(), agent::incus::MAX_CONSOLE_LOG);
    assert!(text.ends_with("xend"));
}

#[tokio::test]
async fn log_of_a_vm_or_without_a_file_comes_from_incus() {
    let (fake, incus) = with_console_log("vm1", b"only a part").await;
    for name in ["vm1", "no-file"] {
        let data = console(&incus, name).await;
        assert_eq!(data["body"], "{\"echo\":true}", "{name}");
    }
    let paths: Vec<_> = fake.seen().into_iter().map(|s| s.path).collect();
    assert_eq!(
        paths,
        [
            "/1.0/instances/vm1/console",
            "/1.0/instances/no-file/console"
        ]
    );
}

#[tokio::test]
async fn leftover_log_of_a_deleted_instance_is_404() {
    let (_fake, incus) = with_console_log("gone", b"old").await;
    assert_eq!(
        console(&incus, "gone").await,
        json!({"status": 404, "body": {"type": "error", "error": "Instance not found"}})
    );
}

#[tokio::test]
async fn reply_over_16_mib_as_json_is_too_large_not_a_dropped_link() {
    let incus = FakeIncus::start(vec![]).await;
    let mut hub = start_session(ctx(&incus.socket, &fixture_root())).await;
    // Within the 4 MiB body cap, but 6 bytes per character once JSON-escaped.
    hub.send(json!({"type": "req", "id": 1, "op": "incus.request",
        "args": {"method": "GET", "path": "/1.0/ctrl"}}))
        .await;
    let res = tokio::time::timeout(Duration::from_secs(20), until(&mut hub, res_of(1)))
        .await
        .expect("a reply within 20 s");
    assert_eq!(error_code(&res), Some("too_large"), "{res:?}");
    // The link is still up.
    hub.send(json!({"type": "req", "id": 2, "op": "host.info", "args": {}}))
        .await;
    let res = until(&mut hub, res_of(2)).await;
    assert!(matches!(res, AgentMsg::Res { ok: true, .. }), "{res:?}");
}

#[tokio::test]
async fn too_many_requests_are_busy() {
    use agent::link::MAX_INFLIGHT;
    let incus = FakeIncus::start(vec![]).await;
    let mut hub = start_session(ctx(&incus.socket, &fixture_root())).await;
    let n = MAX_INFLIGHT as u64;
    for id in 1..=n {
        hub.send(json!({"type": "req", "id": id, "op": "incus.request",
            "args": {"method": "GET", "path": "/1.0/slow"}}))
            .await;
    }
    hub.send(json!({"type": "req", "id": n + 1, "op": "host.info", "args": {}}))
        .await;
    let res = tokio::time::timeout(
        Duration::from_secs(5),
        until(&mut hub, |m| matches!(m, AgentMsg::Res { .. })),
    )
    .await
    .expect("a reply within 5 s");
    assert!(
        matches!(res, AgentMsg::Res { id, .. } if id == n + 1),
        "{res:?}"
    );
    assert_eq!(error_code(&res), Some("busy"));
}

#[tokio::test(start_paused = true)]
async fn events_connect_times_out_and_retries() {
    // A socket that accepts but never answers the WebSocket handshake.
    let socket = common::temp_dir("hang").join("unix.socket");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let incus = agent::incus::Incus::new(&socket);
    let (tx, _rx) = tokio::sync::mpsc::channel(8);
    tokio::spawn(async move { incus.forward_events(tx).await });
    let mut held = Vec::new();
    for _ in 0..2 {
        let (conn, _) = tokio::time::timeout(Duration::from_secs(60), listener.accept())
            .await
            .expect("the agent (re)connects")
            .unwrap();
        held.push(conn);
    }
}

#[tokio::test]
async fn incus_down_is_an_error_reply() {
    let root = fixture_root();
    let mut hub = start_session(ctx(&root.join("missing.socket"), &root)).await;
    hub.send(json!({"type": "req", "id": 1, "op": "incus.request",
        "args": {"method": "GET", "path": "/1.0"}}))
        .await;
    let res = until(&mut hub, res_of(1)).await;
    assert_eq!(error_code(&res), Some("incus_unavailable"), "{res:?}");
}

#[tokio::test]
async fn events_are_forwarded() {
    let event = json!({
        "type": "lifecycle",
        "timestamp": "2026-12-20T10:00:00Z",
        "metadata": {"action": "instance-started", "source": "/1.0/instances/c1"},
    });
    let incus = FakeIncus::start(vec![event.clone()]).await;
    let mut hub = start_session(ctx(&incus.socket, &fixture_root())).await;
    let got = tokio::time::timeout(
        Duration::from_secs(5),
        until(&mut hub, |m| matches!(m, AgentMsg::Event { .. })),
    )
    .await
    .expect("event within 5 s");
    assert_eq!(got, AgentMsg::Event { data: event });
}
