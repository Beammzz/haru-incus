//! S3: `/api/v1/hosts/{host}/buckets`, their keys, `/s3`, and how a change of a
//! bridge takes S3 along.

use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use server::app::router;
use server::auth::session;
use tower::ServiceExt;

mod common;

use common::incus::{Call, Env, LINK_LOST, env, incus, sync};

const PHOTOS: &str = "/pools/local%20pool/buckets/photos";
const ADDRESS: &str = "core.storage_buckets_address";
const S3_IS_OFF: &str = "S3 is off: turn it on again under Storage";
/// Where S3 is between off and the address it is to have.
const LOOPBACK: &str = "127.0.0.1:0";
const MAY_BE_OFF: &str = ", and S3 may be off: look under Storage";
const MAY_BE_OPEN: &str =
    ", and S3 may be open on every address: turn it on and off again under Storage";

fn error(status: u16, text: &str) -> (u16, Value) {
    (
        status,
        json!({"type": "error", "error": text, "error_code": status}),
    )
}

/// An Incus with two pools and one that can't have buckets, the bucket `photos`,
/// and the bridges and the S3 address that a test gives it.
#[derive(Clone)]
struct Fake(Arc<Mutex<World>>);

struct World {
    address: String,
    /// The bridges' names and configs.
    bridges: Vec<(&'static str, Value)>,
    /// The pool of `photos`.
    pool: &'static str,
    faults: Vec<Fault>,
    /// S3 was at an address that no bridge had.
    was_broken: bool,
    /// A start from off was refused, so Incus listens on every address (at its
    /// own port, 9000), until its setting changes.
    is_open: bool,
}

/// A call to answer with an error, or by dropping the link: the first one that is
/// `<method> <path>` and has the text in its body.
struct Fault {
    call: &'static str,
    body: &'static str,
    status: u16,
    /// How many such calls are answered as usual before.
    after: usize,
    /// Incus does it all the same.
    done: bool,
}

fn bridge(ipv4: &str) -> Value {
    json!({"ipv4.address": ipv4, "ipv4.nat": "true", "ipv6.address": "2001:db8::1/64"})
}

impl Fake {
    fn new(address: &str, bridges: Vec<(&'static str, Value)>) -> Fake {
        Fake(Arc::new(Mutex::new(World {
            address: address.into(),
            bridges,
            pool: "local pool",
            faults: Vec::new(),
            was_broken: false,
            is_open: false,
        })))
    }

    /// The bridge `br0` at 192.0.2.1, and S3 at `address`.
    fn at(address: &str) -> Fake {
        Fake::new(address, vec![("br0", bridge("192.0.2.1/24"))])
    }

    fn fails(self, call: &'static str, body: &'static str, status: u16) -> Fake {
        self.fault(Fault {
            call,
            body,
            status,
            after: 0,
            done: false,
        })
    }

    fn fault(self, fault: Fault) -> Fake {
        self.0.lock().unwrap().faults.push(fault);
        self
    }

    async fn env(&self) -> Env {
        let world = self.0.clone();
        env(incus(move |call| world.lock().unwrap().answer(call))).await
    }

    fn address(&self) -> String {
        self.0.lock().unwrap().address.clone()
    }

    fn is_open(&self) -> bool {
        self.0.lock().unwrap().is_open
    }

    fn was_broken(&self) -> bool {
        self.0.lock().unwrap().was_broken
    }
}

impl World {
    fn answer(&mut self, call: &Call) -> (u16, Value) {
        let line = format!("{} {}", call.method, call.path);
        let sent = call.body.to_string();
        let mut faults = self.faults.iter_mut();
        let mut failed = None;
        if let Some(i) = faults.position(|f| f.call == line && sent.contains(f.body)) {
            match self.faults[i].after {
                0 => failed = Some(self.faults.remove(i)),
                _ => self.faults[i].after -= 1,
            }
        }
        if let Some(Fault { status, done, .. }) = failed {
            if done {
                self.perform(call);
            } else if line == "PATCH /1.0" && self.address.is_empty() {
                self.is_open = true;
            }
            return error(status, &format!("refused: {sent}"));
        }
        let reply = self.perform(call);
        let host = self.address.trim_end_matches(":8555");
        let is_there = self.bridges.iter().any(|(_, config)| {
            ["ipv4.address", "ipv6.address"].iter().any(|key| {
                let ip = config[*key].as_str().unwrap_or_default();
                let ip = ip.split('/').next().unwrap();
                host == ip || host == format!("[{ip}]")
            })
        });
        if !is_there && !["", LOOPBACK].contains(&host) {
            self.was_broken = true;
        }
        reply
    }

