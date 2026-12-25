//! `GET /api/v1/hosts/{host}/networks`.

use axum::http::StatusCode;
use serde_json::{Value, json};

mod common;

use common::incus::{env, incus, sync};

async fn networks(records: Value) -> Value {
    let env = env(incus(move |call| {
        assert_eq!(call.path, "/1.0/networks?recursion=1");
        sync(records.clone())
    }))
    .await;
    let path = format!("/api/v1/hosts/{}/networks", env.host);
    let (status, body) = env.hub.get(&path).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

#[tokio::test]
async fn managed_and_unmanaged() {
    let body = networks(json!([
        {"name": "lo", "type": "loopback", "managed": false, "config": {}, "used_by": []},
        {"name": "incusbr0", "type": "bridge", "managed": true, "description": "guests",
         "config": {
             "ipv4.address": "192.0.2.1/24", "ipv4.nat": "true",
             "ipv4.dhcp.ranges": "192.0.2.10-192.0.2.20",
             "ipv6.address": "none", "ipv6.dhcp": "false",
         },
         "used_by": [
             "/1.0/instances/web", "/1.0/instances/web", "/1.0/profiles/default",
             "/1.0/networks/other",
         ]},
        {"name": "br0", "type": "bridge", "managed": false, "description": ""},
    ]))
    .await;
    let unset = json!({"address": null, "nat": false, "dhcp": true, "ranges": null});
    assert_eq!(
        body,
        json!([
            {"name": "br0", "kind": "bridge", "managed": false, "description": "",
             "ipv4": unset, "ipv6": unset, "other": {}, "instances": [], "profiles": []},
            {"name": "incusbr0", "kind": "bridge", "managed": true, "description": "guests",
             "ipv4": {"address": "192.0.2.1/24", "nat": true, "dhcp": true,
                      "ranges": "192.0.2.10-192.0.2.20"},
             "ipv6": {"address": null, "nat": false, "dhcp": false, "ranges": null},
             "other": {}, "instances": ["web"], "profiles": ["default"]},
        ])
    );
}

#[tokio::test]
async fn other_settings_are_listed() {
    let body = networks(json!([
        {"name": "incusbr0", "type": "bridge", "managed": true,
         "config": {"dns.domain": "lan", "ipv4.nat": "true", "ipv4.firewall": "false"}},
    ]))
    .await;
    assert_eq!(
        body[0]["other"],
        json!({"dns.domain": "lan", "ipv4.firewall": "false"})
    );
}
