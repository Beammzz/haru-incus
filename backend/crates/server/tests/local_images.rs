//! The images a host keeps, against a scripted Incus.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use server::clock::Clock;
use server::keys::access::{KeyHosts, Level, Permissions, ReadLevel};
use server::keys::store::{self, NewKey};

mod common;

use common::hub::wait_until;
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
        (Method::DELETE, one.clone()),
        (Method::GET, format!("{one}/files")),
        (Method::GET, format!("{one}/files/image")),
        (
            Method::PUT,
            format!("/api/v1/hosts/{}/local-image-uploads/site", env.host),
        ),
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
        env(self.handler()).await
    }

    fn handler(self) -> impl FnMut(&Call) -> (u16, Value) + Send + 'static {
        incus(move |call| {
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
        })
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

/// A publish whose link drops while the hub follows it, once it has dropped.
async fn publish_that_lost_its_link() -> (Env, String) {
    let lost = Publishing {
        end: (LINK_LOST, ""),
        ..Publishing::default()
    };
    let env = lost.env().await;
    let (status, body) = publish(&env, "", request("site")).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    wait_until(|| env.is_offline()).await;
    (env, body["job_id"].as_str().unwrap().to_owned())
}

/// Why `web` can't be rolled back, if it can't.
fn held_off(env: &Env) -> Option<String> {
    let claim = env.hub.state.locks.claim_rollback(&env.host, "web");
    claim.err().map(|e| e.message.into_owned())
}

/// Let `secs` pass at once. The clock isn't left paused: it would then jump
/// while the database is at work, which loses one that is in memory.
async fn pass(secs: u64) {
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(secs)).await;
    tokio::time::resume();
}

/// Incus goes on reading the disk while the link is down.
#[tokio::test]
async fn a_publish_keeps_its_hold_over_a_lost_link() {
    let (mut env, job_id) = publish_that_lost_its_link().await;
    assert_eq!(held_off(&env).as_deref(), Some(PUBLISHING));

    let held = Arc::new(AtomicBool::new(true));
    let back = Publishing {
        held: held.clone(),
        ..Publishing::default()
    };
    env.reconnect(back.handler()).await;
    for answer in other_writes(&env).await {
        is_refused(answer, PUBLISHING);
    }

    held.store(false, Ordering::SeqCst);
    let published = env.finished(&job_id).await;
    assert_eq!(published["state"], "success", "{published}");
    assert_eq!(held_off(&env), None);
    // Not asked for again, only followed.
    assert_eq!(env.fake.count("POST", PUBLISH), 1);
}

#[tokio::test]
async fn an_operation_gone_after_a_lost_link_may_have_made_the_image() {
    let (mut env, job_id) = publish_that_lost_its_link().await;
    let back = Publishing {
        end: (404, "Operation not found"),
        ..Publishing::default()
    };
    env.reconnect(back.handler()).await;
    let job = env.finished(&job_id).await;
    assert_eq!(job["message"], "Operation not found (the image may exist)");
    assert_eq!(held_off(&env), None);
}

/// The hold lasts as long as the hub follows a publish, about an hour.
#[tokio::test]
async fn a_publish_gives_up_on_a_link_that_stays_lost() {
    let (env, job_id) = publish_that_lost_its_link().await;
    pass(55 * 60).await;
    assert_eq!(held_off(&env).as_deref(), Some(PUBLISHING));
    pass(10 * 60).await;

    let job = env.finished(&job_id).await;
    assert_eq!(job["state"], "failure", "{job}");
    let message = job["message"].as_str().unwrap();
    assert!(message.ends_with(" (the image may exist)"), "{message}");
    assert_eq!(held_off(&env), None);
}

/// Downloading an image, with a hand-rolled agent that keeps to
/// `docs/specs/spec-agent.md`.
mod download {
    use std::time::Duration;

    use axum::body::Body;
    use axum::http::{Request, Response, StatusCode, Version, header};
    use http_body_util::BodyExt;
    use protocol::{AgentMsg, HubMsg, RpcError};
    use serde_json::{Value, json};
    use server::app::router;
    use server::auth::session;
    use tokio::time::timeout;
    use tower::ServiceExt;

    use super::FP;
    use super::common::hub::{Hub, TestAgent, logout};
    use super::common::tls::AgentCert;

    struct Setup {
        hub: Hub,
        agent: TestAgent,
        /// The files of the image [`FP`].
        files: String,
    }

    async fn setup() -> Setup {
        let mut hub = Hub::new().await;
        hub.state.session_check = Duration::from_millis(100);
        let cert = AgentCert::new();
        let host = hub.host("homelab", Some(&cert)).await;
        let agent = hub.agent(&host, &cert).await;
        let files = format!("/api/v1/hosts/{host}/local-images/{FP}/files");
        Setup { hub, agent, files }
    }

