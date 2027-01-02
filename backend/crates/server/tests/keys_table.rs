mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime};

use axum::body::Body;
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use server::app::{AppState, router};
use server::auth::{create_user, session};
use server::clock::{Clock, TestClock};
use server::keys::access::{Area, HOST_SHELL_SECS, KeyHosts, Level, Permissions, ReadLevel};
use server::keys::store::{self, NewKey};
use tower::ServiceExt;

const T: u64 = 1_700_000_000;
const NOW: i64 = T as i64;
const DAY: i64 = 86_400;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rule {
    Never,
    Public,
    Needs(Area, Level),
    AnyKey,
}

const RULES: &[(&str, Rule)] = &[
    // Public
    ("healthz", Rule::Public),
    ("login", Rule::Public),
    // Never: auth, host management, diagnostics, key management
    ("logout", Rule::Never),
    ("getMe", Rule::Never),
    ("reauth", Rule::Never),
    ("createHost", Rule::Never),
    ("deleteHost", Rule::Never),
    ("diagPage", Rule::Never),
    ("diagHeaders", Rule::Never),
    ("diagEcho", Rule::Never),
    ("listKeys", Rule::Never),
    ("createKey", Rule::Never),
    ("updateKey", Rule::Never),
    ("deleteKey", Rule::Never),
    ("newKeySecret", Rule::Never),
    ("keyActivity", Rule::Never),
    ("listTasks", Rule::Never),
    ("metricsSettings", Rule::Never),
    ("updateMetricsSettings", Rule::Never),
    ("newMetricsToken", Rule::Never),
    // Never: a new system for an instance
    ("rebuildInstance", Rule::Never),
    // Never: storage and networks
    ("getStorage", Rule::Never),
    ("createVolume", Rule::Never),
    ("updateVolume", Rule::Never),
    ("deleteVolume", Rule::Never),
    ("attachVolume", Rule::Never),
    ("detachVolume", Rule::Never),
    ("downloadIso", Rule::Never),
    ("uploadIso", Rule::Never),
    ("createBucket", Rule::Never),
    ("updateBucket", Rule::Never),
    ("deleteBucket", Rule::Never),
    ("listBucketKeys", Rule::Never),
    ("createBucketKey", Rule::Never),
    ("getBucketSecret", Rule::Never),
    ("deleteBucketKey", Rule::Never),
    ("setS3", Rule::Never),
    ("listNetworks", Rule::Never),
    ("createNetwork", Rule::Never),
    ("updateNetwork", Rule::Never),
    ("deleteNetwork", Rule::Never),
    // Never: projects
    ("listProjects", Rule::Never),
    ("createProject", Rule::Never),
    ("updateProject", Rule::Never),
    ("deleteProject", Rule::Never),
    ("moveInstance", Rule::Never),
    ("renameInstance", Rule::Never),
    ("copyInstance", Rule::Never),
    ("migrateInstance", Rule::Never),
    ("moveInstancePool", Rule::Never),
    ("exportInstance", Rule::Never),
    ("importInstance", Rule::Never),
    ("getProjectLimits", Rule::Never),
    ("setProjectLimits", Rule::Never),
    ("setInstanceLimits", Rule::Never),
    // Never: profiles
    ("listProfiles", Rule::Never),
    ("getProfile", Rule::Never),
    ("updateProfileSettings", Rule::Never),
    ("setProfileDevice", Rule::Never),
    ("removeProfileDevice", Rule::Never),
    ("getProfileYaml", Rule::Never),
    ("setProfileYaml", Rule::Never),
    ("createProfile", Rule::Never),
    ("copyProfile", Rule::Never),
    ("renameProfile", Rule::Never),
    ("deleteProfile", Rule::Never),
    // Never: the images a host keeps
    ("listLocalImages", Rule::Never),
    ("updateLocalImage", Rule::Never),
    ("deleteLocalImage", Rule::Never),
    ("listLocalImageFiles", Rule::Never),
    ("downloadLocalImage", Rule::Never),
    ("uploadLocalImage", Rule::Never),
    ("publishImage", Rule::Never),
    // Never: changing an instance
    ("getEditableInstance", Rule::Never),
    ("updateInstanceSettings", Rule::Never),
    ("setInstanceDevice", Rule::Never),
    ("removeInstanceDevice", Rule::Never),
    ("getInstanceYaml", Rule::Never),
    ("setInstanceYaml", Rule::Never),
    // Never: RD Gateway tokens
    ("quick_connect", Rule::Never),
    ("list_tokens", Rule::Never),
    ("create_token", Rule::Never),
    ("delete_token", Rule::Never),
    // AnyKey
    ("currentKey", Rule::AnyKey),
    ("getJob", Rule::AnyKey),
    // Read endpoints (Task 4)
    ("listHosts", Rule::Needs(Area::Hosts, Level::Read)),
    ("getHost", Rule::Needs(Area::Hosts, Level::Read)),
    ("hostMetrics", Rule::Needs(Area::Hosts, Level::Read)),
    ("instanceMetrics", Rule::Needs(Area::Instances, Level::Read)),
    ("listLinuxImages", Rule::Needs(Area::Instances, Level::Read)),
    ("listInstances", Rule::Needs(Area::Instances, Level::Read)),
    ("getInstance", Rule::Needs(Area::Instances, Level::Read)),
    ("listSnapshots", Rule::Needs(Area::Instances, Level::Read)),
    ("listRegistries", Rule::Needs(Area::Instances, Level::Read)),
    ("hostOptions", Rule::Needs(Area::Instances, Level::Read)),
    ("checkUpdate", Rule::Needs(Area::Instances, Level::Read)),
    ("checkPackages", Rule::Needs(Area::Instances, Level::Read)),
    ("getInstanceLog", Rule::Needs(Area::Logs, Level::Read)),
    ("listSnippets", Rule::Needs(Area::Snippets, Level::Read)),
    ("getSnippet", Rule::Needs(Area::Snippets, Level::Read)),
    ("listUpdates", Rule::Needs(Area::Updates, Level::Read)),
    ("checkUpdates", Rule::Needs(Area::Updates, Level::Read)),
    ("getUpdateRun", Rule::Needs(Area::Updates, Level::Read)),
    ("previewHostUpdate", Rule::Needs(Area::Updates, Level::Read)),
    (
        "listHostGenerations",
        Rule::Needs(Area::Updates, Level::Read),
    ),
    ("getHostCleanup", Rule::Needs(Area::Updates, Level::Read)),
    // Write endpoints (Task 5)
    ("instanceAction", Rule::Needs(Area::Instances, Level::Write)),
    ("deleteInstance", Rule::Needs(Area::Delete, Level::Write)),
    ("createSnapshot", Rule::Needs(Area::Instances, Level::Write)),
    ("updateSnapshot", Rule::Needs(Area::Instances, Level::Write)),
    ("renameSnapshot", Rule::Needs(Area::Instances, Level::Write)),
    ("restoreSnapshot", Rule::Needs(Area::Delete, Level::Write)),
    ("deleteSnapshot", Rule::Needs(Area::Delete, Level::Write)),
    ("deleteSnapshots", Rule::Needs(Area::Delete, Level::Write)),
    ("createInstance", Rule::Needs(Area::Instances, Level::Write)),
    ("updateInstance", Rule::Needs(Area::Instances, Level::Write)),
    (
        "rollbackInstance",
        Rule::Needs(Area::Instances, Level::Write),
    ),
    ("createSnippet", Rule::Needs(Area::Snippets, Level::Write)),
    ("updateSnippet", Rule::Needs(Area::Snippets, Level::Write)),
    ("deleteSnippet", Rule::Needs(Area::Snippets, Level::Write)),
    ("startRollout", Rule::Needs(Area::Updates, Level::Write)),
    ("startHostUpdate", Rule::Needs(Area::Updates, Level::Write)),
    (
        "startHostRollback",
        Rule::Needs(Area::Updates, Level::Write),
    ),
    ("startHostCleanup", Rule::Needs(Area::Updates, Level::Write)),
    ("rebootHost", Rule::Needs(Area::Updates, Level::Write)),
    ("shutdownHost", Rule::Needs(Area::Updates, Level::Write)),
    // Sockets (Task 6)
    ("connectEvents", Rule::AnyKey),
    ("instanceShell", Rule::Needs(Area::Shell, Level::Write)),
    ("hostShell", Rule::Needs(Area::HostShell, Level::Write)),
    // Files
    ("listInstanceFiles", Rule::Needs(Area::Shell, Level::Write)),
    ("deleteInstanceFile", Rule::Needs(Area::Shell, Level::Write)),
    (
        "createInstanceFolder",
        Rule::Needs(Area::Shell, Level::Write),
    ),
    ("moveInstanceFile", Rule::Needs(Area::Shell, Level::Write)),
    (
        "downloadInstanceFile",
        Rule::Needs(Area::Shell, Level::Write),
    ),
    ("uploadInstanceFile", Rule::Needs(Area::Shell, Level::Write)),
    ("listHostFiles", Rule::Needs(Area::HostShell, Level::Write)),
    ("deleteHostFile", Rule::Needs(Area::HostShell, Level::Write)),
    (
        "createHostFolder",
        Rule::Needs(Area::HostShell, Level::Write),
    ),
    ("moveHostFile", Rule::Needs(Area::HostShell, Level::Write)),
    (
        "downloadHostFile",
        Rule::Needs(Area::HostShell, Level::Write),
    ),
    ("uploadHostFile", Rule::Needs(Area::HostShell, Level::Write)),
    // System logs (Task 8)
    ("hostLogs", Rule::Needs(Area::SystemLogs, Level::Read)),
];

