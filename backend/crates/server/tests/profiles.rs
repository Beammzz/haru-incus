//! The profiles of a host, against a scripted Incus.

use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use futures_util::StreamExt;
use serde_json::{Value, json};
use server::app::router;
use server::clock::Clock;
use server::instances::edit::api;
use server::keys::access::{KeyHosts, Level, Permissions, ReadLevel};
use server::keys::store::{self, NewKey};
use tokio_tungstenite::tungstenite::Message;
use tower::ServiceExt;

mod common;

use common::hub::{Auth, Ws, serve, try_connect_to};
use common::incus::{Env, env, incus, sync};

const ALL: &str = "/1.0/profiles?recursion=1&all-projects=true";

fn default_profile() -> Value {
    json!({
        "name": "default", "project": "default", "description": "Default Incus profile",
        "config": {},
        "devices": {
            "root": {"type": "disk", "path": "/", "pool": "default"},
            "eth0": {"type": "nic", "network": "incusbr0"},
        },
        "used_by": [
            "/1.0/instances/web?project=media",
            "/1.0/instances/web",
        ],
    })
}

fn web_profile() -> Value {
    json!({
        "name": "web", "project": "media", "description": "web servers",
        "config": {
            "limits.memory": "1GiB",
            "environment.TOKEN": "s3cret-token",
            "user.incusui.image": "docker.io/library/nginx:alpine",
            "volatile.uuid": "u1",
        },
        "devices": {"data": {"type": "disk", "source": "/srv/media", "path": "/media"}},
        "used_by": [],
    })
}

/// One that the hub wouldn't make.
fn spaced_profile() -> Value {
    json!({
        "name": "my profile", "project": "default", "description": "",
        "config": {}, "devices": {}, "used_by": [],
    })
}

/// An Incus with those profiles. With `etag` off it is an agent that gives no
/// version.
async fn setup(etag: bool) -> Env {
    env(incus(move |call| {
        let record = match call.path.as_str() {
            ALL => return sync(json!([web_profile(), spaced_profile(), default_profile()])),
            "/1.0/resources" => {
                let card = json!({"pci_address": "0000:01:00.0", "product": "A card"});
                return sync(json!({"gpu": {"cards": [card]}}));
            }
            "/1.0/profiles/default" => default_profile(),
            "/1.0/profiles/web?project=media" => web_profile(),
            "/1.0/profiles/my%20profile" => spaced_profile(),
            _ => {
                let error = json!({"type": "error", "error": "Profile not found"});
                return (404, error);
            }
        };
        let (status, mut body) = sync(record);
        if etag {
            body["etag"] = json!("\"p1\"");
        }
        (status, body)
    }))
    .await
}

fn url(env: &Env, rest: &str) -> String {
    format!("/api/v1/hosts/{}/profiles{rest}", env.host)
}

fn asked(env: &Env) -> Vec<String> {
    let calls = env.fake.calls().into_iter();
    calls
        .map(|call| call.path)
        .filter(|path| path.starts_with("/1.0/profiles"))
        .collect()
}