    impl Setup {
        /// Ask in the background.
        fn send(&self, request: Request<Body>) -> tokio::task::JoinHandle<Response<Body>> {
            let app = router(self.hub.state.clone());
            tokio::spawn(async move { app.oneshot(request).await.unwrap() })
        }

        fn get(&self, uri: &str) -> tokio::task::JoinHandle<Response<Body>> {
            let token = format!("Bearer {}", self.hub.session);
            let request = Request::get(uri).header(header::AUTHORIZATION, token);
            self.send(request.body(Body::empty()).unwrap())
        }

        async fn opening(&mut self) -> (u32, Value) {
            loop {
                match self.agent.msg().await {
                    HubMsg::StreamOpen {
                        stream_id,
                        kind,
                        args,
                    } => {
                        assert_eq!(kind, "image.download");
                        return (stream_id, args);
                    }
                    // Of the stream before.
                    HubMsg::StreamAck { .. } | HubMsg::StreamClose { .. } => {}
                    other => panic!("expected stream_open, got {other:?}"),
                }
            }
        }

        async fn opened(&mut self, stream_id: u32) {
            self.agent.send(&AgentMsg::StreamOpened { stream_id }).await;
        }

        async fn close(&mut self, stream_id: u32, error: Option<&str>) {
            let error = error.map(|code| RpcError {
                code: code.into(),
                message: format!("it was {code}"),
            });
            let code = None;
            let close = AgentMsg::StreamClose {
                stream_id,
                code,
                error,
            };
            self.agent.send(&close).await;
        }

        /// Answer the stream that asks which parts there are.
        async fn list(&mut self, parts: &[&str]) -> Value {
            let (id, args) = self.opening().await;
            self.opened(id).await;
            let parts: Vec<Value> = parts
                .iter()
                .map(|part| json!({"part": part, "file": format!("{part} \"ä.tar")}))
                .collect();
            let line = format!("{}\n", json!({"parts": parts}));
            self.agent.binary(id, line.as_bytes()).await;
            self.close(id, None).await;
            args
        }

        /// Ask for the part `rootfs`, up to the stream that sends it.
        async fn rootfs(&mut self) -> (tokio::task::JoinHandle<Response<Body>>, u32) {
            let res = self.get(&format!("{}/rootfs", self.files));
            self.list(&["metadata", "rootfs"]).await;
            let (id, args) = self.opening().await;
            assert_eq!(args, json!({"fingerprint": FP, "part": "rootfs"}));
            self.opened(id).await;
            (res, id)
        }

        async fn quiet(&mut self) {
            let got = timeout(Duration::from_millis(200), self.agent.msg()).await;
            if let Ok(message) = got {
                assert!(
                    matches!(message, HubMsg::StreamClose { .. }),
                    "the agent got {message:?}"
                );
            }
        }
    }

    async fn error_of(res: Response<Body>) -> (u16, String) {
        let status = res.status().as_u16();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        (status, body["error"]["code"].as_str().unwrap().to_owned())
    }