fn operations() -> BTreeMap<String, (Method, String)> {
    let spec: Value = serde_json::from_str(&server::openapi::spec_json()).unwrap();
    let mut ops = BTreeMap::new();
    for (path, methods) in spec["paths"].as_object().unwrap() {
        for (method_str, op) in methods.as_object().unwrap() {
            let Some(op_id) = op["operationId"].as_str() else {
                continue;
            };
            let method = Method::from_bytes(method_str.to_uppercase().as_bytes()).unwrap();
            let prev = ops.insert(op_id.to_owned(), (method, path.clone()));
            assert!(prev.is_none(), "duplicate operationId in OpenAPI: {op_id}");
        }
    }
    ops
}

fn all_permissions() -> Permissions {
    Permissions {
        hosts: ReadLevel::Read,
        instances: Level::Write,
        settings: ReadLevel::Read,
        logs: ReadLevel::Read,
        system_logs: ReadLevel::Read,
        snippets: Level::Write,
        updates: Level::Write,
        delete: true,
        shell: true,
    }
}

fn without_area(area: Area, level: Level) -> Permissions {
    let mut p = all_permissions();
    let lower = match level {
        Level::Write => Level::Read,
        Level::Read | Level::None => Level::None,
    };
    match area {
        Area::Hosts => p.hosts = ReadLevel::None,
        Area::Instances => p.instances = lower,
        Area::Settings => p.settings = ReadLevel::None,
        Area::Logs => p.logs = ReadLevel::None,
        Area::SystemLogs => p.system_logs = ReadLevel::None,
        Area::Snippets => p.snippets = lower,
        Area::Updates => p.updates = lower,
        Area::Delete => p.delete = false,
        Area::Shell => p.shell = false,
        Area::HostShell => {}
    }
    p
}

