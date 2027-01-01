mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use protocol::{AgentMsg, RpcError};
use serde_json::{Value, json};
use server::app::router;
use server::keys::access::{KeyHosts, Permissions, ReadLevel};
use server::keys::store::{self, NewKey};
use tower::ServiceExt;

use common::hub::{Hub, T, res_ok};
use common::tls::AgentCert;

async fn get_raw(hub: &Hub, bearer: &str, uri: &str) -> (StatusCode, Option<String>, Value) {
    let req = Request::builder()
        .method(Method::GET)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
        .body(Body::empty())
        .unwrap();
    let res = router(hub.state.clone()).oneshot(req).await.unwrap();
    let status = res.status();
    let cache_control = res
        .headers()
        .get(header::CACHE_CONTROL)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, cache_control, body)
}

#[tokio::test]
async fn bad_query_parameters_are_400() {
    let hub = Hub::new().await;
    let cert = AgentCert::new();
    let host = hub.host("phone-1", Some(&cert)).await;
    let _agent = hub.agent(&host, &cert).await;

    for uri in [
        format!("/api/v1/hosts/{host}/logs"),
        format!("/api/v1/hosts/{host}/logs?unit=sshd"),
        format!("/api/v1/hosts/{host}/logs?unit=agent&lines=0"),
        format!("/api/v1/hosts/{host}/logs?unit=agent&lines=1001"),
        format!("/api/v1/hosts/{host}/logs?unit=hub&lines=-1"),
    ] {
        let (status, _, body) = get_raw(&hub, &hub.session, &uri).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}: {body}");
        assert_eq!(body["error"]["code"], "bad_request", "{uri}: {body}");
    }
}

#[tokio::test]
async fn defaults_to_200_lines_with_no_store_for_person_and_key() {
    let hub = Hub::new().await;
    let cert = AgentCert::new();
    let host = hub.host("phone-1", Some(&cert)).await;
    let mut agent = hub.agent(&host, &cert).await;

    let agent_task = tokio::spawn(async move {
        // 1. Person request with default lines
        let (id, op, args) = agent.req().await;
        assert_eq!(op, "host.logs");
        assert_eq!(args, json!({"unit": "agent", "lines": 200}));
        agent
            .send(&res_ok(
                id,
                json!({"text": "2026-12-24T00:00:00+0000 phone-1 incus-ui-agent: up\n", "truncated": false}),
            ))
            .await;

        // 2. API key request with explicit lines
        let (id, op, args) = agent.req().await;
        assert_eq!(op, "host.logs");
        assert_eq!(args, json!({"unit": "hub", "lines": 50}));
        agent
            .send(&res_ok(
                id,
                json!({"text": "hub line\n", "truncated": true}),
            ))
            .await;
    });

    // Works for a person (session) with Cache-Control: no-store.
    let (status, cc, body) = get_raw(
        &hub,
        &hub.session,
        &format!("/api/v1/hosts/{host}/logs?unit=agent"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(cc.as_deref(), Some("no-store"));
    assert_eq!(
        body,
        json!({"text": "2026-12-24T00:00:00+0000 phone-1 incus-ui-agent: up\n", "truncated": false})
    );

    // Works for an API key with system_logs: read.
    let (_, token) = store::create(
        &hub.state.db,
        &NewKey {
            name: "log-reader".into(),
            hosts: KeyHosts::All,
            permissions: Permissions {
                system_logs: ReadLevel::Read,
                ..Permissions::default()
            },
            host_shell_until: None,
            expires_at: T as i64 + 86_400,
        },
        T as i64,
    )
    .await
    .unwrap();
    let (status, cc, body) = get_raw(
        &hub,
        &token,
        &format!("/api/v1/hosts/{host}/logs?unit=hub&lines=50"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(cc.as_deref(), Some("no-store"));
    assert_eq!(body, json!({"text": "hub line\n", "truncated": true}));

    agent_task.await.unwrap();
}

#[tokio::test]
async fn maps_no_such_unit_to_404_and_unknown_op_to_409() {
    let hub = Hub::new().await;
    let cert = AgentCert::new();
    let host = hub.host("phone-2", Some(&cert)).await;
    let mut agent = hub.agent(&host, &cert).await;

    let agent_task = tokio::spawn(async move {
        let (id, op, _) = agent.req().await;
        assert_eq!(op, "host.logs");
        agent
            .send(&AgentMsg::Res {
                id,
                ok: false,
                data: None,
                error: Some(RpcError {
                    code: "no_such_unit".into(),
                    message: "this host does not run the hub".into(),
                }),
            })
            .await;

        let (id, op, _) = agent.req().await;
        assert_eq!(op, "host.logs");
        agent
            .send(&AgentMsg::Res {
                id,
                ok: false,
                data: None,
                error: Some(RpcError {
                    code: "unknown_op".into(),
                    message: "unknown op \"host.logs\"".into(),
                }),
            })
            .await;
    });

    let (status, _, body) = get_raw(
        &hub,
        &hub.session,
        &format!("/api/v1/hosts/{host}/logs?unit=hub"),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"]["code"], "not_found");

    let (status, _, body) = get_raw(
        &hub,
        &hub.session,
        &format!("/api/v1/hosts/{host}/logs?unit=agent"),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "conflict");
    assert_eq!(
        body["error"]["message"],
        "update HaruIncus on this host first"
    );

    agent_task.await.unwrap();
}