    #[tokio::test]
    async fn the_files_of_an_image_are_named() {
        let mut s = setup().await;
        let res = s.get(&format!("{}?project=media", s.files));
        let args = s.list(&["metadata", "rootfs.img"]).await;
        assert_eq!(args, json!({"fingerprint": FP, "project": "media"}));
        let res = res.await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store");
        let body = res.into_body().collect().await.unwrap().to_bytes();
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            body,
            json!({"files": [
                {"part": "metadata", "name": "metadata \"ä.tar"},
                {"part": "rootfs.img", "name": "rootfs.img \"ä.tar"},
            ]})
        );
    }

    /// As a browser starts it: with the cookie, and nothing a page would add.
    #[tokio::test]
    async fn a_part_is_a_harmless_attachment() {
        let mut s = setup().await;
        let cookie = format!("__Host-session={}", s.hub.session);
        let request = Request::get(format!("{}/rootfs.img?project=media", s.files))
            .header(header::COOKIE, cookie)
            .body(Body::empty())
            .unwrap();
        let res = s.send(request);
        let args = s.list(&["metadata", "rootfs.img"]).await;
        assert_eq!(args, json!({"fingerprint": FP, "project": "media"}));
        let (id, args) = s.opening().await;
        assert_eq!(
            args,
            json!({"fingerprint": FP, "project": "media", "part": "rootfs.img"})
        );
        s.opened(id).await;
        s.agent.binary(id, b"<html>").await;
        let res = res.await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let header = |name: &str| res.headers()[name].to_str().unwrap().to_owned();
        assert_eq!(header("content-type"), "application/octet-stream");
        assert_eq!(header("x-content-type-options"), "nosniff");
        assert_eq!(header("cache-control"), "no-store");
        assert!(header("content-security-policy").contains("sandbox"));
        assert_eq!(
            header("content-disposition"),
            "attachment; filename*=UTF-8''rootfs%2Eimg%20%22%C3%A4%2Etar"
        );
        s.agent.binary(id, b"hello").await;
        s.close(id, None).await;
        let body = res.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&body[..], b"<html>hello");
    }

    #[tokio::test]
    async fn a_download_that_breaks_off_is_cut() {
        let mut s = setup().await;
        let (res, id) = s.rootfs().await;
        s.agent.binary(id, b"half").await;
        let res = res.await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        s.close(id, Some("incus_error")).await;
        assert!(res.into_body().collect().await.is_err());

        // Before the first byte there is a proper answer.
        for (agent, status, code) in [
            ("incus_error", 502, "incus_error"),
            ("not_found", 404, "not_found"),
            ("busy", 503, "busy"),
        ] {
            let (res, id) = s.rootfs().await;
            s.close(id, Some(agent)).await;
            let got = error_of(res.await.unwrap()).await;
            assert_eq!(got, (status, code.to_owned()), "{agent}");
        }
        // An agent from before this.
        let res = s.get(&s.files);
        let (id, _) = s.opening().await;
        s.close(id, Some("unknown_kind")).await;
        let got = error_of(res.await.unwrap()).await;
        assert_eq!(got, (409, "agent_too_old".into()));
    }

    #[tokio::test]
    async fn a_download_ends_with_the_session() {
        let mut s = setup().await;
        let (res, id) = s.rootfs().await;
        s.agent.binary(id, b"half").await;
        let res = res.await.unwrap();
        logout(&s.hub, &s.hub.session).await;
        let closed = async { while !matches!(s.agent.msg().await, HubMsg::StreamClose { .. }) {} };
        timeout(Duration::from_secs(2), closed).await.unwrap();
        assert!(res.into_body().collect().await.is_err());
    }

    /// The hub gives up on it, and what it then reads must not end as if it
    /// were all: there is no size to tell.
    #[tokio::test]
    async fn a_client_that_stops_reading_gets_no_short_file() {
        let mut s = setup().await;
        // No look at the database while time jumps.
        s.hub.state.session_check = Duration::from_secs(3600);
        let (res, id) = s.rootfs().await;
        s.agent.binary(id, b"one").await;
        let res = res.await.unwrap();
        // It waits for the client; the next one for room behind it.
        while !matches!(s.agent.msg().await, HubMsg::StreamAck { stream_id, .. } if stream_id == id)
        {
        }
        s.agent.binary(id, b"two").await;
        // For it to arrive.
        tokio::time::sleep(Duration::from_millis(200)).await;
        // Past every wait for the client, without sitting through them.
        tokio::time::pause();
        tokio::time::sleep(Duration::from_secs(300)).await;
        tokio::time::resume();
        let read = res.into_body().collect().await;
        let read = read.map(|body| body.to_bytes());
        assert!(read.is_err(), "it ended well with {read:?}");
    }

    /// Its end would be that of the connection, so a cut would look whole.
    #[tokio::test]
    async fn an_http_1_0_proxy_gets_no_download() {
        let mut s = setup().await;
        let request = Request::get(format!("{}/image", s.files))
            .version(Version::HTTP_10)
            .header(header::AUTHORIZATION, format!("Bearer {}", s.hub.session))
            .body(Body::empty())
            .unwrap();
        let got = error_of(s.send(request).await.unwrap()).await;
        assert_eq!(got, (505, "bad_request".into()));
        s.quiet().await;
    }

    #[tokio::test]
    async fn only_parts_that_are_there() {
        let mut s = setup().await;
        for part in ["rootfs.tar", "..", "IMAGE"] {
            let res = s.get(&format!("{}/{part}", s.files)).await.unwrap();
            assert_eq!(error_of(res).await, (404, "not_found".into()), "{part}");
        }
        s.quiet().await;
        // One of the four, but not of this image.
        let res = s.get(&format!("{}/rootfs", s.files));
        s.list(&["image"]).await;
        let got = error_of(res.await.unwrap()).await;
        assert_eq!(got, (404, "not_found".into()));
        s.quiet().await;
    }

    #[tokio::test]
    async fn a_bad_fingerprint_never_reaches_the_agent() {
        let mut s = setup().await;
        for bad in ["0123456789a", "0123456789ag", "..%2F..%2F..%2Fsecrets"] {
            let files = s.files.replace(FP, bad);
            for uri in [files.clone(), format!("{files}/image")] {
                let res = s.get(&uri).await.unwrap();
                assert_eq!(error_of(res).await, (400, "bad_request".into()), "{uri}");
            }
        }
        s.quiet().await;
    }

    /// A published image is a whole disk, passwords too.
    #[tokio::test]
    async fn a_download_needs_a_fresh_code() {
        let mut s = setup().await;
        s.hub.clock.advance(session::FRESH);
        for uri in [
            s.files.clone(),
            format!("{}/image", s.files),
            // No word about which hosts or parts there are.
            format!("/api/v1/hosts/none/local-images/{FP}/files"),
            format!("{}/nope", s.files),
        ] {
            let res = s.get(&uri).await.unwrap();
            let got = error_of(res).await;
            assert_eq!(got, (403, "reauth_required".into()), "{uri}");
        }
        s.quiet().await;
    }
}