fn only_area(area: Area, level: Level) -> (Permissions, Option<i64>) {
    let mut p = Permissions::default();
    let mut host_shell_until = None;
    match area {
        Area::Hosts => p.hosts = ReadLevel::Read,
        Area::Instances => p.instances = level,
        Area::Settings => p.settings = ReadLevel::Read,
        Area::Logs => p.logs = ReadLevel::Read,
        Area::SystemLogs => p.system_logs = ReadLevel::Read,
        Area::Snippets => p.snippets = level,
        Area::Updates => p.updates = level,
        Area::Delete => p.delete = true,
        Area::Shell => p.shell = true,
        Area::HostShell => host_shell_until = Some(NOW + HOST_SHELL_SECS),
    }
    (p, host_shell_until)
}

fn is_host_scoped(op_id: &str, path: &str) -> bool {
    path.contains("{host}") || op_id == "getHost"
}

fn materialize(op_id: &str, path: &str, host: &str) -> (String, Option<Value>) {
    let mut uri = path
        .replace("{host}", host)
        .replace("{name}", "web")
        .replace("{snap}", "snap-1")
        .replace("{profile}", "default")
        .replace("{fingerprint}", "0123456789ab")
        .replace("{alias}", "site");
    if uri.contains("{id}") {
        let id = match op_id {
            "getHost" | "deleteHost" => host,
            "getUpdateRun" | "getJob" => "run-1",
            _ => "1",
        };
        uri = uri.replace("{id}", id);
    }
    if op_id == "hostMetrics" {
        uri.push_str("?range=live");
    }
    let body = match op_id {
        "previewHostUpdate" | "startHostUpdate" | "startRollout" => Some(json!({"scope": "all"})),
        "checkUpdates" => Some(json!({})),
        "startHostCleanup" => Some(json!({"generations": []})),
        "instanceAction" => Some(json!({"action": "start", "force": false})),
        "createInstance" => Some(json!({
            "kind": "image",
            "name": "web",
            "type": "container",
            "alias": "debian/12",
            "profile": "default",
        })),
        "updateSnapshot" => Some(json!({"expires_at": null})),
        "renameSnapshot" => Some(json!({"name": "snap-2"})),
        "deleteSnapshots" => Some(json!({"names": ["snap-1"]})),
        _ => None,
    };
    (uri, body)
}

