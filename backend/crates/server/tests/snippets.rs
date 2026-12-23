//! `/api/v1/cloud-init/snippets`: named copies of a cloud-init text.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};

mod common;

use common::hub::{Hub, T};

const URL: &str = "/api/v1/cloud-init/snippets";
const TEXT: &str = "#cloud-config\npackages:\n  - htop\n";

async fn put(hub: &Hub, path: &str, body: Value) -> (StatusCode, Value) {
    hub.request(Method::PUT, path, Some(&hub.session), &[], Some(body))
        .await
}

async fn delete(hub: &Hub, path: &str) -> (StatusCode, Value) {
    hub.api(Method::DELETE, path, Some(&hub.session)).await
}

/// Create a snippet and give its path.
async fn create(hub: &Hub, name: &str) -> String {
    let (status, body) = hub.post(URL, json!({"name": name, "text": TEXT})).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    format!("{URL}/{}", body["id"])
}

fn error(code: &str, message: &str) -> Value {
    json!({"error": {"code": code, "message": message}})
}

#[tokio::test]
async fn crud() {
    let hub = Hub::new().await;
    assert_eq!(hub.get(URL).await, (StatusCode::OK, json!([])));

    let (status, made) = hub.post(URL, json!({"name": "web", "text": TEXT})).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    let id = made["id"].as_i64().expect("an integer id");
    let want = json!({"id": id, "name": "web", "text": TEXT, "updated_at": T});
    assert_eq!(made, want);
    let path = format!("{URL}/{id}");
    assert_eq!(hub.get(&path).await, (StatusCode::OK, want));

    hub.clock.advance(Duration::from_secs(60));
    let text = "#!/bin/sh\necho hi\n";
    let want = json!({"id": id, "name": "script", "text": text, "updated_at": T + 60});
    let changed = put(&hub, &path, json!({"name": "script", "text": text})).await;
    assert_eq!(changed, (StatusCode::OK, want.clone()));
    assert_eq!(hub.get(&path).await, (StatusCode::OK, want));

    assert_eq!(
        delete(&hub, &path).await,
        (StatusCode::NO_CONTENT, Value::Null)
    );
    assert_eq!(hub.get(&path).await.0, StatusCode::NOT_FOUND);
    assert_eq!(hub.get(URL).await, (StatusCode::OK, json!([])));
}

#[tokio::test]
async fn the_list_has_no_texts() {
    let hub = Hub::new().await;
    create(&hub, "web").await;
    create(&hub, "db").await;
    let (status, list) = hub.get(URL).await;
    assert_eq!(status, StatusCode::OK);
    // By name, and nothing but these three fields.
    let want = json!([
        {"id": 2, "name": "db", "updated_at": T},
        {"id": 1, "name": "web", "updated_at": T},
    ]);
    assert_eq!(list, want);
}

#[tokio::test]
async fn names_are_checked_and_unique() {
    let hub = Hub::new().await;
    let bad = error(
        "bad_request",
        "name: 1 to 60 characters, no control characters",
    );
    let long = "é".repeat(61);
    let web = create(&hub, "web").await;
    let db = create(&hub, "db").await;
    for name in ["", "   ", "a\nb", "a\u{7f}", long.as_str()] {
        let body = json!({"name": name, "text": TEXT});
        let refused = (StatusCode::BAD_REQUEST, bad.clone());
        assert_eq!(hub.post(URL, body.clone()).await, refused, "{name:?}");
        assert_eq!(put(&hub, &web, body).await, refused, "{name:?}");
    }
    // 60 characters, not bytes, counted after trimming.
    let longest = "é".repeat(60);
    let body = json!({"name": format!("  {longest}\t"), "text": TEXT});
    let (status, made) = hub.post(URL, body).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    assert_eq!(made["name"], longest);

    let taken = (
        StatusCode::CONFLICT,
        error("conflict", "there is already a snippet with this name"),
    );
    let body = json!({"name": " web ", "text": TEXT});
    assert_eq!(hub.post(URL, body.clone()).await, taken);
    assert_eq!(put(&hub, &db, body.clone()).await, taken);
    assert_eq!(hub.get(&db).await.1["name"], "db");
    // Its own name is fine.
    assert_eq!(put(&hub, &web, body).await.0, StatusCode::OK);
}