/// Uploading an image, with a hand-rolled agent that keeps to
/// `docs/specs/spec-agent.md`.
mod upload {
    use std::time::Duration;

    use axum::body::{Body, Bytes};
    use axum::http::{Method, Request, Response, StatusCode, header};
    use futures_util::{StreamExt, stream};
    use http_body_util::BodyExt;
    use protocol::{AgentMsg, HubMsg, RpcError};
    use serde_json::{Value, json};
    use server::app::router;
    use server::auth::session;
    use tokio::task::JoinHandle;
    use tokio::time::timeout;
    use tower::ServiceExt;

    use super::FP;
    use super::common::hub::{Hub, TestAgent, logout, res_ok};
    use super::common::incus::{TIMED_OUT, operation, sync};
    use super::common::tls::AgentCert;

    const OPERATION: &str = "/1.0/operations/0a-1b";
    const ALIASES: &str = "/1.0/images/aliases?recursion=1";

    struct Setup {
        hub: Hub,
        agent: TestAgent,
        base: String,
        /// `features.images` of the project `media`.
        own_images: &'static str,
        /// How Incus's operation goes.
        ends: (u16, Value),
        /// The paths that Incus was asked for.
        asked: Vec<String>,
        /// The status of the answer to a `PATCH` of an image.
        patch: u16,
        /// What Incus was told to change.
        patched: Vec<(String, Value)>,
    }

    async fn setup() -> Setup {
        let mut hub = Hub::new().await;
        hub.state.session_check = Duration::from_millis(100);
        let cert = AgentCert::new();
        let host = hub.host("homelab", Some(&cert)).await;
        let agent = hub.agent(&host, &cert).await;
        Setup {
            base: format!("/api/v1/hosts/{host}/local-image-uploads"),
            hub,
            agent,
            own_images: "false",
            ends: made(json!(FP)),
            asked: Vec::new(),
            patch: 200,
            patched: Vec::new(),
        }
    }

    type Answer = JoinHandle<Response<Body>>;

    /// An operation that made the image `fingerprint`.
    fn made(fingerprint: Value) -> (u16, Value) {
        sync(json!({"id": "op1", "status_code": 200, "err": "",
            "metadata": {"fingerprint": fingerprint, "size": "5"}}))
    }

    impl Setup {
        /// `PUT {rest}` in the background.
        fn put(&self, rest: &str, size: Option<u64>, body: Body) -> Answer {
            let mut request = Request::builder()
                .method(Method::PUT)
                .uri(format!("{}/{rest}", self.base))
                .header(
                    header::AUTHORIZATION,
                    format!("Bearer {}", self.hub.session),
                );
            if let Some(size) = size {
                request = request.header(header::CONTENT_LENGTH, size);
            }
            let app = router(self.hub.state.clone());
            let request = request.body(body).unwrap();
            tokio::spawn(async move { app.oneshot(request).await.unwrap() })
        }

        fn hello(&self) -> Answer {
            self.put("site", Some(5), Body::from("hello"))
        }

        async fn answer(&mut self, id: u64, args: &Value) {
            let path = args["path"].as_str().unwrap().to_owned();
            if args["method"] == "PATCH" {
                self.patched.push((path, args["body"].clone()));
                let refused = json!({"type": "error", "error": "refused"});
                let (status, body) = match self.patch {
                    200 => sync(json!({})),
                    status => (status, refused),
                };
                let data = json!({"status": status, "body": body});
                let mut res = res_ok(id, data);
                if self.patch == TIMED_OUT
                    && let AgentMsg::Res {
                        ok, error, data, ..
                    } = &mut res
                {
                    (*ok, *data) = (false, None);
                    *error = Some(RpcError {
                        code: "timeout".into(),
                        message: "Incus did not answer within 30 s".into(),
                    });
                }
                self.agent.send(&res).await;
                return;
            }
            assert_eq!(args["method"], "GET", "{args}");
            let missing = (404, json!({"type": "error", "error": "not found"}));
            let (status, body) = match path.as_str() {
                ALIASES => sync(json!([{"name": "debian/12"}])),
                "/1.0/images/aliases?recursion=1&project=media" => sync(json!([{"name": "films"}])),
                "/1.0/projects/media" => sync(json!({
                    "name": "media",
                    "config": {"features.images": self.own_images},
                })),
                "/1.0/operations/0a-1b/wait?timeout=30" => self.ends.clone(),
                _ => missing,
            };
            self.asked.push(path);
            let data = json!({"status": status, "body": body});
            self.agent.send(&res_ok(id, data)).await;
        }

