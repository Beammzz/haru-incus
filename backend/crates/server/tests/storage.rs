//! `GET /api/v1/hosts/{host}/storage`: pools, volumes, buckets and S3.

use axum::http::StatusCode;
use serde_json::{Value, json};

mod common;

use common::hub::Hub;
use common::incus::{Call, Env, env, incus, sync};

const POOLS: &str = "/1.0/storage-pools?recursion=1";
const NETWORKS: &str = "/1.0/networks?recursion=1";

fn error(status: u16, text: &str) -> (u16, Value) {
    (
        status,
        json!({"type": "error", "error": text, "error_code": status}),
    )
}

/// An Incus with a `dir` pool, a `ceph` pool (no buckets), and a bridge.
fn answer(address: &str, bridge: bool, call: &Call) -> (u16, Value) {
    match call.path.as_str() {
        "/1.0" => sync(json!({
            "config": {"core.storage_buckets_address": address},
            "environment": {"certificate": "PEM", "server_name": "host-1"},
        })),
        POOLS => sync(json!([
            {"name": "local pool", "driver": "dir"},
            {"name": "far", "driver": "ceph"},
        ])),
        NETWORKS => sync(if bridge {
            json!([
                {"name": "eth0", "type": "physical", "managed": false, "config": {}},
                {"name": "br0", "type": "bridge", "managed": true,
                 "config": {"ipv4.address": "192.0.2.1/24", "ipv6.address": "2001:db8::1/64"}},
            ])
        } else {
            json!([])
        }),
        "/1.0/storage-pools/local%20pool/resources" => {
            sync(json!({"space": {"used": 10, "total": 100}}))
        }
        "/1.0/storage-pools/far/resources" => error(500, "no"),
        "/1.0/storage-pools/local%20pool/volumes/custom?recursion=1" => sync(json!([
            {"name": "data", "content_type": "filesystem", "config": {"size": "2GiB"},
             "used_by": [
                "/1.0/instances/web?project=default",
                "/1.0/instances/web",
                "/1.0/instances/web/snapshots/s0",
                "/1.0/profiles/my%20profile",
             ]},
            {"name": "data/snap0", "content_type": "filesystem", "config": {}, "used_by": []},
            {"name": "disk", "content_type": "block", "config": {"size": "1000000"}, "used_by": []},
            {"name": "debian", "content_type": "iso", "config": {}},
        ])),
        "/1.0/storage-pools/far/volumes/custom?recursion=1" => sync(json!([])),
        "/1.0/storage-pools/local%20pool/buckets?recursion=1" => sync(json!([
            {"name": "photos", "config": {"size": "5GB"}, "s3_url": "https://[::]:8555/photos"},
        ])),
        "/1.0/storage-pools/far/buckets?recursion=1" => {
            error(400, "Storage pool driver \"ceph\" does not support buckets")
        }
        "/1.0/storage-pools/local%20pool/buckets/photos/keys" => sync(json!([
            {"name": "a", "access-key": "access", "secret-key": "secret-key"},
            {"name": "b", "access-key": "access", "secret-key": "secret-key"},
        ])),
        _ => error(404, "not found"),
    }
}

async fn storage_env(address: &'static str, bridge: bool) -> Env {
    env(incus(move |call| answer(address, bridge, call))).await
}

async fn storage(env: &Env) -> (StatusCode, Value) {
    let path = format!("/api/v1/hosts/{}/storage", env.host);
    env.hub.get(&path).await
}

#[tokio::test]
async fn lists_pools_volumes_and_buckets() {
    let env = storage_env("192.0.2.1:8555", true).await;
    let (status, body) = storage(&env).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["pools"],
        json!([
            {"name": "far", "driver": "ceph", "used": null, "total": null, "buckets": false},
            {"name": "local pool", "driver": "dir", "used": 10, "total": 100, "buckets": true},
        ])
    );
    assert_eq!(
        body["volumes"],
        json!([
            {"pool": "local pool", "name": "data", "kind": "filesystem", "size": 2147483648u64,
             "instances": ["web"], "profiles": ["my profile"]},
            {"pool": "local pool", "name": "debian", "kind": "iso", "size": null,
             "instances": [], "profiles": []},
            {"pool": "local pool", "name": "disk", "kind": "block", "size": 1000000,
             "instances": [], "profiles": []},
        ])
    );
    assert_eq!(
        body["buckets"],
        json!([{"pool": "local pool", "name": "photos", "size": 5000000000u64, "keys": 2,
                "url": "https://192.0.2.1:8555/photos"}])
    );
    assert_eq!(
        body["s3"],
        json!({"mode": "bridge", "address": "192.0.2.1:8555", "network": "br0",
               "certificate": "PEM", "server_name": "host-1"})
    );
}

