//! The images a host keeps, against a scripted Incus.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use server::clock::Clock;
use server::keys::access::{KeyHosts, Level, Permissions, ReadLevel};
use server::keys::store::{self, NewKey};

mod common;

use common::incus::{Call, Env, LINK_LOST, TIMED_OUT, env, incus, operation, sync};

const ALL: &str = "/1.0/images?recursion=1&all-projects=true";
const ALIASES: &str = "/1.0/images/aliases";
const FP: &str = "06b86454720d36b20f94e31c6812e05ec51c1b568cf3a8abd273769d213394bb";
const OCI: &str = "084dd79dd1360fd25a2479eb46674c2a5ef3022a40fe03c91ab3603e3402b8e1";
const VM: &str = "c3ab8ff13720e8ad9047dd39466b3c8974e592c2fa383d4a3960714caef0c4f2";

fn path(fingerprint: &str) -> String {
    format!("/1.0/images/{fingerprint}")
}

fn alias(name: &str) -> Value {
    json!({"name": name, "description": ""})
}

/// One with names, of `default`.
fn named(aliases: &[&str]) -> Value {
    json!({
        "fingerprint": FP, "project": "default",
        "aliases": aliases.iter().map(|name| alias(name)).collect::<Vec<_>>(),
        "architecture": "aarch64", "type": "container", "size": 130_000_000,
        "cached": false, "public": true, "auto_update": true,
        "created_at": "2026-03-01T10:00:00Z", "expires_at": "0001-01-01T00:00:00Z",
        "profiles": ["default", "web"],
        "properties": {"description": "Debian", "os": "Debian", "variant": "cloud"},
    })
}

/// A cached app image: no name, no description, never "created".
fn oci() -> Value {
    json!({
        "fingerprint": OCI, "project": "media", "aliases": [],
        "architecture": "x86_64", "type": "container", "size": 20_000_000,
        "cached": true, "created_at": "0001-01-01T00:00:00Z",
        "profiles": null,
        "properties": {"type": "oci"},
    })
}

fn vm() -> Value {
    json!({
        "fingerprint": VM, "project": "default", "aliases": [alias("win"), alias("a-first")],
        "architecture": "x86_64", "type": "virtual-machine", "size": 5_000_000_000_u64,
        "cached": false, "created_at": "2026-05-01T10:00:00+02:00",
        "properties": {"description": "A VM", "variant": "default"},
    })
}