        /// Answer what the hub asks Incus until it opens a stream.
        async fn opening(&mut self) -> (u32, Value) {
            loop {
                match self.agent.msg().await {
                    HubMsg::Req { id, args, .. } => self.answer(id, &args).await,
                    HubMsg::StreamOpen {
                        stream_id,
                        kind,
                        args,
                    } => {
                        assert_eq!(kind, "image.upload");
                        return (stream_id, args);
                    }
                    // Of the stream before.
                    HubMsg::StreamAck { .. } | HubMsg::StreamClose { .. } => {}
                    other => panic!("expected stream_open, got {other:?}"),
                }
            }
        }

        async fn opened(&mut self) -> u32 {
            let (stream_id, _) = self.opening().await;
            self.agent.send(&AgentMsg::StreamOpened { stream_id }).await;
            stream_id
        }

        async fn close(&mut self, stream_id: u32, error: Option<(&str, &str)>) {
            let error = error.map(|(code, message)| RpcError {
                code: code.into(),
                message: message.into(),
            });
            let code = None;
            let close = AgentMsg::StreamClose {
                stream_id,
                code,
                error,
            };
            self.agent.send(&close).await;
        }

        /// Take `len` bytes of the stream and say so for each piece.
        async fn take(&mut self, stream_id: u32, len: usize) -> Vec<u8> {
            let mut got = Vec::new();
            while got.len() < len {
                let (id, bytes) = self.agent.next_binary().await;
                assert_eq!(id, stream_id);
                let taken = (bytes.len() as u32).to_be_bytes();
                got.extend(bytes);
                self.agent.binary(stream_id, &taken).await;
            }
            got
        }

        /// The line with the operation, and the end of the stream.
        async fn done(&mut self, stream_id: u32) {
            let line = format!("{}\n", json!({"operation": OPERATION}));
            self.agent.binary(stream_id, line.as_bytes()).await;
            self.close(stream_id, None).await;
        }

        /// The request's answer, which is a refusal: its status, code and
        /// message. No stream may be opened.
        async fn refused(&mut self, mut answer: Answer) -> (u16, String, String) {
            let res = loop {
                tokio::select! {
                    res = &mut answer => break res.unwrap(),
                    msg = self.agent.msg() => match msg {
                        HubMsg::Req { id, args, .. } => self.answer(id, &args).await,
                        HubMsg::StreamAck { .. } | HubMsg::StreamClose { .. } => {}
                        other => panic!("unexpected {other:?}"),
                    },
                }
            };
            error_of(res).await
        }

        /// Start the job of an upload of `hello`.
        async fn started(&mut self, answer: Answer) -> String {
            let id = self.opened().await;
            assert_eq!(self.take(id, 5).await, b"hello");
            self.done(id).await;
            accepted(answer).await
        }

        /// Answer what the hub asks Incus until the job has ended.
        async fn finished(&mut self, id: &str) -> Value {
            for _ in 0..500 {
                let (status, job) = self.hub.get(&format!("/api/v1/jobs/{id}")).await;
                assert_eq!(status, StatusCode::OK);
                if job["state"] != "running" {
                    return job;
                }
                let soon = timeout(Duration::from_millis(10), self.agent.msg()).await;
                if let Ok(HubMsg::Req { id, args, .. }) = soon {
                    self.answer(id, &args).await;
                }
            }
            panic!("the job never finished");
        }

        /// The hub has asked for nothing and opened nothing.
        async fn quiet(&mut self) {
            let got = timeout(Duration::from_millis(200), self.agent.msg()).await;
            assert!(got.is_err(), "the agent got {got:?}");
        }
    }

    async fn json_of(res: Response<Body>) -> Value {
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }

    async fn error_of(res: Response<Body>) -> (u16, String, String) {
        let status = res.status().as_u16();
        let error = json_of(res).await["error"].clone();
        let text = |key: &str| error[key].as_str().unwrap().to_owned();
        (status, text("code"), text("message"))
    }