struct TableHub {
    state: AppState,
    session: String,
    key_seq: usize,
}

impl TableHub {
    async fn new() -> Self {
        let mut config = common::test_config();
        config.diag = true;
        let clock = TestClock::new(SystemTime::UNIX_EPOCH + Duration::from_secs(T));
        let state = common::state_with(config, Arc::new(clock.clone())).await;
        create_user(
            &state.db,
            "alice",
            "correct horse battery",
            "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ",
        )
        .await
        .unwrap();
        let session = session::create(&state.db, 1, clock.now()).await.unwrap();
        for (id, name) in [("host-a", "phone-1"), ("host-b", "phone-2")] {
            sqlx::query("INSERT INTO hosts (id, name, created_at) VALUES (?, ?, ?)")
                .bind(id)
                .bind(name)
                .bind(NOW)
                .execute(&state.db)
                .await
                .unwrap();
        }
        Self {
            state,
            session,
            key_seq: 0,
        }
    }

    async fn make_key(
        &mut self,
        hosts: KeyHosts,
        permissions: Permissions,
        host_shell_until: Option<i64>,
        enabled: bool,
        expires_at: i64,
    ) -> String {
        self.make_key_with_id(hosts, permissions, host_shell_until, enabled, expires_at)
            .await
            .1
    }

    async fn make_key_with_id(
        &mut self,
        hosts: KeyHosts,
        permissions: Permissions,
        host_shell_until: Option<i64>,
        enabled: bool,
        expires_at: i64,
    ) -> (i64, String) {
        self.key_seq += 1;
        let (id, token) = store::create(
            &self.state.db,
            &NewKey {
                name: format!("k-{}", self.key_seq),
                hosts,
                permissions,
                host_shell_until,
                expires_at,
            },
            NOW,
        )
        .await
        .unwrap();
        if !enabled {
            sqlx::query("UPDATE api_keys SET enabled = 0 WHERE id = ?")
                .bind(id)
                .execute(&self.state.db)
                .await
                .unwrap();
        }
        (id, token)
    }

    async fn delete_key(&self, id: i64) {
        sqlx::query("DELETE FROM api_keys WHERE id = ?")
            .bind(id)
            .execute(&self.state.db)
            .await
            .unwrap();
    }

    async fn send(
        &self,
        bearer: &str,
        method: Method,
        uri: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut builder = Request::builder()
            .method(method.clone())
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {bearer}"));
        let body = match body {
            Some(v) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(v.to_string())
            }
            None if matches!(method, Method::POST | Method::PUT | Method::PATCH) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from("{}")
            }
            None => Body::empty(),
        };
        let peer = SocketAddr::new("198.51.100.7".parse().unwrap(), 40000);
        let res = router(self.state.clone())
            .layer(MockConnectInfo(peer))
            .oneshot(builder.body(body).unwrap())
            .await
            .unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, val)
    }
}