#[tokio::test]
async fn pool_without_resources() {
    let env = storage_env("", false).await;
    let (status, body) = storage(&env).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["pools"][0]["used"], Value::Null);
    assert_eq!(body["pools"][0]["total"], Value::Null);
    assert_eq!(body["pools"][1]["total"], json!(100));
}

#[tokio::test]
async fn another_failure_fails_the_request() {
    let env = env(incus(|call| {
        if call.path.ends_with("/buckets?recursion=1") {
            error(500, "database is locked")
        } else {
            answer("", false, call)
        }
    }))
    .await;
    let (status, body) = storage(&env).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    assert_eq!(body["error"]["message"], "database is locked");
}

/// The address, whether a bridge has `192.0.2.1`, then the mode, the bridge and
/// the bucket's URL.
type S3Case = (
    &'static str,
    bool,
    &'static str,
    Option<&'static str>,
    Option<&'static str>,
);

#[tokio::test]
async fn s3_modes() {
    let cases: [S3Case; 9] = [
        ("", true, "off", None, None),
        (
            ":8555",
            true,
            "everywhere",
            None,
            Some("https://host-1:8555/photos"),
        ),
        (
            "0.0.0.0:8555",
            true,
            "everywhere",
            None,
            Some("https://host-1:8555/photos"),
        ),
        (
            "[::]:8555",
            true,
            "everywhere",
            None,
            Some("https://host-1:8555/photos"),
        ),
        (
            "192.0.2.1:9000",
            true,
            "bridge",
            Some("br0"),
            Some("https://192.0.2.1:9000/photos"),
        ),
        (
            "[2001:db8:0::1]:8555",
            true,
            "bridge",
            Some("br0"),
            Some("https://[2001:db8::1]:8555/photos"),
        ),
        // Incus takes its default port when there is none.
        (
            "192.0.2.1",
            true,
            "bridge",
            Some("br0"),
            Some("https://192.0.2.1:8555/photos"),
        ),
        ("192.0.2.1:8555", false, "broken", None, None),
        ("198.51.100.1:8555", true, "broken", None, None),
    ];
    for (address, bridge, mode, network, url) in cases {
        let env = storage_env(address, bridge).await;
        let (status, body) = storage(&env).await;
        assert_eq!(status, StatusCode::OK, "{address}: {body}");
        let s3 = &body["s3"];
        assert_eq!(s3["mode"], mode, "{address} {bridge}");
        assert_eq!(s3["network"], json!(network), "{address} {bridge}");
        let given = (!address.is_empty()).then_some(address);
        assert_eq!(s3["address"], json!(given), "{address}");
        assert_eq!(body["buckets"][0]["url"], json!(url), "{address} {bridge}");
    }
}

#[tokio::test]
async fn no_secret_in_storage() {
    let env = storage_env("", true).await;
    let (status, body) = storage(&env).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["buckets"][0]["keys"], 2);
    assert!(!body.to_string().contains("secret-key"), "{body}");
    // Never asked with `recursion`, which would give the secrets.
    let keys = "/1.0/storage-pools/local%20pool/buckets/photos/keys";
    assert_eq!(env.fake.count("GET", keys), 1);
}

#[tokio::test]
async fn offline_host() {
    let hub = Hub::new().await;
    let host = hub.host("web-2", None).await;
    for path in ["storage", "networks"] {
        let (status, body) = hub.get(&format!("/api/v1/hosts/{host}/{path}")).await;
        assert_eq!(status, StatusCode::CONFLICT, "{path}: {body}");
        assert_eq!(body["error"]["code"], "host_offline");
    }
}