    async fn accepted(answer: Answer) -> String {
        let res = answer.await.unwrap();
        let status = res.status();
        let body = json_of(res).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        body["job_id"].as_str().unwrap().to_owned()
    }

    #[tokio::test]
    async fn an_upload_answers_with_a_job() {
        let mut s = setup().await;
        s.own_images = "true";
        let file = Bytes::from(vec![7; 100_000]);
        let answer = s.put(
            "os%2Fsite?project=media&description=My+%26+site&vm=true&metadata_size=40000",
            Some(100_000),
            Body::from(file.clone()),
        );
        let (id, args) = s.opening().await;
        assert_eq!(
            args,
            json!({"project": "media", "alias": "os/site",
                "vm": true, "size": 100_000, "metadata_size": 40_000})
        );
        // The names are looked at where it lands, before the agent is asked.
        assert_eq!(
            s.asked,
            [
                "/1.0/projects/media",
                "/1.0/images/aliases?recursion=1&project=media"
            ]
        );
        s.agent
            .send(&AgentMsg::StreamOpened { stream_id: id })
            .await;
        assert!(s.take(id, file.len()).await == file);
        // Incus has nothing to work on yet.
        assert!(!answer.is_finished());
        s.ends = operation(103, "");
        s.done(id).await;
        let job = accepted(answer).await;
        let (_, running) = s.hub.get(&format!("/api/v1/jobs/{job}")).await;
        assert_eq!(running["state"], "running", "{running}");
        // Not before the image is there.
        assert!(s.patched.is_empty());
        s.ends = made(json!(FP));
        let job = s.finished(&job).await;
        assert_eq!(job["state"], "success", "{job}");
        assert_eq!(
            s.patched,
            [(
                format!("/1.0/images/{FP}?project=media"),
                json!({"properties": {"description": "My & site"}})
            )]
        );
        assert_eq!(job["kind"], "image.upload", "{job}");
        assert_eq!(job["target"], "os/site", "{job}");
        assert_eq!(job["project"], "media", "{job}");
    }

    #[tokio::test]
    async fn the_least_it_takes() {
        let mut s = setup().await;
        let answer = s.hello();
        let (id, args) = s.opening().await;
        assert_eq!(args, json!({"alias": "site", "vm": false, "size": 5}));
        assert_eq!(s.asked, [ALIASES]);
        s.agent
            .send(&AgentMsg::StreamOpened { stream_id: id })
            .await;
        s.take(id, 5).await;
        s.done(id).await;
        let job = accepted(answer).await;
        let job = s.finished(&job).await;
        assert_eq!(job["state"], "success", "{job}");
        assert_eq!(job.get("project"), None, "{job}");
        // Without a description there is nothing to write.
        assert!(s.patched.is_empty(), "{:?}", s.patched);
    }

    /// The job of an upload of `hello` with a description.
    async fn described(s: &mut Setup) -> Value {
        let answer = s.put("site?description=Mine", Some(5), Body::from("hello"));
        let job = s.started(answer).await;
        s.finished(&job).await
    }

    #[tokio::test]
    async fn the_description_is_written_once_the_image_is_there() {
        let mut s = setup().await;
        let job = described(&mut s).await;
        assert_eq!(job["state"], "success", "{job}");
        let body = json!({"properties": {"description": "Mine"}});
        assert_eq!(s.patched, [(format!("/1.0/images/{FP}"), body)]);
    }

    #[tokio::test]
    async fn a_description_that_is_not_written_is_said() {
        let mut s = setup().await;
        for (status, message) in [
            (
                500,
                "refused (the image was stored without its description)",
            ),
            (
                TIMED_OUT,
                "Incus did not answer within 30 s (the image was stored; its description may \
                 not have been saved)",
            ),
        ] {
            s.patch = status;
            let job = described(&mut s).await;
            assert_eq!(job["state"], "failure", "{job}");
            assert_eq!(job["message"], message, "{job}");
        }
    }

    /// Nothing but hex goes into a path.
    #[tokio::test]
    async fn without_a_fingerprint_nothing_is_written() {
        let mut s = setup().await;
        for fingerprint in [
            json!(null),
            json!("../../projects/x"),
            json!("0123456789a"),
            json!(7),
        ] {
            s.ends = made(fingerprint.clone());
            let job = described(&mut s).await;
            assert_eq!(job["state"], "failure", "{fingerprint}: {job}");
            assert_eq!(
                job["message"],
                "Incus gave no fingerprint (the image was stored without its description)",
                "{fingerprint}"
            );
        }
        assert!(s.patched.is_empty(), "{:?}", s.patched);
    }

