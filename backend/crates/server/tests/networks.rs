//! `/api/v1/hosts/{host}/networks`.

use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

use axum::http::StatusCode;
use serde_json::{Value, json};

mod common;

use common::incus::{Call, Env, env, incus, sync};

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

/// A card of an instance is checked in the instance's project, so that is
/// where its form reads them.
#[tokio::test]
async fn the_networks_of_a_project() {
    let env = env(incus(move |call| {
        assert_eq!(call.path, "/1.0/networks?recursion=1&project=media");
        sync(json!([{"name": "lan", "type": "ovn", "managed": true}]))
    }))
    .await;
    let path = format!("/api/v1/hosts/{}/networks", env.host);
    let (status, body) = env.hub.get(&format!("{path}?project=media")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body[0]["name"], "lan");
    let (status, body) = env.hub.get(&format!("{path}?project=a%2Fb")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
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

/// An Incus with the bridge `incusbr0` as `config` and `used_by` say, a
/// `macvlan` and the unmanaged `br0`.
fn answer(config: &Value, used_by: &Value, call: &Call) -> (u16, Value) {
    if call.method != "GET" {
        return sync(json!({}));
    }
    let network = |name: &str, kind: &str, managed: bool, config: Value, used_by: Value| {
        sync(json!({
            "name": name, "type": kind, "managed": managed, "description": "guests",
            "config": config, "used_by": used_by,
        }))
    };
    match call.path.as_str() {
        // S3 is off; with it on, see `buckets.rs`.
        "/1.0" => sync(json!({"config": {}})),
        "/1.0/networks/incusbr0" => {
            network("incusbr0", "bridge", true, config.clone(), used_by.clone())
        }
        "/1.0/networks/mac0" => network("mac0", "macvlan", true, json!({}), json!([])),
        "/1.0/networks/br0" => network("br0", "bridge", false, json!({}), json!([])),
        _ => (
            404,
            json!({"type": "error", "error": "Network not found", "error_code": 404}),
        ),
    }
}

async fn bridge_env(config: Value, used_by: Value) -> Env {
    env(incus(move |call| answer(&config, &used_by, call))).await
}

/// What the bridge of most tests has.
fn config() -> Value {
    json!({
        "ipv4.address": "192.0.2.1/24", "ipv4.nat": "true",
        "ipv4.dhcp.ranges": "192.0.2.10-192.0.2.20",
        "ipv6.address": "none", "dns.domain": "lan",
    })
}

/// [`config`] as the app sends it back.
fn ipv4() -> Value {
    json!({"address": "192.0.2.1/24", "nat": true, "dhcp": true,
           "ranges": "192.0.2.10-192.0.2.20"})
}

fn off() -> Value {
    json!({"address": "none", "nat": false, "dhcp": false})
}

fn url(env: &Env, rest: &str) -> String {
    format!("/api/v1/hosts/{}/networks{rest}", env.host)
}

fn writes(env: &Env) -> Vec<Call> {
    let calls = env.fake.calls();
    calls.into_iter().filter(|c| c.method != "GET").collect()
}

async fn create(env: &Env, body: Value) -> (StatusCode, Value) {
    env.hub.post(&url(env, ""), body).await
}

async fn patch(env: &Env, name: &str, body: Value) -> (StatusCode, Value) {
    let path = url(env, &format!("/{name}"));
    env.hub.patch(&path, body).await
}

async fn delete(env: &Env, name: &str) -> (StatusCode, Value) {
    env.hub.delete(&url(env, &format!("/{name}"))).await
}

/// A `202` whose job succeeds; gives what it sent.
async fn sends(
    env: &Env,
    (status, body): (StatusCode, Value),
    kind: &str,
    target: &str,
) -> Vec<Call> {
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let before = writes(env).len();
    let job = env.finished(body["job_id"].as_str().unwrap()).await;
    assert_eq!(job["state"], "success", "{job}");
    assert_eq!(job["kind"], kind);
    assert_eq!(job["target"], target);
    writes(env).split_off(before.min(writes(env).len()))
}

/// The body of the one `PATCH` that editing `incusbr0` with `body` sends, on a
/// host where it has `config`.
async fn edit(config: Value, body: Value) -> Value {
    let env = bridge_env(config, json!([])).await;
    let reply = patch(&env, "incusbr0", body).await;
    sends(&env, reply, "network.update", "incusbr0").await;
    let mut sent = writes(&env);
    assert_eq!(sent.len(), 1, "{sent:?}");
    let call = sent.remove(0);
    assert_eq!(
        (call.method.as_str(), call.path.as_str()),
        ("PATCH", "/1.0/networks/incusbr0")
    );
    call.body
}

#[track_caller]
fn refused(reply: (StatusCode, Value), status: StatusCode, message: &str) {
    assert_eq!(reply.0, status, "{}", reply.1);
    assert_eq!(reply.1["error"]["message"], message);
}

#[tokio::test]
async fn create_a_bridge() {
    let env = bridge_env(json!({}), json!([])).await;
    let body = json!({
        "name": "br-1",
        "ipv4": {"address": "192.0.2.1/24", "nat": true, "dhcp": true,
                 "ranges": "192.0.2.10-192.0.2.20,192.0.2.30-192.0.2.40"},
        "ipv6": {"address": "2001:db8::1/64", "nat": false, "dhcp": true,
                 "ranges": "2001:db8::10-2001:db8::20"},
    });
    let reply = create(&env, body).await;
    sends(&env, reply, "network.create", "br-1").await;
    let sent = writes(&env);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(
        (sent[0].method.as_str(), sent[0].path.as_str()),
        ("POST", "/1.0/networks")
    );
    assert_eq!(
        sent[0].body,
        json!({"name": "br-1", "type": "bridge", "description": "", "config": {
            "ipv4.address": "192.0.2.1/24", "ipv4.nat": "true", "ipv4.dhcp": "true",
            "ipv4.dhcp.ranges": "192.0.2.10-192.0.2.20,192.0.2.30-192.0.2.40",
            "ipv6.address": "2001:db8::1/64", "ipv6.nat": "false", "ipv6.dhcp": "true",
            "ipv6.dhcp.ranges": "2001:db8::10-2001:db8::20",
            "ipv6.dhcp.stateful": "true",
        }})
    );
}

#[tokio::test]
async fn create_automatic_and_off() {
    let env = bridge_env(json!({}), json!([])).await;
    let body = json!({
        "name": "br1", "description": "lab",
        "ipv4": {"address": "auto", "nat": false, "dhcp": false},
        "ipv6": off(),
    });
    let reply = create(&env, body).await;
    sends(&env, reply, "network.create", "br1").await;
    assert_eq!(
        writes(&env)[0].body,
        json!({"name": "br1", "type": "bridge", "description": "lab", "config": {
            "ipv4.address": "auto", "ipv4.nat": "false", "ipv4.dhcp": "false",
            "ipv6.address": "none",
        }})
    );
}

#[tokio::test]
async fn an_edit_sends_only_what_changed() {
    let mut ipv4 = ipv4();
    ipv4["nat"] = false.into();
    let sent = edit(config(), json!({"ipv4": ipv4, "ipv6": off()})).await;
    // The description is sent along, as Incus would clear it.
    assert_eq!(
        sent,
        json!({"description": "guests", "config": {"ipv4.nat": "false"}})
    );
}

#[tokio::test]
async fn an_edit_of_the_description_only() {
    let sent = edit(config(), json!({"description": ""})).await;
    assert_eq!(sent, json!({"description": "", "config": {}}));
}

#[tokio::test]
async fn an_edit_without_a_difference_sends_nothing() {
    // `dhcp` and `nat` that are unset, or written another way, are the same.
    let config = json!({"ipv4.address": "192.0.2.1/24", "ipv4.nat": "yes", "ipv6.dhcp": "0"});
    let env = bridge_env(config, json!([])).await;
    let body = json!({
        "description": "guests",
        "ipv4": {"address": "192.0.2.1/24", "nat": true, "dhcp": true},
        "ipv6": off(),
    });
    for body in [body, json!({})] {
        let reply = patch(&env, "incusbr0", body).await;
        sends(&env, reply, "network.update", "incusbr0").await;
    }
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn removing_a_range_sends_an_empty_value() {
    let mut ipv4 = ipv4();
    ipv4.as_object_mut().unwrap().remove("ranges");
    let sent = edit(config(), json!({"ipv4": ipv4})).await;
    assert_eq!(sent["config"], json!({"ipv4.dhcp.ranges": ""}));
}

#[tokio::test]
async fn ipv6_ranges_make_dhcp_stateful() {
    let mut now = config();
    now["ipv6.address"] = "2001:db8::1/64".into();
    let ipv6 = json!({"address": "2001:db8::1/64", "nat": false, "dhcp": true,
                      "ranges": "2001:db8::10-2001:db8::20"});
    let sent = edit(now.clone(), json!({"ipv6": ipv6})).await;
    assert_eq!(
        sent["config"],
        json!({"ipv6.dhcp.ranges": "2001:db8::10-2001:db8::20", "ipv6.dhcp.stateful": "true"})
    );
    // Without the range, `stateful` stays: the form doesn't show it.
    now["ipv6.dhcp.ranges"] = "2001:db8::10-2001:db8::20".into();
    now["ipv6.dhcp.stateful"] = "true".into();
    let ipv6 = json!({"address": "2001:db8::1/64", "nat": false, "dhcp": true});
    let sent = edit(now, json!({"ipv6": ipv6})).await;
    assert_eq!(sent["config"], json!({"ipv6.dhcp.ranges": ""}));
}

#[tokio::test]
async fn turning_a_family_off_takes_its_ranges() {
    let ipv4 = json!({"address": "none", "nat": true, "dhcp": true,
                      "ranges": "192.0.2.10-192.0.2.20"});
    let sent = edit(config(), json!({"ipv4": ipv4})).await;
    assert_eq!(
        sent["config"],
        json!({"ipv4.address": "none", "ipv4.dhcp.ranges": ""})
    );
}

#[tokio::test]
async fn auto_is_always_a_new_address() {
    let mut now = config();
    now["ipv4.address"] = "auto".into();
    let ipv4 = json!({"address": "auto", "nat": true, "dhcp": true});
    let sent = edit(now, json!({"ipv4": ipv4})).await;
    assert_eq!(
        sent["config"],
        json!({"ipv4.address": "auto", "ipv4.dhcp.ranges": ""})
    );
}

#[tokio::test]
async fn bad_addresses() {
    let env = bridge_env(config(), json!([])).await;
    let address = |family: &str| {
        format!(
            "{family}.address: 'auto', 'none' or an address of this family with its prefix length{}",
            if family == "ipv4" {
                ", up to /30 and not the subnet's first or last, such as 192.0.2.1/24"
            } else {
                ", not '::', such as 2001:db8::1/64"
            }
        )
    };
    for bad in [
        "192.0.2.0/24",
        "192.0.2.255/24",
        "192.0.2.127/25",
        "192.0.2.1/31",
        "192.0.2.1/32",
        "192.0.2.1",
        "192.0.2.1/33",
        "192.0.2.1/",
        "2001:db8::1/64",
        "",
    ] {
        let mut ipv4 = ipv4();
        ipv4["address"] = bad.into();
        let reply = patch(&env, "incusbr0", json!({"ipv4": ipv4})).await;
        refused(reply, StatusCode::BAD_REQUEST, &address("ipv4"));
    }
    // `::` stands for every address.
    for bad in ["192.0.2.1/24", "::/64", "::/0", "0::0/128"] {
        let ipv6 = json!({"address": bad, "nat": false, "dhcp": true});
        let reply = patch(&env, "incusbr0", json!({"ipv6": ipv6})).await;
        refused(reply, StatusCode::BAD_REQUEST, &address("ipv6"));
    }

    for bad in [
        "192.0.3.10-192.0.3.20",
        "192.0.2.10-192.0.3.20",
        "192.0.2.20-192.0.2.10",
        "192.0.2.10",
        "192.0.2.10 - 192.0.2.20",
        "192.0.2.10-192.0.2.20,",
        "2001:db8::10-2001:db8::20",
    ] {
        let mut ipv4 = ipv4();
        ipv4["ranges"] = bad.into();
        let reply = patch(&env, "incusbr0", json!({"ipv4": ipv4})).await;
        refused(
            reply,
            StatusCode::BAD_REQUEST,
            "ipv4.ranges: FIRST-LAST inside the subnet, more than one with ','",
        );
    }
    let ipv4 = json!({"address": "auto", "nat": true, "dhcp": true,
                      "ranges": "192.0.2.10-192.0.2.20"});
    let reply = patch(&env, "incusbr0", json!({"ipv4": ipv4})).await;
    refused(
        reply,
        StatusCode::BAD_REQUEST,
        "ipv4.ranges: only with an own address",
    );
    assert!(writes(&env).is_empty());

    // The same for a new bridge.
    let body = |address: &str| {
        json!({
            "name": "br1", "ipv6": off(),
            "ipv4": {"address": address, "nat": true, "dhcp": true},
        })
    };
    let reply = create(&env, body("192.0.2.3/30")).await;
    refused(reply, StatusCode::BAD_REQUEST, &address("ipv4"));
    let reply = create(&env, body("192.0.2.2/30")).await;
    sends(&env, reply, "network.create", "br1").await;
}

/// Set by hand, an address or a range that the form refuses doesn't block the
/// rest of the form.
#[tokio::test]
async fn what_the_bridge_has_is_not_checked_again() {
    for (address, ranges) in [
        ("192.0.2.1/24", "198.51.100.10-198.51.100.20"),
        ("192.0.2.1/32", ""),
        ("192.0.2.1/32", "192.0.2.10-192.0.2.20"),
    ] {
        let now = json!({
            "ipv4.address": address, "ipv4.nat": "true", "ipv4.dhcp.ranges": ranges,
        });
        let ipv4 = json!({"address": address, "nat": false, "dhcp": true, "ranges": ranges});
        let sent = edit(now, json!({"ipv4": ipv4})).await;
        assert_eq!(sent["config"], json!({"ipv4.nat": "false"}));
    }
    // A range that was right isn't in another subnet.
    let env = bridge_env(config(), json!([])).await;
    let mut ipv4 = ipv4();
    ipv4["address"] = "198.51.100.1/24".into();
    let reply = patch(&env, "incusbr0", json!({"ipv4": ipv4})).await;
    refused(
        reply,
        StatusCode::BAD_REQUEST,
        "ipv4.ranges: FIRST-LAST inside the subnet, more than one with ','",
    );
}

#[tokio::test]
async fn bad_names() {
    let env = bridge_env(json!({}), json!([])).await;
    for name in ["", "a", "1br", "-br", "br/0", "br 0", "abcdefghijklmnop"] {
        let reply = create(&env, json!({"name": name, "ipv4": off(), "ipv6": off()})).await;
        refused(
            reply,
            StatusCode::BAD_REQUEST,
            "name: 2 to 15 letters, digits, '.', '_' or '-', starting with a letter",
        );
    }
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn unmanaged_is_read_only() {
    let env = bridge_env(config(), json!([])).await;
    let why = "Incus doesn't manage this network";
    let reply = patch(&env, "br0", json!({"description": "x"})).await;
    refused(reply, StatusCode::CONFLICT, why);
    refused(delete(&env, "br0").await, StatusCode::CONFLICT, why);
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn only_bridges() {
    let env = bridge_env(config(), json!([])).await;
    let reply = patch(&env, "mac0", json!({"description": "x"})).await;
    refused(
        reply,
        StatusCode::CONFLICT,
        "only a bridge can be changed here",
    );
    // Deleting it is fine.
    let reply = delete(&env, "mac0").await;
    let sent = sends(&env, reply, "network.delete", "mac0").await;
    assert_eq!(sent.len(), 1);
}

#[tokio::test]
async fn no_such_network() {
    let env = bridge_env(config(), json!([])).await;
    let reply = patch(&env, "gone", json!({})).await;
    refused(reply, StatusCode::NOT_FOUND, "no such network");
    refused(
        delete(&env, "gone").await,
        StatusCode::NOT_FOUND,
        "no such network",
    );
}

#[tokio::test]
async fn delete_sends() {
    let env = bridge_env(config(), json!([])).await;
    let reply = delete(&env, "incusbr0").await;
    sends(&env, reply, "network.delete", "incusbr0").await;
    let sent = writes(&env);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(
        (sent[0].method.as_str(), sent[0].path.as_str()),
        ("DELETE", "/1.0/networks/incusbr0")
    );
}

#[tokio::test]
async fn delete_in_use() {
    let used_by = json!([
        "/1.0/instances/web?project=default",
        "/1.0/profiles/default",
        "/1.0/networks/other",
    ]);
    let env = bridge_env(config(), used_by).await;
    refused(
        delete(&env, "incusbr0").await,
        StatusCode::CONFLICT,
        "it is used by the instance `web` and the profile `default` and `/1.0/networks/other`",
    );
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn delete_of_a_network_taken_after_the_answer() {
    let reads = AtomicUsize::new(0);
    let env = env(incus(move |call| {
        let taken = call.path == "/1.0/networks/incusbr0" && reads.fetch_add(1, SeqCst) > 0;
        let used_by = if taken {
            json!(["/1.0/instances/web"])
        } else {
            json!([])
        };
        answer(&json!({}), &used_by, call)
    }))
    .await;
    let (status, body) = delete(&env, "incusbr0").await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let job = env.finished(body["job_id"].as_str().unwrap()).await;
    assert_eq!(job["state"], "failure", "{job}");
    assert_eq!(job["message"], "it is used by the instance `web`");
    assert!(writes(&env).is_empty());
}
