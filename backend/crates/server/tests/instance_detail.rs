//! `GET /hosts/{host}/instances/{name}` over the real agent listener.

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use serde_json::{Value, json};
use server::app::router;
use server::hosts::status::HostStatus;
use tower::ServiceExt;

mod common;

use common::hub::Hub;
use common::incus::{Call, Env, env, fixture, incus, sync};

/// The fixture's record of `name`, as `?recursion=1` on the instance gives it.
fn record(name: &str) -> Value {
    fixture()
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == name)
        .unwrap()
        .clone()
}

fn error(status: u16, text: &str) -> (u16, Value) {
    (
        status,
        json!({"type": "error", "error": text, "error_code": status}),
    )
}

/// An Incus that knows the fixture's instances one by one.
fn by_name(call: &Call) -> (u16, Value) {
    let name = call
        .path
        .strip_prefix("/1.0/instances/")
        .and_then(|p| p.strip_suffix("?recursion=1"))
        .unwrap_or_else(|| panic!("unexpected {} {}", call.method, call.path));
    match name {
        "nope" => error(404, "Instance not found"),
        "broken" => error(500, "disk on fire"),
        _ => sync(record(name)),
    }
}

fn path(env: &Env, name: &str) -> String {
    format!("/api/v1/hosts/{}/instances/{name}", env.host)
}