    #[tokio::test]
    async fn a_short_body_makes_no_job() {
        let mut s = setup().await;
        let answer = s.put("site", Some(5), Body::from("he"));
        let id = s.opened().await;
        assert_eq!(s.agent.next_binary().await, (id, b"he".to_vec()));
        let closed = HubMsg::StreamClose { stream_id: id };
        assert_eq!(format!("{:?}", s.agent.msg().await), format!("{closed:?}"));
        let (status, _, message) = error_of(answer.await.unwrap()).await;
        assert_eq!(
            (status, message.as_str()),
            (400, "the upload is shorter than it said")
        );
        assert!(s.hub.state.jobs.all().is_empty());
    }

    #[tokio::test]
    async fn what_is_refused_before_anything() {
        let mut s = setup().await;
        let long = "a".repeat(64);
        let text = "a".repeat(1025);
        for (rest, starts) in [
            ("a%20b", "alias:"),
            ("-a", "alias:"),
            ("a%2F..%2Fb", "alias:"),
            ("a%0D%0AX-Incus-public%3A%201", "alias:"),
            (&long, "alias:"),
            ("site?description=a%0D%0Ab", "description:"),
            ("site?description=a%00", "description:"),
            (&format!("site?description={text}"), "description:"),
            ("site?metadata_size=0", "metadata_size:"),
            ("site?metadata_size=5", "metadata_size:"),
            ("site?metadata_size=6", "metadata_size:"),
            ("site?metadata_size=-1", "bad query"),
            ("site?vm=maybe", "bad query"),
            ("site?project=a%2Fb", "project:"),
        ] {
            let answer = s.put(rest, Some(5), Body::from("hello"));
            let (status, code, message) = s.refused(answer).await;
            assert_eq!((status, code.as_str()), (400, "bad_request"), "{rest}");
            assert!(message.starts_with(starts), "{rest}: {message}");
        }
        let answer = s.put("site", Some(0), Body::empty());
        let (status, _, message) = s.refused(answer).await;
        assert_eq!((status, message.as_str()), (400, "the file is empty"));
        let answer = s.put("site", None, Body::from("hello"));
        let (status, code, _) = s.refused(answer).await;
        assert_eq!((status, code.as_str()), (411, "length_required"));
        assert!(s.asked.is_empty(), "{:?}", s.asked);

        // A description may be long and hold anything that can be read.
        let text = "%C3%A9".repeat(1024);
        let answer = s.put(
            &format!("site?description={text}"),
            Some(5),
            Body::from("hello"),
        );
        s.opening().await;
        answer.abort();
    }

    #[tokio::test]
    async fn a_taken_alias() {
        // Where it lands, the name, and the project's own images.
        for (rest, own, lands_in) in [
            ("debian%2F12", "false", "default"),
            ("debian%2F12?project=media", "false", "default"),
            ("films?project=media", "true", "media"),
        ] {
            let mut s = setup().await;
            s.own_images = own;
            let answer = s.put(rest, Some(5), Body::from("hello"));
            let (status, code, message) = s.refused(answer).await;
            assert_eq!((status, code.as_str()), (409, "conflict"), "{message}");
            assert!(
                message.ends_with(&format!("in the project {lands_in}")),
                "{message}"
            );
        }
        let mut s = setup().await;
        let answer = s.put("site?project=gone", Some(5), Body::from("hello"));
        let (status, _, message) = s.refused(answer).await;
        assert_eq!((status, message.as_str()), (404, "no such project"));
    }

    #[tokio::test]
    async fn what_the_agent_refuses() {
        let mut s = setup().await;
        for (code, message, status, want, said) in [
            (
                "no_space",
                "only 3 MiB free",
                400,
                "bad_request",
                "only 3 MiB free",
            ),
            (
                "unknown_kind",
                "unknown stream kind",
                409,
                "agent_too_old",
                "update HaruIncus on this host first",
            ),
            ("busy", "", 503, "busy", ""),
        ] {
            let answer = s.hello();
            let (id, _) = s.opening().await;
            s.close(id, Some((code, message))).await;
            let (got, code, text) = s.refused(answer).await;
            assert_eq!((got, code.as_str()), (status, want));
            if status != 503 {
                assert_eq!(text, said);
            }
        }
    }

    /// The message of the job of an upload whose operation ends so.
    async fn failed(s: &mut Setup, ends: (u16, Value)) -> String {
        s.ends = ends;
        let job = described(s).await;
        assert_eq!(job["state"], "failure", "{job}");
        assert!(s.patched.is_empty(), "{:?}", s.patched);
        job["message"].as_str().unwrap().to_owned()
    }

    /// What Incus 7.0.2 says of a metadata tarball sent as one file doesn't
    /// tell what to do.
    #[tokio::test]
    async fn an_upload_of_metadata_alone_says_what_is_missing() {
        let mut s = setup().await;
        assert_eq!(
            failed(&mut s, operation(400, "Invalid instance type")).await,
            "Invalid instance type: the file has no root file system; \
             an image of two files needs both"
        );
    }