#[tokio::test]
async fn lists_every_project() {
    let env = setup(true).await;
    let (status, body) = env.hub.get(&url(&env, "")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(asked(&env), [ALL]);
    assert_eq!(
        body,
        json!([
            {
                "name": "default", "project": "default", "description": "Default Incus profile",
                "devices": ["eth0", "root"],
                "used_by": [
                    {"project": "default", "name": "web"},
                    {"project": "media", "name": "web"},
                ],
            },
            {
                "name": "my profile", "project": "default", "description": "",
                "devices": [], "used_by": [],
            },
            {
                "name": "web", "project": "media", "description": "web servers",
                "devices": ["data"], "used_by": [],
            },
        ])
    );
}

#[tokio::test]
async fn used_by_names_projects() {
    let env = setup(true).await;
    let (status, body) = env.hub.get(&url(&env, "/default")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["used_by"],
        json!([
            {"project": "default", "name": "web"},
            {"project": "media", "name": "web"},
        ])
    );
}

#[tokio::test]
async fn a_name_with_a_space_opens() {
    let env = setup(true).await;
    let (status, body) = env.hub.get(&url(&env, "/my%20profile")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(asked(&env), ["/1.0/profiles/my%20profile"]);
    assert_eq!(body["editable"]["kind"], "profile");
}

#[tokio::test]
async fn detail_has_the_version() {
    let env = setup(true).await;
    let request = Request::get(url(&env, "/web?project=media"))
        .header(header::AUTHORIZATION, format!("Bearer {}", env.hub.session))
        .body(Body::empty())
        .unwrap();
    let response = router(env.hub.state.clone())
        .oneshot(request)
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");

    let (status, body) = env.hub.get(&url(&env, "/web?project=media")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({
            "editable": {
                "version": api::version(&web_profile()),
                "kind": "profile",
                "running": false,
                "description": "web servers",
                "ephemeral": false,
                "profiles": [],
                "config": [
                    {"key": "environment.TOKEN", "value": "s3cret-token"},
                    {"key": "limits.memory", "value": "1GiB"},
                ],
                "devices": [{"name": "data", "props": [
                    {"key": "path", "value": "/media"},
                    {"key": "source", "value": "/srv/media"},
                    {"key": "type", "value": "disk"},
                ]}],
                "inherited": [],
                "gpus": [{"pci": "0000:01:00.0", "name": "A card"}],
            },
            "used_by": [],
        })
    );
}

#[tokio::test]
async fn an_agent_without_etag() {
    let env = setup(false).await;
    let (status, body) = env.hub.get(&url(&env, "/default")).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "agent_too_old", "{body}");
}

#[tokio::test]
async fn a_profile_that_is_not_there() {
    let env = setup(true).await;
    let (status, body) = env.hub.get(&url(&env, "/gone")).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"]["message"], "no such profile", "{body}");
}

#[tokio::test]
async fn names_that_change_the_path_are_refused() {
    let env = setup(true).await;
    for name in ["%2E", "%2E%2E", "a%2Fb", "a%0Ab"] {
        let (status, body) = env.hub.get(&url(&env, &format!("/{name}"))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{name}: {body}");
    }
    assert!(asked(&env).is_empty());
}

/// The next event, of those that `of` types.
async fn next_of(ws: &mut Ws, of: &[&str]) -> Value {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let Message::Text(text) = ws.next().await.expect("socket ended").unwrap() else {
                continue;
            };
            let event: Value = serde_json::from_str(&text).unwrap();
            if of.iter().any(|kind| event["type"] == *kind) {
                return event;
            }
        }
    })
    .await
    .expect("no event within 5 s")
}

/// A lifecycle event, as the agent forwards it.
fn happened(env: &Env, action: &str, source: &str) {
    let data = json!({"type": "lifecycle", "metadata": {"action": action, "source": source}});
    env.fake.events.send(data).unwrap();
}

#[tokio::test]
async fn profile_events() {
    let env = setup(true).await;
    let addr = serve(&env.hub).await;
    let now = server::auth::session::unix(env.hub.clock.now());
    let (_, key) = store::create(
        &env.hub.state.db,
        &NewKey {
            name: "all".into(),
            hosts: KeyHosts::All,
            permissions: Permissions {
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
            host_shell_until: None,
            expires_at: now + 86_400,
        },
        now,
    )
    .await
    .unwrap();

    for path in [url(&env, ""), url(&env, "/default")] {
        let (status, body) = env.hub.api(Method::GET, &path, Some(&key)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {body}");
        assert_eq!(body["error"]["code"], "key_forbidden", "{path}: {body}");
    }
    assert!(asked(&env).is_empty());

    let events = "/api/v1/events";
    let mut person = try_connect_to(addr, events, Auth::Bearer(&env.hub.session))
        .await
        .unwrap();
    let mut keyed = try_connect_to(addr, events, Auth::Bearer(&key))
        .await
        .unwrap();
    happened(&env, "profile-updated", "/1.0/profiles/default");
    // What the key may hear, after it.
    happened(&env, "instance-started", "/1.0/instances/web");

    let kinds = ["profiles.changed", "instance.changed"];
    assert_eq!(
        next_of(&mut person, &kinds).await,
        json!({"type": "profiles.changed", "host_id": env.host})
    );
    assert_eq!(
        next_of(&mut keyed, &kinds).await["type"],
        "instance.changed"
    );
}