#[test]
fn every_operation_is_decided() {
    let spec_ops: BTreeSet<String> = operations().into_keys().collect();
    let mut table_ops = BTreeSet::new();
    for (op_id, _) in RULES {
        assert!(
            table_ops.insert((*op_id).to_owned()),
            "duplicate operation in RULES: {op_id}"
        );
    }
    let missing: Vec<_> = spec_ops.difference(&table_ops).collect();
    let extra: Vec<_> = table_ops.difference(&spec_ops).collect();
    assert!(
        missing.is_empty() && extra.is_empty(),
        "RULES mismatch with openapi.json: missing={missing:?}, extra={extra:?}"
    );
}

#[tokio::test]
async fn never_is_forbidden_for_keys() {
    let mut hub = TableHub::new().await;
    let ops = operations();
    let live = hub
        .make_key(
            KeyHosts::All,
            all_permissions(),
            Some(NOW + HOST_SHELL_SECS),
            true,
            NOW + 30 * DAY,
        )
        .await;
    let disabled = hub
        .make_key(
            KeyHosts::All,
            all_permissions(),
            Some(NOW + HOST_SHELL_SECS),
            false,
            NOW + 30 * DAY,
        )
        .await;

    for (op_id, rule) in RULES {
        if !matches!(rule, Rule::Never) {
            continue;
        }
        let (method, path) = &ops[*op_id];
        let (uri, body) = materialize(op_id, path, "host-a");

        let (status, res) = hub.send(&live, method.clone(), &uri, body.clone()).await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "{op_id} ({method} {uri}) with live key: {res}"
        );
        assert_eq!(res["error"]["code"], "key_forbidden", "{op_id}: {res}");

        let (status, res) = hub.send(&disabled, method.clone(), &uri, body).await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "{op_id} ({method} {uri}) with disabled key: {res}"
        );
        assert_eq!(res["error"]["code"], "unauthorized", "{op_id}: {res}");
    }
}