    #[tokio::test]
    async fn how_the_job_fails() {
        let mut s = setup().await;
        // Nothing is left of these.
        for why in [
            "Metadata tarball is missing metadata.yaml",
            "Image with same fingerprint already exists",
        ] {
            assert_eq!(failed(&mut s, operation(400, why)).await, why);
        }
        // Incus makes the image first and names it after.
        let why = "Alias already exists: site";
        assert_eq!(
            failed(&mut s, operation(400, why)).await,
            format!("{why} (the image may exist without its name)")
        );
        let gone = (
            404,
            json!({"type": "error", "error": "Operation not found"}),
        );
        assert_eq!(
            failed(&mut s, gone).await,
            "Operation not found (the image may exist)"
        );
    }

    #[tokio::test]
    async fn a_lost_reply_may_have_left_an_image() {
        let mut s = setup().await;
        const MAY: &str = " (the image may exist)";
        for (code, status, may) in [
            ("incus_unavailable", 502, true),
            ("timeout", 504, true),
            // Incus said no: it kept nothing.
            ("incus_error", 502, false),
        ] {
            let answer = s.hello();
            let id = s.opened().await;
            s.take(id, 5).await;
            s.close(id, Some((code, "gone"))).await;
            let (got, _, message) = s.refused(answer).await;
            assert_eq!(got, status, "{code}: {message}");
            assert_eq!(message.ends_with(MAY), may, "{code}: {message}");
        }
        // Without an operation, too.
        let answer = s.hello();
        let id = s.opened().await;
        s.take(id, 5).await;
        s.close(id, None).await;
        let (status, _, message) = s.refused(answer).await;
        assert!(status == 502 && message.ends_with(MAY), "{message}");
        // Before Incus has all of it, it can't have kept it. The body is one
        // piece, and the hub waits for the agent after 512 KiB of it.
        let answer = s.put("site", Some(1 << 20), Body::from(vec![7; 600 << 10]));
        let id = s.opened().await;
        let mut sent = 0;
        while sent < 512 << 10 {
            sent += s.agent.next_binary().await.1.len();
        }
        s.close(id, Some(("incus_unavailable", "gone"))).await;
        let (status, _, message) = s.refused(answer).await;
        assert!(status == 502 && !message.ends_with(MAY), "{message}");
    }

    #[tokio::test]
    async fn a_link_lost_after_the_last_byte() {
        let mut s = setup().await;
        let answer = s.hello();
        let id = s.opened().await;
        s.take(id, 5).await;
        s.agent.ws.close(None).await.unwrap();
        let res = timeout(Duration::from_secs(5), answer).await;
        let (_, _, message) = error_of(res.unwrap().unwrap()).await;
        assert!(message.ends_with(" (the image may exist)"), "{message}");
    }

    #[tokio::test]
    async fn sign_out_ends_the_upload() {
        let mut s = setup().await;
        // It never comes to its end by itself.
        let first = stream::iter([Ok::<_, std::io::Error>(Bytes::from("part"))]);
        let body = Body::from_stream(first.chain(stream::pending()));
        let answer = s.put("site", Some(1000), body);
        let id = s.opened().await;
        assert_eq!(s.agent.next_binary().await, (id, b"part".to_vec()));
        logout(&s.hub, &s.hub.session).await;
        let closed = async {
            loop {
                if let HubMsg::StreamClose { stream_id } = s.agent.msg().await {
                    return stream_id;
                }
            }
        };
        let closed = timeout(Duration::from_secs(2), closed).await;
        assert_eq!(closed.expect("the stream stays open"), id);
        let (status, code, _) = error_of(answer.await.unwrap()).await;
        assert_eq!((status, code.as_str()), (401, "unauthorized"));
        assert!(s.hub.state.jobs.all().is_empty());
    }

    /// A crafted image looks able to reach the host.
    #[tokio::test]
    async fn it_needs_a_fresh_code() {
        let mut s = setup().await;
        s.hub.clock.advance(session::FRESH);
        for rest in ["site", "a%20b", "debian%2F12"] {
            // Answered without a byte of the body, which never comes.
            let body = Body::from_stream(stream::pending::<Result<Bytes, std::io::Error>>());
            let answer = s.put(rest, Some(5), body);
            let res = timeout(Duration::from_secs(2), answer).await;
            let (status, code, _) = error_of(res.expect("it reads the body").unwrap()).await;
            assert_eq!((status, code.as_str()), (403, "reauth_required"), "{rest}");
        }
        s.quiet().await;
    }
}
