//! The file explorer's endpoints, with a hand-rolled agent that keeps to
//! `docs/specs/spec-files.md`.

use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{Method, Request, Response, StatusCode, header};
use futures_util::{StreamExt, stream};
use http_body_util::BodyExt;
use protocol::{AgentMsg, HubMsg, RpcError, STREAM_CHUNK, STREAM_WINDOW};
use serde_json::{Value, json};
use server::app::router;
use server::auth::session;
use server::keys::access::{HOST_SHELL_SECS, KeyHosts, Permissions};
use server::keys::store::{self, NewKey};
use tokio::time::timeout;
use tower::ServiceExt;

mod common;

use common::hub::{Hub, T, TestAgent, logout, res_ok};
use common::tls::AgentCert;

struct Setup {
    hub: Hub,
    agent: TestAgent,
    /// The files of the instance `web`, and of its host.
    instance: String,
    host: String,
}

async fn setup() -> Setup {
    let mut hub = Hub::new().await;
    hub.state.session_check = Duration::from_millis(100);
    let cert = AgentCert::new();
    let id = hub.host("homelab", Some(&cert)).await;
    let agent = hub.agent(&id, &cert).await;
    Setup {
        hub,
        agent,
        instance: format!("/api/v1/hosts/{id}/instances/web/files"),
        host: format!("/api/v1/hosts/{id}/files"),
    }
}

impl Setup {
    /// Send a request in the background, as the holder of `token`.
    fn send(
        &self,
        token: &str,
        method: Method,
        uri: &str,
        body: Body,
        headers: &[(header::HeaderName, &str)],
    ) -> tokio::task::JoinHandle<Response<Body>> {
        let mut req = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {token}"));
        for (name, value) in headers {
            req = req.header(name, *value);
        }
        let app = router(self.hub.state.clone());
        let req = req.body(body).unwrap();
        tokio::spawn(async move { app.oneshot(req).await.unwrap() })
    }

    fn get(&self, uri: &str) -> tokio::task::JoinHandle<Response<Body>> {
        self.send(&self.hub.session, Method::GET, uri, Body::empty(), &[])
    }

    fn put(&self, uri: &str, size: usize, body: Body) -> tokio::task::JoinHandle<Response<Body>> {
        let size = size.to_string();
        let headers = [(header::CONTENT_LENGTH, size.as_str())];
        self.send(&self.hub.session, Method::PUT, uri, body, &headers)
    }

    async fn key(&self, permissions: Permissions, host_shell: bool) -> String {
        let key = NewKey {
            name: format!("key-{host_shell}"),
            hosts: KeyHosts::All,
            permissions,
            host_shell_until: host_shell.then_some(T as i64 + HOST_SHELL_SECS),
            expires_at: T as i64 + 86_400,
        };
        store::create(&self.hub.state.db, &key, T as i64)
            .await
            .unwrap()
            .1
    }

    async fn opening(&mut self) -> (u32, String, Value) {
        loop {
            match self.agent.msg().await {
                HubMsg::StreamOpen {
                    stream_id,
                    kind,
                    args,
                } => return (stream_id, kind, args),
                // Of the download before.
                HubMsg::StreamAck { .. } => {}
                other => panic!("expected stream_open, got {other:?}"),
            }
        }
    }

    async fn opened(&mut self, stream_id: u32) {
        self.agent.send(&AgentMsg::StreamOpened { stream_id }).await;
    }

    async fn close(&mut self, stream_id: u32, error: Option<&str>) {
        let error = error.map(rpc_error);
        let code = None;
        let close = AgentMsg::StreamClose {
            stream_id,
            code,
            error,
        };
        self.agent.send(&close).await;
    }
}

fn rpc_error(code: &str) -> RpcError {
    RpcError {
        code: code.into(),
        message: format!("it was {code}"),
    }
}

async fn error_of(res: Response<Body>) -> (u16, String) {
    let status = res.status().as_u16();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    (status, body["error"]["code"].as_str().unwrap().to_owned())
}

