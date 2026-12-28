//! The images a host keeps, against a scripted Incus.

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use server::clock::Clock;
use server::keys::access::{KeyHosts, Level, Permissions, ReadLevel};
use server::keys::store::{self, NewKey};

mod common;

use common::incus::{Call, Env, TIMED_OUT, env, incus, sync};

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
    for (method, path) in [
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