#[tokio::test]
async fn the_text_is_checked() {
    let hub = Hub::new().await;
    let web = create(&hub, "web").await;
    let long = format!("#!/bin/sh\n{}", "a".repeat(64 * 1024));
    for (text, message) in [
        (long.as_str(), "text: at most 64 KiB"),
        (
            "password: hunter2",
            "text: has to start with #cloud-config or #!",
        ),
        (
            "#cloud-config\npassword: \"hunter2",
            "text: line 2, column 11: not valid YAML",
        ),
    ] {
        let body = json!({"name": "new", "text": text});
        let refused = (StatusCode::BAD_REQUEST, error("bad_request", message));
        assert_eq!(hub.post(URL, body.clone()).await, refused);
        assert_eq!(put(&hub, &web, body).await, refused);
    }
    // A body of the wrong shape is not quoted back.
    let body = json!({"name": "new", "text": ["hunter2"]});
    let refused = (
        StatusCode::BAD_REQUEST,
        error(
            "bad_request",
            "expected {\"name\": string, \"text\": string}",
        ),
    );
    assert_eq!(hub.post(URL, body.clone()).await, refused);
    assert_eq!(put(&hub, &web, body).await, refused);
    // Nothing was added or changed.
    assert_eq!(hub.get(URL).await.1.as_array().unwrap().len(), 1);
    assert_eq!(hub.get(&web).await.1["text"], TEXT);
}

#[tokio::test]
async fn unknown_id_is_404() {
    let hub = Hub::new().await;
    create(&hub, "web").await;
    let missing = (StatusCode::NOT_FOUND, error("not_found", "no such snippet"));
    for id in ["99", "web"] {
        let path = format!("{URL}/{id}");
        assert_eq!(hub.get(&path).await, missing);
        // Also with a name that another snippet has.
        let body = json!({"name": "web", "text": TEXT});
        assert_eq!(put(&hub, &path, body).await, missing);
        assert_eq!(delete(&hub, &path).await, missing);
    }
}

#[tokio::test]
async fn needs_a_session_and_csrf() {
    let hub = Hub::new().await;
    let path = create(&hub, "web").await;
    let body = json!({"name": "new", "text": TEXT});
    let routes = [
        (Method::GET, URL, None),
        (Method::POST, URL, Some(&body)),
        (Method::GET, path.as_str(), None),
        (Method::PUT, path.as_str(), Some(&body)),
        (Method::DELETE, path.as_str(), None),
    ];
    let cookie = format!("__Host-session={}", hub.session);
    for (method, path, body) in routes {
        let (status, reply) = hub
            .request(method.clone(), path, None, &[], body.cloned())
            .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path}: {reply}");
        if method == Method::GET {
            continue;
        }
        let headers = [("cookie", cookie.as_str())];
        let (status, reply) = hub
            .request(method.clone(), path, None, &headers, body.cloned())
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}: {reply}");
        assert_eq!(reply["error"]["code"], "csrf");
    }
    let headers = [("cookie", cookie.as_str()), ("x-incus-ui", "1")];
    let (status, reply) = hub
        .request(Method::POST, URL, None, &headers, Some(body))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{reply}");
}

#[tokio::test]
async fn an_id_is_never_used_again() {
    let hub = Hub::new().await;
    create(&hub, "web").await;
    let newest = create(&hub, "db").await;
    assert_eq!(delete(&hub, &newest).await.0, StatusCode::NO_CONTENT);
    assert_ne!(create(&hub, "db").await, newest);
    // So a stale page reaches nothing.
    assert_eq!(hub.get(&newest).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_list_ignores_case() {
    let hub = Hub::new().await;
    // Case still counts for what is taken.
    for name in ["web", "beta", "Web", "Alpha"] {
        create(&hub, name).await;
    }
    let (_, list) = hub.get(URL).await;
    let names: Vec<&str> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|snippet| snippet["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Alpha", "beta", "Web", "web"]);
}

#[tokio::test]
async fn a_text_of_64_kib_is_taken() {
    let hub = Hub::new().await;
    let start = "#!/bin/sh\n";
    let text = format!("{start}{}", "a".repeat(64 * 1024 - start.len()));
    assert_eq!(text.len(), 64 * 1024);
    let body = json!({"name": "big", "text": text});
    let (status, made) = hub.post(URL, body).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    assert_eq!(made["text"], text);
}