    fn perform(&mut self, call: &Call) -> (u16, Value) {
        let (path, _) = call.path.split_once('?').unwrap_or((&call.path, ""));
        let parts: Vec<&str> = path.split('/').skip(2).collect();
        let record = |(name, config): &(&'static str, Value)| {
            json!({"name": name, "type": "bridge", "managed": true, "description": "",
                   "config": config, "used_by": []})
        };
        match (call.method.as_str(), parts.as_slice()) {
            ("GET", []) => sync(json!({
                "config": {ADDRESS: self.address},
                "environment": {"certificate": "PEM", "server_name": "host-1"},
            })),
            ("PATCH", []) => {
                let address = call.body["config"][ADDRESS].as_str().unwrap();
                self.is_open &= address == self.address;
                self.address = address.into();
                sync(json!({}))
            }
            ("GET", ["networks"]) => {
                let mut all: Vec<Value> = self.bridges.iter().map(record).collect();
                all.push(json!({"name": "lan0", "type": "bridge", "managed": false,
                                "config": {"ipv4.address": "203.0.113.9/24"}}));
                all.push(json!({"name": "mac0", "type": "macvlan", "managed": true,
                                "config": {"ipv4.address": "203.0.113.8/24"}}));
                sync(all.into())
            }
            (method, ["networks", name]) => {
                let Some(i) = self.bridges.iter().position(|(n, _)| n == name) else {
                    return error(404, "Network not found");
                };
                match method {
                    "GET" => return sync(record(&self.bridges[i])),
                    "DELETE" => drop(self.bridges.remove(i)),
                    _ => {
                        for (key, value) in call.body["config"].as_object().unwrap() {
                            // Incus picks an address for `auto`.
                            let value = match value.as_str() {
                                Some("auto") => "203.0.113.1/24".into(),
                                _ => value.clone(),
                            };
                            self.bridges[i].1[key] = value;
                        }
                    }
                }
                sync(json!({}))
            }
            ("GET", ["storage-pools"]) => sync(json!([
                {"name": "far", "driver": "ceph"},
                {"name": "local pool", "driver": "dir"},
                {"name": "other", "driver": "dir"},
            ])),
            ("GET", ["storage-pools", "far", "buckets"]) => {
                error(400, "Storage pool driver \"ceph\" does not support buckets")
            }
            ("GET", ["storage-pools", pool, "buckets"]) => {
                sync(match pool.replace("%20", " ") == self.pool {
                    true => json!([{"name": "photos", "config": {}}]),
                    false => json!([]),
                })
            }
            // As Incus answers: with the secret of the key it made.
            ("POST", ["storage-pools", _, "buckets"]) => sync(json!({
                "name": "admin", "role": "admin", "access-key": "AK", "secret-key": "incus-made",
            })),
            (_, ["storage-pools", _, "buckets", bucket, ..]) if *bucket != "photos" => error(
                404,
                "Failed loading storage bucket: Storage bucket not found",
            ),
            ("GET", ["storage-pools", _, "buckets", "photos"]) => sync(json!({
                "name": "photos", "description": "mine", "config": {"size": "1MiB"},
            })),
            ("GET", ["storage-pools", _, "buckets", "photos", "keys"]) => sync(json!([
                {"name": "web", "description": "", "role": "read-only",
                 "access-key": "AK2", "secret-key": "hush-2"},
                {"name": "admin", "description": "Admin user", "role": "admin",
                 "access-key": "AK1", "secret-key": "hush-1"},
            ])),
            (_, ["storage-pools", _, "buckets", "photos", "keys", "gone"]) => {
                error(404, "Storage bucket key not found")
            }
            ("GET", ["storage-pools", _, "buckets", "photos", "keys", _]) => sync(json!({
                "name": "a?b", "role": "admin", "access-key": "AK1", "secret-key": "hush-1",
            })),
            _ => sync(json!({})),
        }
    }
}

fn url(env: &Env, rest: &str) -> String {
    format!("/api/v1/hosts/{}{rest}", env.host)
}

fn writes(env: &Env) -> Vec<Call> {
    let calls = env.fake.calls();
    calls.into_iter().filter(|c| c.method != "GET").collect()
}

/// The writes as `<method> <path>`, with the address for S3.
fn order(env: &Env) -> Vec<String> {
    let line = |c: Call| match c.body["config"][ADDRESS].as_str() {
        Some(address) => format!("S3 {address:?}"),
        None => format!("{} {}", c.method, c.path),
    };
    writes(env).into_iter().map(line).collect()
}

#[track_caller]
fn refused(reply: (StatusCode, Value), status: StatusCode, message: &str) {
    assert_eq!(reply.0, status, "{}", reply.1);
    assert_eq!(reply.1["error"]["message"], message);
}

/// The ended job of a `202`.
async fn ended(env: &Env, (status, body): (StatusCode, Value)) -> Value {
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    env.finished(body["job_id"].as_str().unwrap()).await
}

#[track_caller]
fn succeeded(job: &Value, kind: &str) {
    assert_eq!(job["state"], "success", "{job}");
    assert_eq!(job["kind"], kind);
}

async fn put_s3(env: &Env, body: Value) -> (StatusCode, Value) {
    let hub = &env.hub;
    let path = url(env, "/s3");
    hub.request(Method::PUT, &path, Some(&hub.session), &[], Some(body))
        .await
}

/// Give `br0` this IPv4 address.
async fn readdress(env: &Env, address: &str) -> (StatusCode, Value) {
    let ipv4 = json!({"address": address, "nat": true, "dhcp": true});
    let path = url(env, "/networks/br0");
    env.hub.patch(&path, json!({"ipv4": ipv4})).await
}

/// A session whose code was given too long ago.
async fn stale_session(env: &Env) -> String {
    let long_ago = env.hub.state.clock.now() - std::time::Duration::from_secs(3600);
    session::create(&env.hub.state.db, 1, long_ago)
        .await
        .unwrap()
}

// Buckets.

#[tokio::test]
async fn create_a_bucket() {
    let env = Fake::at("").env().await;
    for (size, config) in [
        (json!(null), json!({})),
        (json!(5), json!({"size": "5MiB"})),
    ] {
        let new = json!({"pool": "local pool", "name": "a.b-1", "size_mib": size});
        let reply = env.hub.post(&url(&env, "/buckets"), new).await;
        let job = ended(&env, reply).await;
        succeeded(&job, "bucket.create");
        assert_eq!(job["target"], "a.b-1");
        // Incus answers with a secret.
        assert!(!job.to_string().contains("incus-made"), "{job}");
        let sent = writes(&env).pop().unwrap();
        assert_eq!(
            (sent.method.as_str(), sent.path.as_str()),
            ("POST", "/1.0/storage-pools/local%20pool/buckets")
        );
        assert_eq!(sent.body, json!({"name": "a.b-1", "config": config}));
    }
}

#[tokio::test]
async fn the_same_name_in_another_pool() {
    let env = Fake::at("").env().await;
    let new = json!({"pool": "other", "name": "photos"});
    let reply = env.hub.post(&url(&env, "/buckets"), new).await;
    let why = "the pool `local pool` already has a bucket with this name";
    refused(reply, StatusCode::CONFLICT, why);
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn a_name_taken_after_the_answer() {
    let fake = Fake::at("");
    fake.0.lock().unwrap().pool = "none";
    let env = fake.env().await;
    let lock = env.hub.state.locks.host_wide(&env.host);
    let turn = lock.lock().await;
    let new = json!({"pool": "other", "name": "photos"});
    let reply = env.hub.post(&url(&env, "/buckets"), new).await;
    // Its job waits for the one that has the host now.
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(writes(&env).is_empty());
    fake.0.lock().unwrap().pool = "local pool";
    drop(turn);
    let job = ended(&env, reply).await;
    assert_eq!(
        job["message"], "the pool `local pool` already has a bucket with this name",
        "{job}"
    );
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn pools_without_buckets() {
    let env = Fake::at("").env().await;
    for (pool, status, message) in [
        (
            "far",
            StatusCode::BAD_REQUEST,
            "pool: it can't have buckets",
        ),
        ("gone", StatusCode::NOT_FOUND, "no such pool"),
    ] {
        let new = json!({"pool": pool, "name": "abc"});
        let reply = env.hub.post(&url(&env, "/buckets"), new).await;
        refused(reply, status, message);
    }
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn bad_names() {
    let env = Fake::at("").env().await;
    let long = "a".repeat(64);
    for name in ["Ab", "Abc", "ab", "-ab", "a_b", &long] {
        let new = json!({"pool": "local pool", "name": name});
        let reply = env.hub.post(&url(&env, "/buckets"), new).await;
        refused(
            reply,
            StatusCode::BAD_REQUEST,
            "name: 3 to 63 lowercase letters, digits, '.' or '-', starting with a letter or digit",
        );
    }
    for name in ["", "-a", "a/b", "a b"] {
        let new = json!({"name": name, "role": "admin"});
        let (status, _) = env
            .hub
            .post(&url(&env, &format!("{PHOTOS}/keys")), new)
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{name}");
    }
    assert!(env.fake.calls().iter().all(|c| !c.path.contains("storage")));
}

#[tokio::test]
async fn resize() {
    let env = Fake::at("").env().await;
    for (size_mib, size) in [(5, "5MiB"), (0, "")] {
        let body = json!({"size_mib": size_mib});
        let reply = env.hub.patch(&url(&env, PHOTOS), body).await;
        succeeded(&ended(&env, reply).await, "bucket.resize");
        let sent = writes(&env).pop().unwrap();
        assert_eq!(
            (sent.method.as_str(), sent.path.as_str()),
            ("PATCH", "/1.0/storage-pools/local%20pool/buckets/photos")
        );
        // The description is sent along, as Incus would clear it.
        assert_eq!(
            sent.body,
            json!({"description": "mine", "config": {"size": size}})
        );
    }
    let path = url(&env, "/pools/other/buckets/gone");
    let reply = env.hub.patch(&path, json!({"size_mib": 1})).await;
    refused(reply, StatusCode::NOT_FOUND, "no such bucket");
}

#[tokio::test]
async fn delete_sends_one_request() {
    let env = Fake::at("").env().await;
    let reply = env.hub.delete(&url(&env, PHOTOS)).await;
    let job = ended(&env, reply).await;
    succeeded(&job, "bucket.delete");
    assert_eq!(job["target"], "photos");
    assert_eq!(
        order(&env),
        ["DELETE /1.0/storage-pools/local%20pool/buckets/photos"]
    );
}

// Keys.

#[tokio::test]
async fn listing_has_no_secret() {
    let env = Fake::at("").env().await;
    let (status, body) = env.hub.get(&url(&env, &format!("{PHOTOS}/keys"))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!([
            {"name": "admin", "role": "admin", "access_key": "AK1"},
            {"name": "web", "role": "read-only", "access_key": "AK2"},
        ])
    );
    let path = url(&env, "/pools/other/buckets/gone/keys");
    refused(
        env.hub.get(&path).await,
        StatusCode::NOT_FOUND,
        "no such bucket",
    );
}

#[tokio::test]
async fn create_and_show_need_a_code() {
    let env = Fake::at("").env().await;
    let stale = stale_session(&env).await;
    let new = json!({"name": "app", "role": "admin"});
    for (method, path, body) in [
        (Method::POST, "keys", Some(new)),
        (Method::GET, "keys/web/secret", None),
    ] {
        let path = url(&env, &format!("{PHOTOS}/{path}"));
        let (status, body) = env
            .hub
            .request(method, &path, Some(&stale), &[], body)
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(body["error"]["code"], "reauth_required");
    }
    // The list needs none.
    let path = url(&env, &format!("{PHOTOS}/keys"));
    let (status, _) = env.hub.api(Method::GET, &path, Some(&stale)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn secrets_are_no_store() {
    let env = Fake::at("").env().await;
    let send = |method: Method, path: &str, body: Value| {
        let request = Request::builder()
            .method(method)
            .uri(url(&env, &format!("{PHOTOS}/{path}")))
            .header(header::AUTHORIZATION, format!("Bearer {}", env.hub.session))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let app = router(env.hub.state.clone());
        async move {
            let res = app.oneshot(request).await.unwrap();
            let status = res.status();
            assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store");
            let bytes = res.into_body().collect().await.unwrap().to_bytes();
            (status, serde_json::from_slice::<Value>(&bytes).unwrap())
        }
    };
    let new = json!({"name": "app", "role": "read-only"});
    let (status, key) = send(Method::POST, "keys", new).await;
    assert_eq!(status, StatusCode::CREATED, "{key}");
    // What Incus got is what the person gets.
    let sent = writes(&env).pop().unwrap();
    assert_eq!(
        sent.path,
        "/1.0/storage-pools/local%20pool/buckets/photos/keys"
    );
    let (access, secret) = (&sent.body["access-key"], &sent.body["secret-key"]);
    assert_eq!(
        sent.body,
        json!({"name": "app", "role": "read-only", "access-key": access, "secret-key": secret})
    );
    assert_eq!(
        key,
        json!({"name": "app", "role": "read-only", "access_key": access, "secret_key": secret})
    );
    let lengths = [access, secret].map(|s| s.as_str().unwrap().len());
    assert_eq!(lengths, [20, 40]);

    let (status, body) = send(Method::GET, "keys/a%3Fb/secret", Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"secret_key": "hush-1"}));
    let asked = env.fake.calls().pop().unwrap().path;
    assert!(asked.ends_with("/photos/keys/a%3Fb"), "{asked}");
}

#[tokio::test]
async fn delete_a_key() {
    let env = Fake::at("").env().await;
    let path = |key: &str| url(&env, &format!("{PHOTOS}/keys/{key}"));
    let (status, _) = env.hub.delete(&path("web")).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        order(&env),
        ["DELETE /1.0/storage-pools/local%20pool/buckets/photos/keys/web"]
    );
    let gone = StatusCode::NOT_FOUND;
    refused(env.hub.delete(&path("gone")).await, gone, "no such key");
    let reply = env.hub.get(&path("gone/secret")).await;
    refused(reply, gone, "no such key");
}

#[tokio::test]
async fn no_secret_in_logs() {
    let logs = common::capture_logs_with("trace");
    let keys = "/1.0/storage-pools/local%20pool/buckets/photos/keys";
    // Incus quotes the request in this one.
    let fake = Fake::at("").fails(
        "POST /1.0/storage-pools/local%20pool/buckets/photos/keys",
        "",
        500,
    );
    let env = fake.env().await;
    let post = url(&env, &format!("{PHOTOS}/keys"));
    let new = json!({"name": "app", "role": "admin"});
    let (status, body) = env.hub.post(&post, new.clone()).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    let secret_of = |call: Call| call.body["secret-key"].as_str().unwrap().to_owned();
    let refused_secret = secret_of(writes(&env).pop().unwrap());
    let message = body["error"]["message"].as_str().unwrap();
    assert!(message.starts_with("refused: "), "{message}");
    assert!(message.contains("***"), "{message}");
    assert!(!message.contains(&refused_secret), "{message}");

    let (status, _) = env.hub.post(&post, new.clone()).await;
    assert_eq!(status, StatusCode::CREATED);
    let made_secret = secret_of(writes(&env).pop().unwrap());
    env.hub.get(&url(&env, &format!("{PHOTOS}/keys"))).await;
    let secret_path = url(&env, &format!("{PHOTOS}/keys/admin/secret"));
    env.hub.get(&secret_path).await;
    let new = json!({"pool": "other", "name": "abc"});
    let reply = env.hub.post(&url(&env, "/buckets"), new).await;
    ended(&env, reply).await;

    // An error to a read of keys isn't passed on: nobody knows what it quotes.
    drop(env);
    let env = env_that_quotes(keys).await;
    for path in ["keys", "keys/admin/secret"] {
        let reply = env.hub.get(&url(&env, &format!("{PHOTOS}/{path}"))).await;
        let why = "Incus couldn't read the keys of this bucket";
        refused(reply, StatusCode::BAD_GATEWAY, why);
    }

    let text = logs.text();
    assert!(text.contains("bucket"), "{text}");
    for secret in [
        refused_secret.as_str(),
        &made_secret,
        "hush-1",
        "hush-2",
        "incus-made",
    ] {
        assert!(!text.contains(secret), "{secret} is in the log");
    }
}

/// An Incus whose errors about `keys` have a secret in them.
async fn env_that_quotes(keys: &'static str) -> Env {
    env(incus(move |call| {
        assert!(call.path.starts_with(keys), "{}", call.path);
        error(500, "bad row: hush-1")
    }))
    .await
}

#[tokio::test]
async fn a_key_name_that_is_taken() {
    let keys = "POST /1.0/storage-pools/local%20pool/buckets/photos/keys";
    let env = Fake::at("").fails(keys, "", 409).env().await;
    let new = json!({"name": "web", "role": "admin"});
    let reply = env
        .hub
        .post(&url(&env, &format!("{PHOTOS}/keys")), new)
        .await;
    let why = "the bucket already has a key with this name";
    refused(reply, StatusCode::CONFLICT, why);
}

// Where S3 listens.

#[tokio::test]
async fn bridge_mode_takes_its_address() {
    let fake = Fake::at("");
    let env = fake.env().await;
    for body in [
        json!({"mode": "bridge"}),
        json!({"mode": "bridge", "network": "br0"}),
    ] {
        let reply = put_s3(&env, body).await;
        succeeded(&ended(&env, reply).await, "s3.set");
        assert_eq!(fake.address(), "192.0.2.1:8555");
    }
    // The second time it was there.
    assert_eq!(
        order(&env),
        [r#"S3 "127.0.0.1:0""#, r#"S3 "192.0.2.1:8555""#]
    );
}

#[tokio::test]
async fn off_and_everywhere() {
    let fake = Fake::at("192.0.2.1:8555");
    let env = fake.env().await;
    let reply = put_s3(&env, json!({"mode": "everywhere"})).await;
    succeeded(&ended(&env, reply).await, "s3.set");
    let reply = put_s3(&env, json!({"mode": "off"})).await;
    succeeded(&ended(&env, reply).await, "s3.set");
    assert_eq!(
        order(&env),
        [
            r#"S3 """#,
            r#"S3 "127.0.0.1:0""#,
            r#"S3 ":8555""#,
            r#"S3 """#
        ]
    );
}

#[tokio::test]
async fn a_bridge_without_ipv4() {
    let without = json!({"ipv4.address": "none", "ipv6.address": "2001:db8::1/64"});
    let env = Fake::new("", vec![("br0", without)]).env().await;
    refused(
        put_s3(&env, json!({"mode": "bridge"})).await,
        StatusCode::BAD_REQUEST,
        "network: the host has no managed bridge with an IPv4 address",
    );
    // Nor can any network be taken that Incus doesn't manage, or is no bridge.
    for name in ["br0", "lan0", "mac0", "gone"] {
        refused(
            put_s3(&env, json!({"mode": "bridge", "network": name})).await,
            StatusCode::BAD_REQUEST,
            &format!("network: `{name}` is not a managed bridge with an IPv4 address"),
        );
    }
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn two_bridges_need_a_choice() {
    let bridges = vec![
        ("br0", bridge("192.0.2.1/24")),
        ("br1", bridge("198.51.100.1/24")),
    ];
    let fake = Fake::new("", bridges);
    let env = fake.env().await;
    refused(
        put_s3(&env, json!({"mode": "bridge"})).await,
        StatusCode::BAD_REQUEST,
        "network: choose one of `br0`, `br1`",
    );
    let reply = put_s3(&env, json!({"mode": "bridge", "network": "br1"})).await;
    succeeded(&ended(&env, reply).await, "s3.set");
    assert_eq!(fake.address(), "198.51.100.1:8555");
}

#[tokio::test]
async fn bad_s3_bodies() {
    let env = Fake::at("").env().await;
    for body in [
        json!({"mode": "203.0.113.9:8555"}),
        json!({"mode": "broken"}),
        json!({"mode": "off", "network": "br0"}),
    ] {
        let (status, body) = put_s3(&env, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    }
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn everywhere_needs_a_code() {
    let env = Fake::at("").env().await;
    let stale = stale_session(&env).await;
    let put = |mode: &str| {
        let body = json!({"mode": mode});
        let (hub, path, stale) = (&env.hub, url(&env, "/s3"), &stale);
        async move {
            hub.request(Method::PUT, &path, Some(stale), &[], Some(body))
                .await
        }
    };
    let (status, body) = put("everywhere").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "reauth_required");
    assert!(writes(&env).is_empty());
    for mode in ["bridge", "off"] {
        succeeded(&ended(&env, put(mode).await).await, "s3.set");
    }
}

#[tokio::test]
async fn a_changed_bridge_is_broken() {
    let fake = Fake::at("192.0.2.1:8555");
    // By hand, past the hub.
    fake.0.lock().unwrap().bridges[0].1 = bridge("198.51.100.1/24");
    let env = fake.env().await;
    let (_, storage) = env.hub.get(&url(&env, "/storage")).await;
    assert_eq!(storage["s3"]["mode"], "broken", "{storage}");
    let reply = put_s3(&env, json!({"mode": "off"})).await;
    succeeded(&ended(&env, reply).await, "s3.set");
    assert_eq!(order(&env), [r#"S3 """#]);
    let (_, storage) = env.hub.get(&url(&env, "/storage")).await;
    assert_eq!(storage["s3"]["mode"], "off");
}

/// From an address that is gone, a failure must not lead back to it.
#[tokio::test]
async fn a_failed_start_leaves_s3_off() {
    for before in ["", "203.0.113.7:8555"] {
        let fake = Fake::at(before).fails("PATCH /1.0", "192.0.2.1:8555", 500);
        let env = fake.env().await;
        let reply = put_s3(&env, json!({"mode": "bridge"})).await;
        let job = ended(&env, reply).await;
        assert_eq!(job["state"], "failure");
        let message = job["message"].as_str().unwrap();
        assert!(message.ends_with(S3_IS_OFF), "{message}");
        assert_eq!(fake.address(), "");
        assert!(!fake.is_open());
        let mut want = vec![r#"S3 "127.0.0.1:0""#, r#"S3 "192.0.2.1:8555""#, r#"S3 """#];
        if !before.is_empty() {
            want.insert(0, r#"S3 """#);
        }
        assert_eq!(order(&env), want);
    }
}

#[tokio::test]
async fn no_answer_to_the_start() {
    let fake = Fake::at("").fails("PATCH /1.0", "192.0.2.1:8555", LINK_LOST);
    let env = fake.env().await;
    let reply = put_s3(&env, json!({"mode": "bridge"})).await;
    let job = ended(&env, reply).await;
    let message = job["message"].as_str().unwrap();
    assert!(message.ends_with(MAY_BE_OFF), "{message}");
    // Nor does it get another chance to close it.
    assert!(!fake.is_open());
}

/// Each step of a start that fails: what the job says, and where S3 is.
#[tokio::test]
async fn a_failed_step_of_the_start() {
    for (step, status, says) in [
        (LOOPBACK, 500, MAY_BE_OPEN),
        (LOOPBACK, LINK_LOST, MAY_BE_OPEN),
        ("", 500, MAY_BE_OFF),
    ] {
        let fake = Fake::at("").fails("PATCH /1.0", "192.0.2.1:8555", 500);
        let fake = match step {
            "" => fake.fails("PATCH /1.0", r#":"""#, status),
            step => fake.fails("PATCH /1.0", step, status),
        };
        let env = fake.env().await;
        let reply = put_s3(&env, json!({"mode": "bridge"})).await;
        let job = ended(&env, reply).await;
        let message = job["message"].as_str().unwrap();
        assert!(message.ends_with(says), "{step} {status}: {message}");
        assert_eq!(fake.address(), if step.is_empty() { LOOPBACK } else { "" });
    }
}

/// S3 is off, but Incus listens on every address: someone set one by hand that it
/// couldn't open.
fn stray() -> Fake {
    let fake = Fake::at("");
    fake.0.lock().unwrap().is_open = true;
    fake
}

#[tokio::test]
async fn off_closes_what_the_setting_doesnt_show() {
    let fake = stray();
    let env = fake.env().await;
    let reply = put_s3(&env, json!({"mode": "off"})).await;
    succeeded(&ended(&env, reply).await, "s3.set");
    assert_eq!(order(&env), [r#"S3 "127.0.0.1:0""#, r#"S3 """#]);
    assert_eq!(fake.address(), "");
    assert!(!fake.is_open());
}

/// Each step of that which fails: what the job says, and where S3 is.
#[tokio::test]
async fn a_failed_step_of_off() {
    for status in [500, LINK_LOST] {
        let fake = stray().fails("PATCH /1.0", LOOPBACK, status);
        let env = fake.env().await;
        let reply = put_s3(&env, json!({"mode": "off"})).await;
        let job = ended(&env, reply).await;
        assert_eq!(job["state"], "failure");
        let message = job["message"].as_str().unwrap();
        assert!(message.ends_with(MAY_BE_OPEN), "{status}: {message}");
        assert_eq!(order(&env), [r#"S3 "127.0.0.1:0""#]);
        assert!(fake.is_open());

        let fake = stray().fails("PATCH /1.0", r#":"""#, status);
        let env = fake.env().await;
        let reply = put_s3(&env, json!({"mode": "off"})).await;
        let job = ended(&env, reply).await;
        assert_eq!(job["state"], "failure");
        let message = job["message"].as_str().unwrap();
        assert!(message.ends_with(MAY_BE_OFF), "{status}: {message}");
        assert_eq!(fake.address(), LOOPBACK);
        assert!(!fake.is_open());
    }
    // Nothing is written if the setting can't be read.
    let fake = stray().fails("GET /1.0", "", 500);
    let env = fake.env().await;
    let reply = put_s3(&env, json!({"mode": "off"})).await;
    assert_eq!(ended(&env, reply).await["state"], "failure");
    assert!(writes(&env).is_empty());
}

// A change of the bridge that S3 listens on.

const PATCH: &str = "PATCH /1.0/networks/br0";

#[tokio::test]
async fn an_edit_moves_s3() {
    for (address, new) in [
        ("198.51.100.1/24", "198.51.100.1:8555"),
        ("auto", "203.0.113.1:8555"),
        // In another subnet, so Incus sets the address again.
        ("192.0.2.1/25", "192.0.2.1:8555"),
    ] {
        let fake = Fake::at("192.0.2.1:8555");
        let env = fake.env().await;
        let reply = readdress(&env, address).await;
        succeeded(&ended(&env, reply).await, "network.update");
        assert_eq!(
            order(&env),
            [
                r#"S3 """#,
                PATCH,
                r#"S3 "127.0.0.1:0""#,
                &format!("S3 {new:?}")
            ]
        );
        assert_eq!(fake.address(), new);
        assert!(!fake.was_broken());
    }
}

#[tokio::test]
async fn an_edit_moves_s3_on_ipv6() {
    let fake = Fake::at("[2001:db8::1]:9000");
    let env = fake.env().await;
    // The other family is another address.
    let reply = readdress(&env, "198.51.100.1/24").await;
    succeeded(&ended(&env, reply).await, "network.update");
    assert_eq!(order(&env), [PATCH]);

    let ipv6 = json!({"address": "2001:db8:1::1/64", "nat": false, "dhcp": true});
    let path = url(&env, "/networks/br0");
    let reply = env.hub.patch(&path, json!({"ipv6": ipv6})).await;
    succeeded(&ended(&env, reply).await, "network.update");
    // Its port stays.
    let want = [
        PATCH,
        r#"S3 """#,
        PATCH,
        r#"S3 "127.0.0.1:0""#,
        r#"S3 "[2001:db8:1::1]:9000""#,
    ];
    assert_eq!(order(&env), want);
}

#[tokio::test]
async fn an_edit_that_takes_the_address_away() {
    let fake = Fake::at("192.0.2.1:8555");
    let env = fake.env().await;
    let reply = readdress(&env, "none").await;
    succeeded(&ended(&env, reply).await, "network.update");
    assert_eq!(order(&env), [r#"S3 """#, PATCH]);
    assert!(!fake.was_broken());
}

#[tokio::test]
async fn an_edit_of_nat_leaves_s3_alone() {
    let env = Fake::at("192.0.2.1:8555").env().await;
    let ipv4 = json!({"address": "192.0.2.1/24", "nat": false, "dhcp": true});
    for body in [json!({"ipv4": ipv4}), json!({"description": "x"})] {
        let reply = env.hub.patch(&url(&env, "/networks/br0"), body).await;
        succeeded(&ended(&env, reply).await, "network.update");
    }
    assert_eq!(order(&env), [PATCH, PATCH]);
}

#[tokio::test]
async fn an_edit_of_another_bridge_leaves_s3_alone() {
    for address in ["", ":8555", "198.51.100.1:8555"] {
        let bridges = vec![
            ("br0", bridge("192.0.2.1/24")),
            ("br1", bridge("198.51.100.1/24")),
        ];
        let env = Fake::new(address, bridges).env().await;
        let reply = readdress(&env, "203.0.113.1/24").await;
        succeeded(&ended(&env, reply).await, "network.update");
        assert_eq!(order(&env), [PATCH], "{address}");
    }
}

#[tokio::test]
async fn a_failed_edit_leaves_s3_off() {
    for status in [500, LINK_LOST] {
        let fake = Fake::at("192.0.2.1:8555").fails(PATCH, "", status);
        let env = fake.env().await;
        let reply = readdress(&env, "198.51.100.1/24").await;
        let job = ended(&env, reply).await;
        assert_eq!(job["state"], "failure");
        let message = job["message"].as_str().unwrap();
        assert!(
            message.ends_with(&format!(", and {S3_IS_OFF}")),
            "{message}"
        );
        assert_eq!(order(&env), [r#"S3 """#, PATCH]);
        assert_eq!(fake.address(), "");
    }
}

#[tokio::test]
async fn a_failed_last_step_leaves_s3_off() {
    let fake = Fake::at("192.0.2.1:8555").fails("PATCH /1.0", "198.51.100.1:8555", 500);
    let env = fake.env().await;
    let reply = readdress(&env, "198.51.100.1/24").await;
    let job = ended(&env, reply).await;
    let message = job["message"].as_str().unwrap();
    assert!(
        message.ends_with(&format!(", and {S3_IS_OFF}")),
        "{message}"
    );
    assert_eq!(fake.address(), "");
    assert!(!fake.was_broken() && !fake.is_open());
}

#[tokio::test]
async fn a_failed_first_step_changes_nothing() {
    let fake = Fake::at("192.0.2.1:8555").fails("PATCH /1.0", "", 500);
    let env = fake.env().await;
    let reply = readdress(&env, "198.51.100.1/24").await;
    let job = ended(&env, reply).await;
    let message = job["message"].as_str().unwrap();
    let why = "S3 has to be turned off first, which failed, so nothing was changed: ";
    assert!(message.starts_with(why), "{message}");
    assert_eq!(order(&env), [r#"S3 """#]);
    assert_eq!(fake.address(), "192.0.2.1:8555");
    assert!(!fake.was_broken());
}

/// Without an answer, Incus may have turned S3 off or not.
#[tokio::test]
async fn no_answer_to_the_first_step() {
    for done in [true, false] {
        let lost = || {
            Fake::at("192.0.2.1:8555").fault(Fault {
                call: "PATCH /1.0",
                body: "",
                status: LINK_LOST,
                after: 0,
                done,
            })
        };
        let left = if done { "" } else { "192.0.2.1:8555" };

        let fake = lost();
        let env = fake.env().await;
        let reply = readdress(&env, "198.51.100.1/24").await;
        let job = ended(&env, reply).await;
        assert_eq!(job["state"], "failure");
        let message = job["message"].as_str().unwrap();
        assert!(
            message.starts_with("The network wasn't changed: ") && message.ends_with(MAY_BE_OFF),
            "{message}"
        );
        assert_eq!(order(&env), [r#"S3 """#]);
        assert_eq!(fake.address(), left);

        for mode in ["everywhere", "off"] {
            let fake = lost();
            let env = fake.env().await;
            let reply = put_s3(&env, json!({"mode": mode})).await;
            let job = ended(&env, reply).await;
            let message = job["message"].as_str().unwrap();
            assert!(message.ends_with(MAY_BE_OFF), "{mode}: {message}");
            assert_eq!(order(&env), [r#"S3 """#]);
            assert_eq!(fake.address(), left);
        }
    }
}

/// The bridge has its new address, but the hub couldn't read which.
#[tokio::test]
async fn a_failed_read_of_the_new_address() {
    for status in [500, LINK_LOST] {
        let fake = Fake::at("192.0.2.1:8555").fault(Fault {
            call: "GET /1.0/networks/br0",
            body: "",
            status,
            // One before the `202`, one in the job before the change.
            after: 2,
            done: false,
        });
        let env = fake.env().await;
        let reply = readdress(&env, "auto").await;
        let job = ended(&env, reply).await;
        assert_eq!(job["state"], "failure");
        let message = job["message"].as_str().unwrap();
        assert!(
            message.ends_with(&format!(", and {S3_IS_OFF}")),
            "{message}"
        );
        assert_eq!(order(&env), [r#"S3 """#, PATCH]);
        assert_eq!(fake.address(), "");
        assert!(!fake.was_broken());
    }
}

/// Incus makes the host part itself, so the bridge isn't at the address in its
/// config.
#[tokio::test]
async fn an_ipv6_without_a_host_part() {
    let fake = Fake::at("[2001:db8::1]:8555");
    let env = fake.env().await;
    let ipv6 = json!({"address": "2001:db8:1::/64", "nat": false, "dhcp": true});
    let path = url(&env, "/networks/br0");
    let reply = env.hub.patch(&path, json!({"ipv6": ipv6})).await;
    let job = ended(&env, reply).await;
    assert_eq!(job["state"], "failure");
    let message = job["message"].as_str().unwrap();
    assert!(
        message.starts_with("The network was changed, ") && message.ends_with(S3_IS_OFF),
        "{message}"
    );
    assert_eq!(order(&env), [r#"S3 """#, PATCH]);
    assert_eq!(fake.address(), "");
}

/// Set by hand, past the hub: S3 at it would be everywhere, without a code.
#[tokio::test]
async fn a_bridge_at_the_unspecified_address() {
    let env = Fake::new("", vec![("br0", bridge("0.0.0.0/24"))])
        .env()
        .await;
    let reply = put_s3(&env, json!({"mode": "bridge", "network": "br0"})).await;
    let why = "network: `br0` is not a managed bridge with an IPv4 address";
    refused(reply, StatusCode::BAD_REQUEST, why);
    assert!(writes(&env).is_empty());
}

/// Incus lists a new bridge before it has set it up, and takes it away again if
/// that fails: `s3.set` must not find it in between.
#[tokio::test]
async fn a_new_bridge_waits_for_its_turn() {
    let env = Fake::at("").env().await;
    let lock = env.hub.state.locks.host_wide(&env.host);
    let turn = lock.lock().await;
    let ip = |address: &str| json!({"address": address, "nat": true, "dhcp": true});
    let new = json!({"name": "br9", "ipv4": ip("203.0.113.1/24"), "ipv6": ip("none")});
    let reply = env.hub.post(&url(&env, "/networks"), new).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(writes(&env).is_empty());
    drop(turn);
    succeeded(&ended(&env, reply).await, "network.create");
    assert_eq!(order(&env), ["POST /1.0/networks"]);
}

#[tokio::test]
async fn deleting_the_bridge_turns_s3_off() {
    let delete = "DELETE /1.0/networks/br0";
    let fake = Fake::at("192.0.2.1:8555");
    let env = fake.env().await;
    let reply = env.hub.delete(&url(&env, "/networks/br0")).await;
    succeeded(&ended(&env, reply).await, "network.delete");
    assert_eq!(order(&env), [r#"S3 """#, delete]);
    assert!(!fake.was_broken());

    let fake = Fake::at("192.0.2.1:8555").fails(delete, "", 500);
    let env = fake.env().await;
    let reply = env.hub.delete(&url(&env, "/networks/br0")).await;
    let job = ended(&env, reply).await;
    let message = job["message"].as_str().unwrap();
    assert!(
        message.ends_with(&format!(", and {S3_IS_OFF}")),
        "{message}"
    );
    assert_eq!(order(&env), [r#"S3 """#, delete]);
}

/// Whatever comes first, S3 is where the bridge is in the end, and was never at
/// an address that is gone.
#[tokio::test]
async fn an_edit_and_s3_set_dont_cross() {
    for lead in 0..40 {
        let fake = Fake::at("");
        let env = fake.env().await;
        let edit = async {
            let reply = readdress(&env, "198.51.100.1/24").await;
            ended(&env, reply).await
        };
        let set = async {
            for _ in 0..lead {
                tokio::task::yield_now().await;
            }
            let reply = put_s3(&env, json!({"mode": "bridge"})).await;
            ended(&env, reply).await
        };
        let (edit, set) = tokio::join!(edit, set);
        succeeded(&edit, "network.update");
        succeeded(&set, "s3.set");
        assert!(!fake.was_broken(), "{lead}: {:?}", order(&env));
        assert_eq!(fake.address(), "198.51.100.1:8555", "{lead}");
    }
}