#[tokio::test]
async fn needs_table_enforced() {
    let mut hub = TableHub::new().await;
    let ops = operations();

    let disabled = hub
        .make_key(
            KeyHosts::All,
            all_permissions(),
            Some(NOW + HOST_SHELL_SECS),
            false,
            NOW + 30 * DAY,
        )
        .await;
    let expired = hub
        .make_key(
            KeyHosts::All,
            all_permissions(),
            Some(NOW + HOST_SHELL_SECS),
            true,
            NOW,
        )
        .await;
    let only_host_a = hub
        .make_key(
            KeyHosts::Only(BTreeSet::from(["host-a".to_owned()])),
            all_permissions(),
            Some(NOW + HOST_SHELL_SECS),
            true,
            NOW + 30 * DAY,
        )
        .await;

    for (op_id, rule) in RULES {
        let Rule::Needs(area, level) = *rule else {
            continue;
        };
        let (method, path) = &ops[*op_id];
        let (uri_a, body) = materialize(op_id, path, "host-a");

        // 1. without_the_area -> 403 key_forbidden
        let hs = if area == Area::HostShell {
            None
        } else {
            Some(NOW + HOST_SHELL_SECS)
        };
        let (without_id, without_tok) = hub
            .make_key_with_id(
                KeyHosts::All,
                without_area(area, level),
                hs,
                true,
                NOW + 30 * DAY,
            )
            .await;
        let (status, res) = hub
            .send(&without_tok, method.clone(), &uri_a, body.clone())
            .await;
        hub.delete_key(without_id).await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "without_the_area {op_id}: {res}"
        );
        assert_eq!(
            res["error"]["code"], "key_forbidden",
            "without_the_area {op_id}: {res}"
        );

        // 2. on_another_host -> 404 with exact same body as unknown host
        if is_host_scoped(op_id, path) {
            let (uri_b, body_b) = materialize(op_id, path, "host-b");
            let (status, res) = hub.send(&only_host_a, method.clone(), &uri_b, body_b).await;
            let (u_status, u_res) = if matches!(*op_id, "instanceShell" | "hostShell") {
                hub.send(
                    &hub.session,
                    Method::GET,
                    "/api/v1/hosts/no-such-host",
                    None,
                )
                .await
            } else {
                let (uri_unknown, body_u) = materialize(op_id, path, "no-such-host");
                hub.send(&hub.session, method.clone(), &uri_unknown, body_u)
                    .await
            };
            assert_eq!(
                status,
                StatusCode::NOT_FOUND,
                "on_another_host {op_id}: {res}"
            );
            assert_eq!(u_status, StatusCode::NOT_FOUND, "unknown host {op_id}");
            assert_eq!(res, u_res, "on_another_host body mismatch for {op_id}");
        }

        // 3. off_or_expired -> 401 unauthorized
        for (label, tok) in [("off", &disabled), ("expired", &expired)] {
            let (status, res) = hub.send(tok, method.clone(), &uri_a, body.clone()).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{label} {op_id}: {res}");
            assert_eq!(
                res["error"]["code"], "unauthorized",
                "{label} {op_id}: {res}"
            );
        }

        // 4. with_exactly_the_area -> neither 401 nor 403
        let (perms, hs) = only_area(area, level);
        let (exact_id, exact_tok) = hub
            .make_key_with_id(KeyHosts::All, perms, hs, true, NOW + 30 * DAY)
            .await;
        let (status, res) = hub.send(&exact_tok, method.clone(), &uri_a, body).await;
        hub.delete_key(exact_id).await;
        // What it is told then: nothing in the way but that the host is
        // offline, or what this one lacks.
        let code = res["error"]["code"].as_str().unwrap_or_default();
        let as_meant = match *op_id {
            "checkPackages" | "createSnippet" | "updateSnippet" | "hostLogs" | "hostShell"
            | "instanceShell" => (status, code) == (StatusCode::BAD_REQUEST, "bad_request"),
            "getSnippet" | "deleteSnippet" | "getUpdateRun" => {
                (status, code) == (StatusCode::NOT_FOUND, "not_found")
            }
            "startRollout" => (status, code) == (StatusCode::CONFLICT, "conflict"),
            _ => status.is_success() || (status, code) == (StatusCode::CONFLICT, "host_offline"),
        };
        assert!(as_meant, "with_exactly_the_area {op_id}: {status} {res}");
    }
}