#[tokio::test]
async fn a_folder_is_listed() {
    let mut s = setup().await;
    let res = s.get(&format!("{}?path=/etc/a%20b", s.instance));
    let (id, op, args) = s.agent.req().await;
    assert_eq!(op, "files.list");
    assert_eq!(args, json!({"instance": "web", "path": "/etc/a b"}));
    let entry = json!({"name": "x", "kind": "link", "size": 3, "mode": 511, "uid": 0, "gid": 0,
        "modified": 1_700_000_000, "target": "y"});
    let reply = json!({"entries": [entry], "truncated": false});
    s.agent.send(&res_ok(id, reply)).await;
    let res = res.await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store");
    let body = res.into_body().collect().await.unwrap().to_bytes();
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body["entries"][0]["target"], "y");
    assert_eq!(body["entries"][0]["target_kind"], Value::Null);
}

#[tokio::test]
async fn changes_go_to_the_agent() {
    let mut s = setup().await;
    let json = [(header::CONTENT_TYPE, "application/json")];
    let token = s.hub.session.clone();
    let instance = s.instance.clone();
    for (method, uri, body, op, args) in [
        (
            Method::POST,
            format!("{instance}/folder"),
            r#"{"path":"/a"}"#,
            "files.mkdir",
            json!({"instance": "web", "path": "/a"}),
        ),
        (
            Method::POST,
            format!("{instance}/move"),
            r#"{"path":"/a","to":"/b"}"#,
            "files.move",
            json!({"instance": "web", "path": "/a", "to": "/b"}),
        ),
        (
            Method::DELETE,
            format!("{instance}?path=/b"),
            "",
            "files.remove",
            json!({"instance": "web", "path": "/b", "recursive": false}),
        ),
        (
            Method::DELETE,
            format!("{}?path=/b&recursive=true", s.host),
            "",
            "files.remove",
            json!({"path": "/b", "recursive": true}),
        ),
    ] {
        let res = s.send(&token, method, &uri, Body::from(body), &json);
        let (id, got, got_args) = s.agent.req().await;
        assert_eq!((got.as_str(), got_args), (op, args));
        s.agent.send(&res_ok(id, Value::Null)).await;
        assert_eq!(res.await.unwrap().status(), StatusCode::NO_CONTENT, "{uri}");
    }
}

#[tokio::test]
async fn refusals_have_a_status() {
    let mut s = setup().await;
    for (agent, status, code) in [
        ("bad_args", 400, "bad_request"),
        ("not_found", 404, "not_found"),
        ("denied", 403, "file_denied"),
        ("exists", 409, "file_exists"),
        ("not_a_folder", 409, "not_a_folder"),
        ("not_running", 409, "not_running"),
        ("unsupported", 409, "not_configured"),
        ("unknown_op", 409, "agent_too_old"),
        ("files_failed", 502, "files_failed"),
        ("something", 502, "agent_error"),
    ] {
        let res = s.get(&format!("{}?path=/x", s.instance));
        let (id, _, _) = s.agent.req().await;
        let refusal = AgentMsg::Res {
            id,
            ok: false,
            data: None,
            error: Some(rpc_error(agent)),
        };
        s.agent.send(&refusal).await;
        let got = error_of(res.await.unwrap()).await;
        assert_eq!(got, (status, code.to_owned()), "{agent}");
    }
    let res = s.get(&s.instance).await.unwrap();
    assert_eq!(error_of(res).await, (400, "bad_request".into()));
}