async fn detail(name: &str) -> Value {
    let env = env(incus(by_name)).await;
    let (status, body) = env.hub.get(&path(&env, name)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

#[tokio::test]
async fn detail_maps_a_running_container() {
    let d = detail("App-CT").await;
    assert_eq!(d["summary"]["name"], "App-CT");
    assert_eq!(d["summary"]["host_name"], "web-1");
    assert_eq!(d["summary"]["kind"], "container");
    assert_eq!(d["summary"]["stale"], false);
    assert_eq!(d["architecture"], "x86_64");
    assert_eq!(d["ephemeral"], false);
    // 2026-12-20T05:54:36Z
    let run = &d["running"];
    assert_eq!(run["started_at"], 1_797_746_076);
    assert_eq!(run["cpu_ns"], 59_109_650_000_u64);
    assert_eq!(run["cpu_allocated"], 1_000_000_000);
    assert_eq!(run["memory_used"], 259_923_968);
    assert_eq!(run["memory_total"], 384_000_000);
    assert_eq!(run["processes"], 20);
    assert!(run["sampled_at_ms"].as_i64().unwrap() > 0);
    assert_eq!(
        d["disks"],
        json!([{"name": "root", "used": 183_377_920, "total": 3_221_225_472_u64}])
    );
    let addresses = d["addresses"].as_array().unwrap();
    assert!(addresses.contains(
        &json!({"nic": "eth0", "family": "inet", "address": "192.0.2.10", "role": "main"})
    ));
    for a in addresses {
        let ip = a["address"].as_str().unwrap();
        assert!(!ip.starts_with("fe80::") && ip != "127.0.0.1", "{ip}");
    }
    let devices = d["devices"].as_array().unwrap();
    assert_eq!(devices[1]["name"], "root");
    assert!(
        devices[1]["props"]
            .as_array()
            .unwrap()
            .contains(&json!({"key": "pool", "value": "nvme"}))
    );
}

#[tokio::test]
async fn detail_of_a_stopped_vm() {
    let d = detail("Win-VM").await;
    assert_eq!(d["summary"]["kind"], "vm");
    assert_eq!(d["running"], Value::Null);
    assert_eq!(d["disks"][0]["used"], 26_401_972_224_u64);
}

#[tokio::test]
async fn detail_without_any_state_still_maps() {
    let d = detail("oci-probe").await;
    assert_eq!(d["running"], Value::Null);
    assert_eq!(d["disks"], json!([]));
    assert_eq!(d["addresses"], json!([]));
}

/// The app words its questions by these, so the list has them too.
#[tokio::test]
async fn detail_summary_says_what_a_new_version_is_for() {
    let env = env(incus(|_: &Call| {
        let mut new = record("App-CT");
        new["config"]["user.incusui.new_for"] = json!("App-CT");
        sync(new)
    }))
    .await;
    let (_, new) = env.hub.get(&path(&env, "App-CT")).await;
    assert_eq!(new["summary"]["new_for"], "App-CT");
}

#[tokio::test]
async fn detail_hides_volatile_config() {
    let d = detail("App-CT").await;
    let config = d["config"].as_array().unwrap();
    assert!(config.contains(&json!({"key": "limits.memory", "value": "384MB"})));
    assert!(
        config
            .iter()
            .all(|e| !e["key"].as_str().unwrap().starts_with("volatile."))
    );
}

#[tokio::test]
async fn detail_is_no_store() {
    let env = env(incus(by_name)).await;
    let req = Request::get(path(&env, "App-CT"))
        .header(header::AUTHORIZATION, format!("Bearer {}", env.hub.session))
        .body(Body::empty())
        .unwrap();
    let res = router(env.hub.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store");
}

#[tokio::test]
async fn detail_needs_a_session() {
    let hub = Hub::new().await;
    let (status, _) = hub
        .api(
            axum::http::Method::GET,
            "/api/v1/hosts/h/instances/web",
            None,
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn detail_unknown_instance_is_404() {
    let env = env(incus(by_name)).await;
    let (status, body) = env.hub.get(&path(&env, "nope")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"]["code"], "not_found");
    assert_eq!(body["error"]["message"], "no such instance or snapshot");
}

#[tokio::test]
async fn detail_unknown_host_is_404() {
    let hub = Hub::new().await;
    let (status, body) = hub.get("/api/v1/hosts/nope/instances/web").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"]["message"], "no such host");
}

#[tokio::test]
async fn detail_bad_name_is_400() {
    let env = env(incus(by_name)).await;
    let (status, _) = env.hub.get(&path(&env, "a%2Fb")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn detail_on_offline_host_is_409_now() {
    let hub = Hub::new().await;
    let host = hub.host("web-1", None).await;
    assert_ne!(hub.status(&host), Some(HostStatus::Online));
    let started = std::time::Instant::now();
    let (status, body) = hub
        .get(&format!("/api/v1/hosts/{host}/instances/web"))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"]["code"], "host_offline");
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
}

#[tokio::test]
async fn detail_incus_error_keeps_its_text() {
    let env = env(incus(by_name)).await;
    let (status, body) = env.hub.get(&path(&env, "broken")).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(body["error"]["code"], "incus_error");
    assert_eq!(body["error"]["message"], "disk on fire");
}

/// `GET .../web/log` when the agent answers `body` to the console request.
async fn log(status: u16, body: Value) -> (StatusCode, Value) {
    let env = env(incus(move |call| {
        assert_eq!(call.path, "/1.0/instances/web/console");
        assert!(call.text, "a log is asked for as text");
        (status, body.clone())
    }))
    .await;
    env.hub.get(&format!("{}/log", path(&env, "web"))).await
}

#[tokio::test]
async fn log_is_returned_as_text() {
    let (status, body) = log(200, json!("line 1\r\nline 2\n")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({"text": "line 1\r\nline 2\n", "truncated": false})
    );
}

#[tokio::test]
async fn log_keeps_the_last_256_kib() {
    // 2 bytes per character, and an odd byte so the cut lands inside one.
    let long = format!("{}x", "é".repeat(150 * 1024));
    let (status, body) = log(200, json!(long)).await;
    assert_eq!(status, StatusCode::OK);
    let text = body["text"].as_str().unwrap();
    assert_eq!(body["truncated"], true);
    assert_eq!(text.len(), 256 * 1024 - 1);
    assert!(text.starts_with('é') && text.ends_with("éx"));
}

#[tokio::test]
async fn log_from_an_old_agent_that_parsed_it() {
    assert_eq!(log(200, json!({"a": 1})).await.1["text"], "{\"a\":1}");
    assert_eq!(log(200, Value::Null).await.1["text"], "");
}

#[tokio::test]
async fn log_unknown_instance_is_404() {
    let (status, body) = log(404, error(404, "Instance not found").1).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"]["message"], "no such instance or snapshot");
}

#[tokio::test]
async fn detail_says_which_profile_a_device_is_from() {
    let env = env(incus(|call| {
        let disk = |source: &str| json!({"type": "disk", "pool": "p", "source": source});
        match call.path.as_str() {
            "/1.0/instances/App-CT?recursion=1" => {
                let mut record = record("App-CT");
                record["profiles"] = json!(["default", "my lan"]);
                record["devices"] = json!({"own": disk("a"), "over": disk("b")});
                record["expanded_devices"] = json!({
                    "own": disk("a"), "over": disk("b"), "root": disk("r"),
                    "both": disk("c"), "lan": disk("d"),
                });
                sync(record)
            }
            "/1.0/profiles/default" => sync(json!({"devices": {
                "over": disk("x"), "root": disk("r"), "both": disk("x"),
            }})),
            "/1.0/profiles/my%20lan" => sync(json!({"devices": {
                "both": disk("c"), "lan": disk("d"),
            }})),
            _ => error(404, "not found"),
        }
    }))
    .await;
    let (status, d) = env.hub.get(&path(&env, "App-CT")).await;
    assert_eq!(status, StatusCode::OK, "{d}");
    let from: Vec<_> = d["devices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|device| (device["name"].as_str().unwrap(), device["profile"].as_str()))
        .collect();
    assert_eq!(
        from,
        [
            // Two profiles have it: the last one wins, as in Incus.
            ("both", Some("my lan")),
            ("lan", Some("my lan")),
            // The instance's own takes the place of the profile's.
            ("over", None),
            ("own", None),
            ("root", Some("default")),
        ]
    );
}

#[tokio::test]
async fn detail_without_a_readable_profile_still_answers() {
    let env = env(incus(|call| match call.path.as_str() {
        "/1.0/instances/App-CT?recursion=1" => {
            let mut record = record("App-CT");
            record["devices"] = json!({});
            record["expanded_devices"] = json!({"root": {"type": "disk"}});
            sync(record)
        }
        _ => error(500, "no"),
    }))
    .await;
    let (status, d) = env.hub.get(&path(&env, "App-CT")).await;
    assert_eq!(status, StatusCode::OK, "{d}");
    // Left out, as an older hub does: the app takes both the same way.
    assert!(d["devices"][0].get("profile").is_none(), "{d}");
}