/// One request with these headers and a JSON body where there may be one.
async fn status_with(
    hub: &TableHub,
    method: &Method,
    uri: &str,
    headers: &[(&str, String)],
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method.clone()).uri(uri);
    for (name, value) in headers {
        req = req.header(*name, value);
    }
    let body = match body {
        Some(body) => {
            req = req.header(header::CONTENT_TYPE, "application/json");
            Body::from(body.to_string())
        }
        None => Body::empty(),
    };
    // Every one from an address of its own, so no limit hides an answer.
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let peer = Ipv4Addr::from(0x0a00_0000 + NEXT.fetch_add(1, Ordering::Relaxed));
    let peer = SocketAddr::new(peer.into(), 40000);
    let res = router(hub.state.clone())
        .layer(MockConnectInfo(peer))
        .oneshot(req.body(body).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

/// What needs no sign-in. Anything else that turns up here has to be meant.
const OPEN: [&str; 2] = ["healthz", "login"];

/// Every operation there is, with each way of not being signed in.
#[tokio::test]
async fn nobody_gets_in_without_credentials() {
    let hub = TableHub::new().await;
    let public: Vec<&str> = (RULES.iter())
        .filter(|(_, rule)| matches!(rule, Rule::Public))
        .map(|(op_id, _)| *op_id)
        .collect();
    assert_eq!(public, OPEN);

    // One that has been signed out, and one that is too old.
    let now = hub.state.clock.now();
    let gone = session::create(&hub.state.db, 1, now).await.unwrap();
    let id = (session::lookup(&hub.state.db, &gone, now).await.unwrap()).unwrap();
    session::delete(&hub.state.db, id.id).await.unwrap();
    let old = session::create(&hub.state.db, 1, now).await.unwrap();
    sqlx::query("UPDATE sessions SET created_at = 0, last_seen = 0 WHERE token_hash = ?")
        .bind(session::token_hash(&old))
        .execute(&hub.state.db)
        .await
        .unwrap();
    let origin = hub
        .state
        .config
        .public_origin
        .origin()
        .ascii_serialization();
    let bearer = |token: &str| vec![("authorization", format!("Bearer {token}"))];
    let cookie = |token: &str| {
        vec![
            ("cookie", format!("__Host-session={token}")),
            ("origin", origin.clone()),
            ("x-incus-ui", "1".to_owned()),
        ]
    };
    let hash = session::token_hash(&hub.session);
    let ways = [
        ("nothing", vec![]),
        ("no token", bearer("")),
        ("a wrong token", bearer(&"0".repeat(64))),
        ("the hash of a good one", bearer(&hash)),
        ("a signed-out session", bearer(&gone)),
        ("an old session", bearer(&old)),
        (
            "a wrong key",
            bearer(&format!("{}{}", store::TOKEN_PREFIX, "a".repeat(43))),
        ),
        ("a wrong cookie", cookie(&"0".repeat(64))),
        ("a signed-out cookie", cookie(&gone)),
        ("an old cookie", cookie(&old)),
        (
            "another scheme",
            vec![("authorization", format!("Basic {}", hub.session))],
        ),
        (
            "a header of a proxy",
            vec![
                ("x-forwarded-user", "alice".to_owned()),
                ("x-forwarded-for", "127.0.0.1".to_owned()),
            ],
        ),
    ];
    for (op_id, (method, path)) in operations() {
        if OPEN.contains(&op_id.as_str()) {
            continue;
        }
        for (what, headers) in &ways {
            let (uri, body) = materialize(&op_id, &path, "host-a");
            let (status, reply) = status_with(&hub, &method, &uri, headers, body).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{op_id}, {what}: {reply}");
            assert_eq!(
                reply["error"]["code"], "unauthorized",
                "{op_id}, {what}: {reply}"
            );
        }
    }
    // The ways themselves are sound: with a good token each opens.
    let me = "/api/v1/auth/me";
    for headers in [bearer(&hub.session), cookie(&hub.session)] {
        let (status, reply) = status_with(&hub, &Method::GET, me, &headers, None).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
    }
}

/// The table and the test above go by the OpenAPI document, so a route that
/// it lacks would be in neither.
#[test]
fn every_route_is_in_the_document() {
    fn sources(dir: &Path, all: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                sources(&path, all);
            } else if path.extension().is_some_and(|e| e == "rs") {
                all.push(path);
            }
        }
    }
    let documented: BTreeSet<String> = operations().into_values().map(|(_, path)| path).collect();
    // The agents' own port has the certificate for it; the metrics have a
    // token of their own, and the gateway its own too. Each has its tests.
    let others = [
        "/agent",
        "/enroll",
        "/metrics",
        "/remoteDesktopGateway",
        "/remoteDesktopGateway/",
    ];
    let mut files = Vec::new();
    sources(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut files,
    );
    let mut found = 0;
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        // Tests of the modules have routes of their own.
        let text = text.split("#[cfg(test)]").next().unwrap();
        for (at, _) in text.match_indices(".route(") {
            let rest = text[at + ".route(".len()..].trim_start();
            let Some(path) = rest.strip_prefix('"').and_then(|r| r.split('"').next()) else {
                continue;
            };
            found += 1;
            assert!(
                documented.contains(path) || others.contains(&path),
                "{}: {path} is not in the OpenAPI document",
                file.display()
            );
        }
        // Those that come from a variable: its text is a route or its start.
        for (at, _) in text.match_indices("\"/api/v1/") {
            let path = text[at + 1..].split('"').next().unwrap();
            assert!(
                documented.iter().any(|known| known.starts_with(path)),
                "{}: {path} is not in the OpenAPI document",
                file.display()
            );
        }
    }
    assert!(found > 40, "only {found} routes seen");
}