#[tokio::test]
async fn a_download_is_a_harmless_attachment() {
    let mut s = setup().await;
    let res = s.get(&format!("{}/content?path=/srv/a%22%C3%A4.html", s.instance));
    let (id, kind, args) = s.opening().await;
    assert_eq!(kind, "files.read");
    assert_eq!(args, json!({"instance": "web", "path": "/srv/a\"ä.html"}));
    s.opened(id).await;
    s.agent.binary(id, b"{\"size\": 11}\n<html>").await;
    let res = res.await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let header = |name: &str| res.headers()[name].to_str().unwrap().to_owned();
    assert_eq!(header("content-type"), "application/octet-stream");
    assert_eq!(header("content-length"), "11");
    assert_eq!(header("x-content-type-options"), "nosniff");
    assert_eq!(header("cache-control"), "no-store");
    assert!(header("content-security-policy").contains("sandbox"));
    assert_eq!(
        header("content-disposition"),
        "attachment; filename*=UTF-8''a%22%C3%A4%2Ehtml"
    );
    s.agent.binary(id, b"hello").await;
    s.close(id, None).await;
    let body = res.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(&body[..], b"<html>hello");
}

#[tokio::test]
async fn a_download_that_breaks_off_is_an_error() {
    let mut s = setup().await;
    let uri = format!("{}/content?path=/big", s.instance);
    let res = s.get(&uri);
    let (id, _, _) = s.opening().await;
    s.opened(id).await;
    s.agent.binary(id, b"{\"size\": 100}\nhalf").await;
    let res = res.await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    s.close(id, Some("files_failed")).await;
    assert!(res.into_body().collect().await.is_err());

    // Before it has started there is a proper answer.
    let res = s.get(&uri);
    let (id, _, _) = s.opening().await;
    s.close(id, Some("not_a_file")).await;
    let got = error_of(res.await.unwrap()).await;
    assert_eq!(got, (409, "not_a_file".into()));
}

/// A client that doesn't read slows down the agent; the hub keeps little.
#[tokio::test]
async fn a_download_waits_for_the_client_and_ends_with_the_session() {
    let mut s = setup().await;
    let res = s.get(&format!("{}/content?path=/big", s.instance));
    let (id, _, _) = s.opening().await;
    s.opened(id).await;
    s.agent.binary(id, b"{\"size\": 100000000}\n").await;
    let res = res.await.unwrap();
    let (mut sent, mut acked) = (0, 0);
    let stuck = loop {
        while sent + STREAM_CHUNK - acked <= STREAM_WINDOW - 100 {
            s.agent.binary(id, &[7; STREAM_CHUNK]).await;
            sent += STREAM_CHUNK;
        }
        match timeout(Duration::from_millis(300), s.agent.msg()).await {
            Ok(HubMsg::StreamAck { bytes, .. }) => acked += bytes as usize,
            Ok(other) => panic!("got {other:?}"),
            Err(_) => break acked,
        }
    };
    assert!(stuck < 10 * STREAM_CHUNK, "acknowledged {stuck}");

    logout(&s.hub, &s.hub.session).await;
    let closed = async { while !matches!(s.agent.msg().await, HubMsg::StreamClose { .. }) {} };
    timeout(Duration::from_secs(2), closed).await.unwrap();
    assert!(res.into_body().collect().await.is_err());
}