/// How the writes of an [`images`] Incus go: the status of each.
#[derive(Clone, Copy)]
struct Writes {
    /// Of a `POST` of the alias named first.
    post: (&'static str, u16),
    put: u16,
    /// Of a `DELETE` of the alias named first.
    delete_alias: (&'static str, u16),
    delete_image: u16,
}

const FINE: Writes = Writes {
    post: ("", 200),
    put: 200,
    delete_alias: ("", 200),
    delete_image: 200,
};

/// An Incus that has `record` as the image [`FP`], in `default` and in `media`.
async fn images(record: Value, writes: Writes) -> Env {
    env(incus(move |call| {
        let status = match (call.method.as_str(), call.path.as_str()) {
            ("GET", ALL) => return sync(json!([oci(), named(&["debian/12"]), vm()])),
            ("GET", image) if image.starts_with("/1.0/images/") => {
                let plain = image.split('?').next().unwrap();
                if plain == path(FP) {
                    let (status, mut body) = sync(record.clone());
                    body["etag"] = json!("\"i1\"");
                    return (status, body);
                }
                404
            }
            ("POST", _) if call.body["name"] == writes.post.0 => writes.post.1,
            ("PUT", _) => writes.put,
            ("DELETE", gone) if gone.starts_with(ALIASES) => {
                let name = gone.strip_prefix(ALIASES).unwrap().split('?').next();
                match name == Some(&format!("/{}", writes.delete_alias.0)) {
                    true => writes.delete_alias.1,
                    false => 200,
                }
            }
            ("DELETE", _) => writes.delete_image,
            _ => 200,
        };
        let error = match status {
            200 => return sync(json!({})),
            TIMED_OUT => return (status, json!({})),
            404 => "Image not found",
            409 => "Alias already exists",
            412 => "ETag doesn't match",
            _ => "boom",
        };
        (status, json!({"type": "error", "error": error}))
    }))
    .await
}

fn url(env: &Env, rest: &str) -> String {
    format!("/api/v1/hosts/{}/local-images{rest}", env.host)
}

/// What Incus was asked about images.
fn asked(env: &Env) -> Vec<Call> {
    let calls = env.fake.calls().into_iter();
    calls
        .filter(|call| call.path.starts_with("/1.0/images"))
        .collect()
}

/// Those that write, as `METHOD path`.
fn writes(env: &Env) -> Vec<String> {
    let calls = asked(env).into_iter();
    calls
        .filter(|call| call.method != "GET")
        .map(|call| format!("{} {}", call.method, call.path))
        .collect()
}

async fn patch(env: &Env, rest: &str, body: Value) -> (StatusCode, Value) {
    let url = url(env, rest);
    env.hub
        .request(Method::PATCH, &url, Some(&env.hub.session), &[], Some(body))
        .await
}

async fn delete(env: &Env, rest: &str) -> (StatusCode, Value) {
    let url = url(env, rest);
    env.hub
        .api(Method::DELETE, &url, Some(&env.hub.session))
        .await
}

/// The job that the `202` started, once it ended.
async fn job(env: &Env, (status, body): (StatusCode, Value)) -> Value {
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    env.finished(body["job_id"].as_str().unwrap()).await
}

#[tokio::test]
async fn lists_all_projects() {
    let env = images(named(&[]), FINE).await;
    let (status, body) = env.hub.get(&url(&env, "")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let paths: Vec<_> = asked(&env).into_iter().map(|call| call.path).collect();
    assert_eq!(paths, [ALL]);
    // Newest first; one without a time is last.
    assert_eq!(
        body,
        json!([
            {
                "fingerprint": VM, "project": "default", "aliases": ["a-first", "win"],
                "description": "A VM", "kind": "vm", "oci": false,
                "architecture": "x86_64", "size": 5_000_000_000_u64,
                "created_at": 1_777_622_400, "cached": false, "cloud_init": false,
            },
            {
                "fingerprint": FP, "project": "default", "aliases": ["debian/12"],
                "description": "Debian", "kind": "container", "oci": false,
                "architecture": "aarch64", "size": 130_000_000,
                "created_at": 1_772_359_200, "cached": false, "cloud_init": true,
            },
            {
                "fingerprint": OCI, "project": "media", "aliases": [],
                "description": "", "kind": "container", "oci": true,
                "architecture": "x86_64", "size": 20_000_000,
                "created_at": null, "cached": true, "cloud_init": false,
            },
        ])
    );
}

#[tokio::test]
async fn an_oci_and_a_cached_image_say_so() {
    let env = images(named(&[]), FINE).await;
    let (_, body) = env.hub.get(&url(&env, "")).await;
    let images = body.as_array().unwrap().iter();
    let marks: Vec<_> = images
        .map(|image| {
            (
                image["fingerprint"].clone(),
                &image["oci"],
                &image["cached"],
            )
        })
        .collect();
    let (yes, no) = (json!(true), json!(false));
    assert_eq!(
        marks,
        [
            (json!(VM), &no, &no),
            (json!(FP), &no, &no),
            (json!(OCI), &yes, &yes),
        ]
    );
}

#[tokio::test]
async fn names_change_by_difference() {
    let env = images(named(&["kept", "old"]), FINE).await;
    let body = json!({"aliases": ["new", "kept", "new"], "description": "Debian 12"});
    let job = job(&env, patch(&env, &format!("/{FP}"), body).await).await;
    assert_eq!(job["state"], "success", "{job}");
    assert_eq!(job["kind"], "image.update", "{job}");
    assert_eq!(job["target"], FP, "{job}");

    // Adding first and removing last, so a refusal takes no name away.
    assert_eq!(
        writes(&env),
        [
            format!("POST {ALIASES}"),
            format!("PUT {}", path(FP)),
            format!("DELETE {ALIASES}/old"),
        ]
    );
    let calls = asked(&env);
    let sent = |method: &str| calls.iter().find(|call| call.method == method).unwrap();
    assert_eq!(sent("POST").body, json!({"name": "new", "target": FP}));
    assert_eq!(sent("PUT").if_match, "\"i1\"");
    // All the properties, and what else Incus would otherwise reset.
    assert_eq!(
        sent("PUT").body,
        json!({
            "public": true, "auto_update": true, "expires_at": "0001-01-01T00:00:00Z",
            "profiles": ["default", "web"],
            "properties": {"description": "Debian 12", "os": "Debian", "variant": "cloud"},
        })
    );
}

#[tokio::test]
async fn an_image_with_no_profiles_keeps_none() {
    let mut record = named(&[]);
    record["profiles"] = json!(null);
    let env = images(record, FINE).await;
    let body = json!({"aliases": [], "description": ""});
    let job = job(&env, patch(&env, &format!("/{FP}"), body).await).await;
    assert_eq!(job["state"], "success", "{job}");
    let put = asked(&env).into_iter().find(|call| call.method == "PUT");
    let put = put.unwrap().body;
    // Incus gives an image the `default` profile when the list is left out.
    assert_eq!(put["profiles"], json!([]));
    assert_eq!(
        put["properties"],
        json!({"os": "Debian", "variant": "cloud"})
    );
}

#[tokio::test]
async fn nothing_changed_writes_nothing() {
    let env = images(named(&["kept"]), FINE).await;
    let body = json!({"aliases": ["kept"], "description": "Debian"});
    let job = job(&env, patch(&env, &format!("/{FP}"), body).await).await;
    assert_eq!(job["state"], "success", "{job}");
    assert!(writes(&env).is_empty());
}

/// Incus takes all after `aliases/` as the name, `/` and all.
#[tokio::test]
async fn an_alias_goes_into_a_path_by_its_segments() {
    let env = images(named(&["debian/12", "os/100%", "é:1/..a"]), FINE).await;
    let body = json!({"aliases": [], "description": "Debian"});
    let job = job(&env, patch(&env, &format!("/{FP}"), body).await).await;
    assert_eq!(job["state"], "success", "{job}");
    assert_eq!(
        writes(&env),
        [
            format!("DELETE {ALIASES}/debian/12"),
            format!("DELETE {ALIASES}/os/100%25"),
            format!("DELETE {ALIASES}/%C3%A9%3A1/..a"),
        ]
    );
}

/// Incus takes these, but the agent passes no such path on.
#[tokio::test]
async fn a_name_that_no_path_can_carry_is_refused_before_anything() {
    for name in ["a//b", "a/", "/a", "a/./b", "a/../b", ".."] {
        let env = images(named(&[name, "old"]), FINE).await;
        let body = json!({"aliases": ["new"], "description": "other"});
        let (status, body) = patch(&env, &format!("/{FP}"), body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{name}: {body}");
        let message = format!(
            "aliases: '{name}' can't be removed here, as it has an empty, '.' or '..' part \
             between slashes"
        );
        assert_eq!(body["error"]["message"], message, "{body}");
        assert!(writes(&env).is_empty(), "{name}");
    }
}

#[tokio::test]
async fn a_name_the_hub_would_not_make_can_be_kept() {
    let env = images(named(&["a/../b", "a//b", "é"]), FINE).await;
    let kept = ["é", "a//b", "a/../b", "os/debian:12_a.b-c"];
    let body = json!({"aliases": kept, "description": "Debian"});
    let job = job(&env, patch(&env, &format!("/{FP}"), body).await).await;
    assert_eq!(job["state"], "success", "{job}");
    assert_eq!(writes(&env), [format!("POST {ALIASES}")]);
}

#[tokio::test]
async fn bad_new_names_are_refused() {
    let env = images(named(&[]), FINE).await;
    let long = "a".repeat(64);
    let bad = [
        "", "/a", "a/", "a//b", "-a", "a b", "a?b", "a%2Fb", "é", ".", "..", "a/..", "./a",
        "a/./b", &long, // Incus wants a letter or digit at both ends.
        "_a", ".a", ":a", "b-", "a_", "a.", "a:",
    ];
    for name in bad {
        let body = json!({"aliases": [name], "description": "Debian"});
        let (status, body) = patch(&env, &format!("/{FP}"), body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{name:?}: {body}");
    }
    assert!(writes(&env).is_empty());

    let longest = "a".repeat(63);
    let body = json!({"aliases": [longest, "1", "A-_.:/b"], "description": "Debian"});
    let job = job(&env, patch(&env, &format!("/{FP}"), body).await).await;
    assert_eq!(job["state"], "success", "{job}");
}

#[tokio::test]
async fn both_fields_are_asked_for() {
    let env = images(named(&["kept"]), FINE).await;
    for body in [json!({"description": "x"}), json!({"aliases": []})] {
        let (status, body) = patch(&env, &format!("/{FP}"), body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    }
    assert!(asked(&env).is_empty());
}

/// The message of a change to those names and another description that stops.
async fn stopped(had: &[&str], wanted: &[&str], writes: Writes) -> (Env, String) {
    let env = images(named(had), writes).await;
    let body = json!({"aliases": wanted, "description": "other"});
    let job = job(&env, patch(&env, &format!("/{FP}"), body).await).await;
    assert_eq!(job["state"], "failure", "{job}");
    let message = job["message"].as_str().unwrap().to_owned();
    (env, message)
}

#[tokio::test]
async fn a_refused_name_says_what_was_saved() {
    let refused = Writes {
        post: ("b", 409),
        ..FINE
    };
    let (env, message) = stopped(&["old"], &["a", "b", "c"], refused).await;
    assert_eq!(
        message,
        "Alias already exists ('a' was added; 'b' was not added; 'c' was not added; \
         the description was not saved; 'old' was not removed)"
    );
    // Nothing is taken away, and nothing more is tried.
    assert_eq!(
        writes(&env),
        [format!("POST {ALIASES}"), format!("POST {ALIASES}")]
    );
}

#[tokio::test]
async fn a_description_changed_meanwhile_says_what_was_saved() {
    let changed = Writes { put: 412, ..FINE };
    let (env, message) = stopped(&["old"], &["new"], changed).await;
    assert_eq!(
        message,
        "it was changed meanwhile; read it again ('new' was added; the description was \
         not saved; 'old' was not removed)"
    );
    assert_eq!(
        writes(&env),
        [format!("POST {ALIASES}"), format!("PUT {}", path(FP))]
    );
}

#[tokio::test]
async fn a_name_that_is_not_removed_says_what_was_saved() {
    let refused = Writes {
        delete_alias: ("old/2", 500),
        ..FINE
    };
    let had = ["old/1", "old/2", "old/3"];
    let (env, message) = stopped(&had, &["new"], refused).await;
    assert_eq!(
        message,
        "boom ('new' was added; the description was saved; 'old/1' was removed; \
         'old/2' was not removed; 'old/3' was not removed)"
    );
    assert_eq!(writes(&env).len(), 4);
}

#[tokio::test]
async fn a_write_without_an_answer_may_have_happened() {
    let cases = [
        (
            Writes {
                post: ("new", TIMED_OUT),
                ..FINE
            },
            "'new' may still have been added; the description was not saved; \
             'old' was not removed",
        ),
        (
            Writes {
                put: TIMED_OUT,
                ..FINE
            },
            "'new' was added; the description may still have been saved; \
             'old' was not removed",
        ),
        (
            Writes {
                delete_alias: ("old", TIMED_OUT),
                ..FINE
            },
            "'new' was added; the description was saved; 'old' may still have been removed",
        ),
    ];
    for (lost, said) in cases {
        let (_env, message) = stopped(&["old"], &["new"], lost).await;
        assert_eq!(
            message,
            format!("Incus did not answer within 30 s ({said})")
        );
    }
}

#[tokio::test]
async fn a_delete_without_an_answer_may_have_happened() {
    let lost = Writes {
        delete_image: TIMED_OUT,
        ..FINE
    };
    let env = images(named(&[]), lost).await;
    let job = job(&env, delete(&env, &format!("/{FP}")).await).await;
    assert_eq!(
        job["message"], "Incus did not answer within 30 s (the image may still have been deleted)",
        "{job}"
    );
}

#[tokio::test]
async fn delete_sends_delete() {
    let env = images(named(&[]), FINE).await;
    let job = job(&env, delete(&env, &format!("/{FP}")).await).await;
    assert_eq!(job["state"], "success", "{job}");
    assert_eq!(job["kind"], "image.delete", "{job}");
    assert_eq!(job["target"], FP, "{job}");
    assert_eq!(writes(&env), [format!("DELETE {}", path(FP))]);
}

#[tokio::test]
async fn writes_are_in_the_project() {
    let env = images(named(&["old"]), FINE).await;
    let rest = format!("/{FP}?project=media");
    let body = json!({"aliases": ["new"], "description": "other"});
    let change = job(&env, patch(&env, &rest, body).await).await;
    assert_eq!(change["project"], "media", "{change}");
    let gone = job(&env, delete(&env, &rest).await).await;
    assert_eq!(gone["project"], "media", "{gone}");
    assert_eq!(
        writes(&env),
        [
            format!("POST {ALIASES}?project=media"),
            format!("PUT {}?project=media", path(FP)),
            format!("DELETE {ALIASES}/old?project=media"),
            format!("DELETE {}?project=media", path(FP)),
        ]
    );
}

#[tokio::test]
async fn a_bad_fingerprint() {
    let env = images(named(&[]), FINE).await;
    let body = json!({"aliases": [], "description": ""});
    let long = "a".repeat(65);
    for bad in ["0123456789a", "0123456789ag", "aliases", "%2E%2E", &long] {
        let rest = format!("/{bad}");
        let (status, answer) = delete(&env, &rest).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}: {answer}");
        let (status, answer) = patch(&env, &rest, body.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}: {answer}");
    }
    assert!(asked(&env).is_empty());
}

#[tokio::test]
async fn an_image_that_is_not_there() {
    let env = images(named(&[]), FINE).await;
    let rest = "/0123456789ab";
    let body = json!({"aliases": [], "description": ""});
    for (status, answer) in [delete(&env, rest).await, patch(&env, rest, body).await] {
        assert_eq!(status, StatusCode::NOT_FOUND, "{answer}");
        assert_eq!(answer["error"]["message"], "no such image", "{answer}");
    }
    assert!(writes(&env).is_empty());
}

#[tokio::test]
async fn keys_are_refused() {
    let env = images(named(&[]), FINE).await;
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
    let one = url(&env, &format!("/{FP}"));
    let publish = publish_url(&env, "web", "");
    for (method, path) in [
        (Method::POST, publish),
        (Method::GET, url(&env, "")),
        (Method::PATCH, one.clone()),
        (Method::DELETE, one),
    ] {
        let (status, body) = env.hub.api(method, &path, Some(&key)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {body}");
        assert_eq!(body["error"]["code"], "key_forbidden", "{path}: {body}");
    }
    assert!(asked(&env).is_empty());
}

const PUBLISH: &str = "/1.0/images";
const WAIT: &str = "/1.0/operations/op1/wait?timeout=30";

/// An Incus to publish from: `web` and its snapshots, the project `media` and
/// the names that images have.
struct Publishing {
    status: &'static str,
    /// `features.images` of `media`.
    own_images: &'static str,
    /// Of the images of `default`, and of those of `media`.
    taken: [&'static str; 2],
    /// The answer to the publish: 202 starts an operation.
    post: u16,
    /// The answer to its `wait`: the operation's status and error.
    end: (u16, &'static str),
    /// While set, the operation still runs.
    held: Arc<AtomicBool>,
}

impl Default for Publishing {
    fn default() -> Self {
        Self {
            status: "Stopped",
            own_images: "false",
            taken: ["debian/12", "films"],
            post: 202,
            end: (200, ""),
            held: Arc::default(),
        }
    }
}

impl Publishing {
    async fn env(self) -> Env {
        env(incus(move |call| {
            let (path, query) = call.path.split_once('?').unwrap_or((&call.path, ""));
            let missing = |what: &str| (404, json!({"type": "error", "error": what}));
            match (call.method.as_str(), path) {
                ("GET", "/1.0/instances/web") => sync(json!({"status": self.status})),
                ("GET", "/1.0/instances/web/snapshots/s1") => sync(json!({"name": "s1"})),
                ("GET", "/1.0/instances/web/snapshots/before%20it") => sync(json!({})),
                ("GET", "/1.0/projects/media") => sync(json!({
                    "name": "media",
                    "config": {"features.images": self.own_images},
                })),
                ("GET", "/1.0/images/aliases") => {
                    // Incus gives those of `default` for one without its own.
                    let own = ["true", "1", "yes", "on"];
                    let own = own.contains(&self.own_images.to_lowercase().as_str());
                    let media = query.contains("project=media") && own;
                    sync(json!([{"name": self.taken[usize::from(media)]}]))
                }
                // What a start, a delete and a restore write.
                ("PUT", "/1.0/instances/web/state" | "/1.0/instances/web")
                | ("DELETE", "/1.0/instances/web") => sync(json!({})),
                ("POST", PUBLISH) => match self.post {
                    202 => (
                        202,
                        json!({"type": "async", "operation": "/1.0/operations/op1"}),
                    ),
                    LINK_LOST | TIMED_OUT => (self.post, json!({})),
                    status => (status, json!({"type": "error", "error": "refused"})),
                },
                ("GET", "/1.0/operations/op1/wait") => match self.end {
                    _ if self.held.load(Ordering::SeqCst) => operation(103, ""),
                    (LINK_LOST, _) => (LINK_LOST, json!({})),
                    (404, error) => missing(error),
                    (status, error) => operation(status, error),
                },
                _ => missing("not found"),
            }
        }))
        .await
    }
}

fn publish_url(env: &Env, name: &str, query: &str) -> String {
    format!("/api/v1/hosts/{}/instances/{name}/publish{query}", env.host)
}

async fn publish(env: &Env, query: &str, body: Value) -> (StatusCode, Value) {
    env.hub.post(&publish_url(env, "web", query), body).await
}

fn request(alias: &str) -> Value {
    json!({"alias": alias, "description": "My site"})
}

/// The body of the publish that Incus got.
fn sent(env: &Env) -> Value {
    let calls = asked(env).into_iter();
    let mut posts = calls.filter(|call| call.method == "POST");
    let body = posts.next().expect("nothing was published").body;
    assert!(posts.next().is_none(), "published twice");
    body
}

/// Nothing was written, and there is no job.
fn nothing_started(env: &Env) {
    assert!(writes(env).is_empty(), "{:?}", writes(env));
    assert!(env.hub.state.jobs.all().is_empty());
}

#[tokio::test]
async fn a_stopped_instance() {
    let env = Publishing::default().env().await;
    let job = job(&env, publish(&env, "", request("my/site")).await).await;
    assert_eq!(job["state"], "success", "{job}");
    assert_eq!(job["kind"], "image.publish", "{job}");
    assert_eq!(job["target"], "web", "{job}");
    assert_eq!(job.get("project"), None, "{job}");
    assert_eq!(
        sent(&env),
        json!({
            "source": {"type": "instance", "name": "web"},
            "aliases": [{"name": "my/site"}],
            "properties": {"description": "My site"},
        })
    );
    assert_eq!(writes(&env), [format!("POST {PUBLISH}")]);
    // It waited for Incus to be done.
    assert_eq!(env.fake.count("GET", WAIT), 1);
    let names = "/1.0/images/aliases?recursion=1";
    assert_eq!(env.fake.count("GET", names), 1);
}

#[tokio::test]
async fn a_snapshot_of_a_running_one() {
    for snapshot in ["s1", "before it"] {
        let running = Publishing {
            status: "Running",
            ..Publishing::default()
        };
        let env = running.env().await;
        let mut body = request("site");
        body["snapshot"] = snapshot.into();
        let job = job(&env, publish(&env, "", body).await).await;
        assert_eq!(job["state"], "success", "{job}");
        assert_eq!(job["target"], "web", "{job}");
        assert_eq!(
            sent(&env)["source"],
            json!({"type": "snapshot", "name": format!("web/{snapshot}")})
        );
    }
}

#[tokio::test]
async fn running_without_a_snapshot() {
    for status in ["Running", "Frozen", "Error"] {
        let running = Publishing {
            status,
            ..Publishing::default()
        };
        let env = running.env().await;
        let (status, body) = publish(&env, "", request("site")).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["error"]["code"], "conflict", "{body}");
        assert_eq!(
            body["error"]["message"],
            "stop it first, or pick a snapshot"
        );
        nothing_started(&env);
    }
}

#[tokio::test]
async fn a_taken_alias() {
    let env = Publishing::default().env().await;
    let (status, body) = publish(&env, "", request("debian/12")).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "conflict", "{body}");
    assert_eq!(
        body["error"]["message"],
        "there is already an image named 'debian/12' in the project default"
    );
    nothing_started(&env);
}

/// The names that count are those where the image lands.
#[tokio::test]
async fn a_taken_alias_of_a_project() {
    let cases = [
        // With images of `default`, whose names are then taken.
        ("false", "debian/12", "films", "default"),
        ("", "debian/12", "films", "default"),
        // With its own, however Incus lets that be written.
        ("true", "films", "debian/12", "media"),
        ("TRUE", "films", "debian/12", "media"),
        ("1", "films", "debian/12", "media"),
        ("yes", "films", "debian/12", "media"),
        ("On", "films", "debian/12", "media"),
    ];
    for (own_images, taken, free, lands_in) in cases {
        let media = || Publishing {
            own_images,
            ..Publishing::default()
        };
        let env = media().env().await;
        let (status, body) = publish(&env, "?project=media", request(taken)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        let message =
            format!("there is already an image named '{taken}' in the project {lands_in}");
        assert_eq!(body["error"]["message"], message, "{body}");
        nothing_started(&env);

        let env = media().env().await;
        let started = publish(&env, "?project=media", request(free)).await;
        let job = job(&env, started).await;
        assert_eq!(job["state"], "success", "{job}");
        assert_eq!(job["project"], "media", "{job}");
        // Published from the instance's project, wherever the image goes.
        assert_eq!(writes(&env), [format!("POST {PUBLISH}?project=media")]);
    }
}

#[tokio::test]
async fn a_bad_publish() {
    let env = Publishing::default().env().await;
    let cases = [
        json!({"description": "x"}),
        json!({"alias": "site"}),
        json!({"alias": "", "description": "x"}),
        json!({"alias": "a b", "description": "x"}),
        json!({"alias": "a/../b", "description": "x"}),
        json!({"alias": "site", "description": "x", "snapshot": ""}),
        json!({"alias": "site", "description": "x", "snapshot": "a/b"}),
        json!({"alias": "site", "description": "x", "snapshot": ".."}),
    ];
    for body in cases {
        let (status, answer) = publish(&env, "", body.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {answer}");
    }
    assert!(asked(&env).is_empty());
    nothing_started(&env);
}

#[tokio::test]
async fn publishing_what_is_not_there() {
    let env = Publishing::default().env().await;
    let url = publish_url(&env, "gone", "");
    let (status, body) = env.hub.post(&url, request("site")).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"]["message"], "no such instance", "{body}");

    let mut asked = request("site");
    asked["snapshot"] = "gone".into();
    let (status, body) = publish(&env, "", asked).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"]["message"], "no such snapshot", "{body}");
    nothing_started(&env);
}

const PUBLISHING: &str = "it is being published as an image; try again when that is done";
const BUSY: &str = "something else is running on it; try again";
const SWAPPING: &str = "an update or rollback of it is running";

/// A start, a delete and a restore of `web`.
async fn other_writes(env: &Env) -> [(StatusCode, Value); 3] {
    let instance = format!("/api/v1/hosts/{}/instances/web", env.host);
    let session = Some(env.hub.session.as_str());
    let restore = format!("{instance}/snapshots/s1/restore");
    [
        env.action("web", json!({"action": "start", "force": false}))
            .await,
        env.hub.api(Method::DELETE, &instance, session).await,
        env.hub.api(Method::POST, &restore, session).await,
    ]
}

fn is_refused((status, body): (StatusCode, Value), why: &str) {
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "conflict", "{body}");
    assert_eq!(body["error"]["message"], why, "{body}");
}

/// A hub whose publishes keep running until the flag is cleared.
async fn held_publishes() -> (Env, Arc<AtomicBool>) {
    let held = Arc::new(AtomicBool::new(true));
    let slow = Publishing {
        held: held.clone(),
        ..Publishing::default()
    };
    (slow.env().await, held)
}

/// Incus would let it start, and report a publish of a changing disk as done.
#[tokio::test]
async fn a_publish_holds_the_instance_for_itself() {
    let (env, held) = held_publishes().await;
    let (status, body) = publish(&env, "", request("site")).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");

    for answer in other_writes(&env).await {
        is_refused(answer, PUBLISHING);
    }
    is_refused(publish(&env, "", request("other")).await, PUBLISHING);
    let mut snapshot = request("other");
    snapshot["snapshot"] = "s1".into();
    is_refused(publish(&env, "", snapshot).await, PUBLISHING);
    let locks = &env.hub.state.locks;
    for claim in [
        locks.claim_update(&env.host, "web"),
        locks.claim_rollback(&env.host, "web"),
    ] {
        assert_eq!(claim.err().unwrap().message, PUBLISHING);
    }
    // Only the publish has reached Incus.
    let calls = env.fake.calls().into_iter();
    let written: Vec<_> = calls.filter(|call| call.method != "GET").collect();
    assert_eq!(written.len(), 1, "{written:?}");

    held.store(false, Ordering::SeqCst);
    let published = env.finished(body["job_id"].as_str().unwrap()).await;
    assert_eq!(published["state"], "success", "{published}");
    for answer in other_writes(&env).await {
        let done = job(&env, answer).await;
        assert_eq!(done["state"], "success", "{done}");
    }
}

/// A snapshot doesn't change.
#[tokio::test]
async fn publishing_a_snapshot_shares_the_instance() {
    let (env, held) = held_publishes().await;
    let mut snapshot = request("site");
    snapshot["snapshot"] = "s1".into();
    let (status, body) = publish(&env, "", snapshot.clone()).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");

    let (status, answer) = publish(&env, "", snapshot).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
    let (status, answer) = env
        .action("web", json!({"action": "start", "force": false}))
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
    // Not the instance as it is, nor a swap of it.
    is_refused(publish(&env, "", request("other")).await, BUSY);
    assert!(
        env.hub
            .state
            .locks
            .claim_rollback(&env.host, "web")
            .is_err()
    );

    held.store(false, Ordering::SeqCst);
    let job = env.finished(body["job_id"].as_str().unwrap()).await;
    assert_eq!(job["state"], "success", "{job}");
}

#[tokio::test]
async fn a_publish_waits_for_nothing() {
    let env = Publishing::default().env().await;
    let locks = &env.hub.state.locks;
    let write = locks.write(&env.host, "web").unwrap();
    is_refused(publish(&env, "", request("site")).await, BUSY);
    drop(write);
    // An update keeps others off only once it has downloaded.
    let update = locks.claim_update(&env.host, "web").unwrap();
    is_refused(publish(&env, "", request("site")).await, SWAPPING);
    drop(update);
    nothing_started(&env);
    assert!(asked(&env).is_empty());

    // Neither a refused request nor a failed job keeps the instance.
    let (status, body) = publish(&env, "", request("debian/12")).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    locks.claim_rollback(&env.host, "web").unwrap();
    let failing = Publishing {
        post: 400,
        ..Publishing::default()
    };
    let env = failing.env().await;
    let job = job(&env, publish(&env, "", request("site")).await).await;
    assert_eq!(job["state"], "failure", "{job}");
    env.hub
        .state
        .locks
        .claim_rollback(&env.host, "web")
        .unwrap();
}

/// The message of the job of a publish that fails.
async fn unpublished(incus: Publishing) -> String {
    let env = incus.env().await;
    let job = job(&env, publish(&env, "", request("site")).await).await;
    assert_eq!(job["state"], "failure", "{job}");
    job["message"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn a_refused_publish_says_why() {
    let refused = Publishing {
        post: 400,
        ..Publishing::default()
    };
    assert_eq!(unpublished(refused).await, "refused");
    let failed = Publishing {
        end: (400, "no space left on device"),
        ..Publishing::default()
    };
    assert_eq!(unpublished(failed).await, "no space left on device");
}

/// Incus makes the image first and names it after.
#[tokio::test]
async fn a_name_taken_meanwhile_leaves_an_image() {
    let cases = [
        "Alias already exists: site",
        "Add new image alias to the database: boom",
        "Fetch image \"06b86454\": boom",
        "Fetch image alias \"site\": boom",
        "Failed syncing image between servers: boom",
    ];
    for text in cases {
        let late = Publishing {
            end: (400, text),
            ..Publishing::default()
        };
        assert_eq!(
            unpublished(late).await,
            format!("{text} (the image may exist without its name)")
        );
    }
}

#[tokio::test]
async fn a_publish_without_an_answer_may_have_happened() {
    let cases = [
        // The request itself.
        Publishing {
            post: TIMED_OUT,
            ..Publishing::default()
        },
        Publishing {
            post: LINK_LOST,
            ..Publishing::default()
        },
        // Following it.
        Publishing {
            end: (LINK_LOST, ""),
            ..Publishing::default()
        },
        Publishing {
            end: (404, "Operation not found"),
            ..Publishing::default()
        },
        // It runs longer than the hub follows it.
        Publishing {
            end: (103, ""),
            ..Publishing::default()
        },
    ];
    for lost in cases {
        let message = unpublished(lost).await;
        assert!(message.ends_with(" (the image may exist)"), "{message}");
    }
}