/// Neither direction outlives the right to it, for a session or a key.
#[tokio::test]
async fn transfers_end_with_their_access() {
    let mut s = setup().await;
    let shell = Permissions {
        shell: true,
        ..Permissions::default()
    };
    let uri = format!("{}/content?path=/x", s.instance);
    let session = s.hub.session.clone();
    // The session last: it is needed to turn the key off.
    for (by_key, upload) in [(true, false), (true, true), (false, true)] {
        let token = match by_key {
            true => s.key(shell, false).await,
            false => session.clone(),
        };
        let res = if upload {
            // It never comes to its end by itself.
            let first = stream::iter([Ok::<_, std::io::Error>(Bytes::from("part"))]);
            let body = Body::from_stream(first.chain(stream::pending()));
            let size = [(header::CONTENT_LENGTH, "1000")];
            s.send(&token, Method::PUT, &uri, body, &size)
        } else {
            s.send(&token, Method::GET, &uri, Body::empty(), &[])
        };
        if by_key {
            let (id, op, _) = s.agent.req().await;
            assert_eq!(op, "incus.request");
            let instance = json!({"expanded_config": {}, "expanded_devices": {}});
            let body = json!({"type": "sync", "status_code": 200, "metadata": instance});
            let reply = json!({"status": 200, "body": body});
            s.agent.send(&res_ok(id, reply)).await;
        }
        let (id, _, _) = s.opening().await;
        s.opened(id).await;
        let download = if upload {
            assert_eq!(s.agent.next_binary().await, (id, b"part".to_vec()));
            None
        } else {
            s.agent.binary(id, b"{\"size\": 100}\nhalf").await;
            Some(res)
        };
        if by_key {
            sqlx::query("UPDATE api_keys SET enabled = 0")
                .execute(&s.hub.state.db)
                .await
                .unwrap();
        } else {
            logout(&s.hub, &session).await;
        }
        let closed = async { while !matches!(s.agent.msg().await, HubMsg::StreamClose { .. }) {} };
        let closed = timeout(Duration::from_secs(2), closed).await;
        assert!(closed.is_ok(), "key: {by_key}, upload: {upload}");
        if let Some(res) = download {
            assert!(res.await.unwrap().into_body().collect().await.is_err());
        }
        sqlx::query("DELETE FROM api_keys")
            .execute(&s.hub.state.db)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn an_upload_never_overruns_the_agent() {
    let mut s = setup().await;
    let size = 2 << 20;
    let piece = Bytes::from(vec![5; 100_000]);
    let mut left = size;
    let body = std::iter::from_fn(move || {
        let len = left.min(piece.len());
        left -= len;
        (len > 0).then(|| Ok::<_, std::io::Error>(piece.slice(..len)))
    });
    let uri = format!("{}/content?path=/new&overwrite=true", s.host);
    let res = s.put(&uri, size, Body::from_stream(stream::iter(body)));
    let (id, kind, args) = s.opening().await;
    assert_eq!(kind, "files.write");
    assert_eq!(
        args,
        json!({"path": "/new", "size": size, "overwrite": true})
    );
    s.opened(id).await;
    let (mut got, mut waiting) = (0, Vec::new());
    while got < size {
        match timeout(Duration::from_millis(200), s.agent.next_binary()).await {
            Ok((_, bytes)) => {
                got += bytes.len();
                waiting.push(bytes.len() as u32);
            }
            // The hub waits for the answers.
            Err(_) => {
                let unwritten: u32 = waiting.iter().sum();
                assert!((400_000..=512 << 10).contains(&unwritten), "{unwritten}");
                for len in waiting.drain(..) {
                    s.agent.binary(id, &len.to_be_bytes()).await;
                }
                // The acks of the answers come first.
                while let Ok(Some(message)) =
                    timeout(Duration::from_millis(20), s.agent.next()).await
                {
                    if let tokio_tungstenite::tungstenite::Message::Binary(b) = message {
                        let len = protocol::frame::decode(&b).unwrap().1.len();
                        got += len;
                        waiting.push(len as u32);
                    }
                }
            }
        }
    }
    for len in waiting {
        s.agent.binary(id, &len.to_be_bytes()).await;
    }
    s.close(id, None).await;
    assert_eq!(res.await.unwrap().status(), StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn an_upload_says_why_it_failed() {
    let mut s = setup().await;
    let uri = format!("{}/content?path=/new", s.instance);

    let res = s.put(&uri, 5, Body::from("hello"));
    let (id, _, args) = s.opening().await;
    assert_eq!(args["overwrite"], false);
    s.close(id, Some("exists")).await;
    let got = error_of(res.await.unwrap()).await;
    assert_eq!(got, (409, "file_exists".into()));

    // An empty file has no pieces.
    let res = s.put(&uri, 0, Body::empty());
    let (id, _, _) = s.opening().await;
    s.opened(id).await;
    s.close(id, None).await;
    assert_eq!(res.await.unwrap().status(), StatusCode::NO_CONTENT);

    // Shorter than it said: the agent is told by the end of the stream.
    let res = s.put(&uri, 50, Body::from("hello"));
    let (id, _, _) = s.opening().await;
    s.opened(id).await;
    assert_eq!(s.agent.next_binary().await, (id, b"hello".to_vec()));
    assert_eq!(s.agent.msg().await, HubMsg::StreamClose { stream_id: id });
    let got = error_of(res.await.unwrap()).await;
    assert_eq!(got, (400, "bad_request".into()));

    let token = s.hub.session.clone();
    let res = s.send(&token, Method::PUT, &uri, Body::from("hello"), &[]);
    let got = error_of(res.await.unwrap()).await;
    assert_eq!(got, (411, "length_required".into()));
}

#[tokio::test]
async fn host_files_need_a_fresh_code() {
    let mut s = setup().await;
    s.hub.clock.advance(session::FRESH);
    let token = s.hub.session.clone();
    let json = [(header::CONTENT_TYPE, "application/json")];
    for (method, uri, body) in [
        (Method::GET, format!("{}?path=/", s.host), ""),
        (Method::DELETE, format!("{}?path=/x", s.host), ""),
        (
            Method::POST,
            format!("{}/folder", s.host),
            r#"{"path":"/x"}"#,
        ),
        (
            Method::POST,
            format!("{}/move", s.host),
            r#"{"path":"/x","to":"/y"}"#,
        ),
        (Method::GET, format!("{}/content?path=/x", s.host), ""),
        (Method::PUT, format!("{}/content?path=/x", s.host), "x"),
        // No word about which hosts there are.
        (Method::GET, "/api/v1/hosts/none/files?path=/".into(), ""),
    ] {
        let res = s.send(&token, method.clone(), &uri, Body::from(body), &json);
        let got = error_of(res.await.unwrap()).await;
        assert_eq!(got, (403, "reauth_required".into()), "{method} {uri}");
    }
    let quiet = timeout(Duration::from_millis(200), s.agent.msg()).await;
    assert!(quiet.is_err(), "the agent got {quiet:?}");
    // An instance's files don't.
    let _res = s.get(&format!("{}?path=/", s.instance));
    assert_eq!(s.agent.req().await.1, "files.list");
}

/// As for a shell: a key needs more for an instance that opens the host.
#[tokio::test]
async fn a_key_needs_host_shell_for_a_privileged_instance() {
    let mut s = setup().await;
    let shell = Permissions {
        shell: true,
        ..Permissions::default()
    };
    let plain = s.key(shell, false).await;
    let strong = s.key(shell, true).await;
    let uri = format!("{}?path=/", s.instance);
    for (token, privileged, allowed) in [
        (&plain, "false", true),
        (&plain, "true", false),
        (&strong, "true", true),
    ] {
        let res = s.send(token, Method::GET, &uri, Body::empty(), &[]);
        let (id, op, _) = s.agent.req().await;
        assert_eq!(op, "incus.request");
        let config = json!({"security.privileged": privileged});
        let instance = json!({"expanded_config": config, "expanded_devices": {}});
        let body = json!({"type": "sync", "status_code": 200, "metadata": instance});
        let reply = json!({"status": 200, "body": body});
        s.agent.send(&res_ok(id, reply)).await;
        if allowed {
            let (id, op, _) = s.agent.req().await;
            assert_eq!(op, "files.list");
            let reply = json!({"entries": [], "truncated": false});
            s.agent.send(&res_ok(id, reply)).await;
            assert_eq!(res.await.unwrap().status(), StatusCode::OK);
        } else {
            let got = error_of(res.await.unwrap()).await;
            assert_eq!(got, (403, "key_forbidden".into()));
        }
    }
    // What a key has read is noted, without the path in it.
    let noted: Vec<(String, String, i64)> =
        sqlx::query_as("SELECT method, path, status FROM api_key_activity ORDER BY id")
            .fetch_all(&s.hub.state.db)
            .await
            .unwrap();
    let entry = |status| ("GET".to_owned(), s.instance.clone(), status);
    assert_eq!(noted, [entry(200), entry(403), entry(200)]);
}
