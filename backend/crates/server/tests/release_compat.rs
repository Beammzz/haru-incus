//! What a new release meets on hosts that run an older one: its database, and
//! its agents. A hub that can't open the one is a web app that is gone, and one
//! that can't talk to the other can't update that host any more.
//!
//! The data here is what releases wrote and sent. It is frozen: add to it, never
//! change it to make a test pass.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use protocol::AgentMsg;
use serde_json::{Value, json};
use server::app::{AppState, router};
use server::auth::{create_user, password, session};
use server::db;
use server::hosts::status::HostStatus;
use server::updates::UpdateScope;
use sqlx::SqlitePool;
use sqlx::migrate::Migrator;
use sqlx::sqlite::SqliteConnectOptions;
use tower::ServiceExt;

mod common;
use common::hub::Hub;
use common::tls::AgentCert;
use common::updates::setup_hub;

static MIGRATIONS: Migrator = sqlx::migrate!("./migrations");

/// The migrations that were released, by the first half of their checksum.
const RELEASED: &[(i64, &str)] = &[
    (1, "fd39b7d148c0ae0e0701c0d0f9fadc046c6c678ab56522da"),
    (2, "dffa22b83a08bd2d24e52f15005607edb4ad42d759f95320"),
    (3, "8a8abeb99561406ad641106c6a4cc7757eb9d798fc3525b8"),
    (4, "c4a975269b3da6915a46b03d4f428198838dca2186d1be06"),
    (5, "932ed6018422b2cafa27a21d7419ec3b5e6c6fdf6dcb5ea0"),
    (6, "6df2b72a8d575c3f4d63884233c6350f8b9cf62ceba76c24"),
    (7, "5f43feb40abd10d140871a3c7c8982491fc4fffa643127b3"),
    (8, "8b12739237374f30577e6ffc939b19b8c5116f3d63810be1"),
    (9, "1fb57161936c6523383225ab7d3d1e347804e4fff56d3cd4"),
    (10, "8e0a5818dc4fc6a575cc7576f16947778cf09d8bd9e44157"),
];

/// A hub refuses to start on a database that has a migration with another
/// checksum, so a released file may not change by a byte, comments included.
/// Put what is missing in a new file, and a line for it here.
#[test]
fn released_migrations_never_change() {
    let now: Vec<(i64, String)> = MIGRATIONS
        .iter()
        .map(|m| {
            let hex: String = m.checksum.iter().map(|b| format!("{b:02x}")).collect();
            (m.version, hex[..48].to_owned())
        })
        .collect();
    let released: Vec<(i64, String)> = RELEASED
        .iter()
        .map(|(version, sum)| (*version, (*sum).to_owned()))
        .collect();
    assert_eq!(now, released);
}

/// What a hub in use has in its tables, by the migration that made them.
const IN_USE: &[(i64, &str)] = &[
    (
        1,
        "INSERT INTO hosts (id, name, agent_fingerprint, created_at, last_hello)
             VALUES ('h1', 'homelab', 'f00d', 1700000000, 1700000100);
         INSERT INTO hosts (id, name, created_at) VALUES ('h2', 'phone-1', 1700000000);
         INSERT INTO enroll_tokens (host_id, secret_hash, expires_at) VALUES ('h2', 'x', 1);
         INSERT INTO registries (name, url) VALUES ('own', 'https://registry.example.com');",
    ),
    (
        3,
        "INSERT INTO cloud_init_snippets (name, text, updated_at) VALUES ('s', '#', 1);",
    ),
    (
        4,
        "INSERT INTO update_rollouts (id, scope, state, host_ids, current_index, started_at,
             finished_at) VALUES ('ro', 'all', 'succeeded', '[\"h1\"]', 0, 1700000000, 1700000060);
         INSERT INTO host_update_runs (id, host_id, rollout_id, kind, scope, state,
             previous_system, target_system, started_at, finished_at, log, log_offset)
             VALUES ('run-old', 'h1', 'ro', 'update', 'all', 'succeeded', '/nix/store/a',
             '/nix/store/b', 1700000000, 1700000060, 'done', 4);
         INSERT INTO host_update_runs (id, host_id, kind, scope, state, started_at, log, log_offset)
             VALUES ('run-now', 'h1', 'update', 'incus_ui', 'running', 1700000200, 'so far', 6);",
    ),
    (
        5,
        "INSERT INTO api_keys (name, token_hash, permissions, created_at, expires_at)
             VALUES ('ci', 'y', '{\"instances\":\"read\"}', 1700000000, 1900000000);
         INSERT INTO api_key_hosts SELECT id, 'h1' FROM api_keys;
         INSERT INTO api_key_activity (key_id, first_at, last_at, count, method, path, status)
             SELECT id, 1, 2, 3, 'GET', '/api/v1/hosts', 200 FROM api_keys;",
    ),
    (
        6,
        "INSERT INTO jobs (id, kind, host_id, host_name, target, state, started_at, finished_at)
             VALUES ('j', 'instance.start', 'h1', 'homelab', 'web', 'success', 1, 2);",
    ),
    (
        7,
        "INSERT INTO host_samples (host_id, at, cpu, memory, net_rx, net_tx)
             VALUES ('h1', 1700000000, 1.5, 2.5, 3.5, 4.5);
         INSERT INTO host_samples_5m (host_id, at, cpu, cpu_n, memory_n, net_n)
             VALUES ('h1', 1700000000, 1.5, 5, 0, 0);
         UPDATE metrics_settings SET keep_days = 90, export = 1, token_hash = 'z';",
    ),
    (
        10,
        "INSERT INTO rdp_tokens (host_id, instance, label, target_uuid, token_hash, created_at)
             VALUES ('h1', 'win', 'Laptop', 'u', 't', 1700000000);",
    ),
];

const PASSWORD: &str = "correct horse battery";

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("incus-ui-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A database as the release with the migrations up to `version` left it, with
/// a session of its user.
async fn left_by(version: i64, dir: &Path) -> String {
    let options = SqliteConnectOptions::new()
        .filename(dir.join("incus-ui.db"))
        .create_if_missing(true)
        .foreign_keys(true);
    let pool = SqlitePool::connect_with(options).await.unwrap();
    let known = MIGRATIONS.iter().filter(|m| m.version <= version).cloned();
    Migrator::with_migrations(known.collect())
        .run(&pool)
        .await
        .unwrap();
    let secret = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
    create_user(&pool, "alice", PASSWORD, secret).await.unwrap();
    let now = std::time::SystemTime::now();
    let token = session::create(&pool, 1, now).await.unwrap();
    for (since, rows) in IN_USE {
        if *since <= version {
            sqlx::raw_sql(*rows).execute(&pool).await.unwrap();
        }
    }
    pool.close().await;
    token
}

async fn get_from(state: &AppState, path: &str, token: &str) -> (StatusCode, Value) {
    let req = Request::get(path).header(header::AUTHORIZATION, format!("Bearer {token}"));
    let res = router(state.clone())
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap())
}

/// From every release's database, with something in every table: the new hub
/// starts, whoever was signed in still is, and can see the updates.
#[tokio::test]
async fn the_database_of_every_release_opens_and_shows_its_updates() {
    for (version, _) in RELEASED {
        let dir = temp_dir(&format!("upgrade-{version}"));
        let token = left_by(*version, &dir).await;
        let db = db::open(&dir)
            .await
            .unwrap_or_else(|e| panic!("from {version}: {e:#}"));
        let clock = Arc::new(server::clock::SystemClock);
        let state = AppState::new(common::test_config(), clock, db.clone(), common::identity());

        let hash: String = sqlx::query_scalar("SELECT password_hash FROM users")
            .fetch_one(&db)
            .await
            .unwrap();
        assert!(password::verify(PASSWORD, &hash), "from {version}");
        let get = async |path: &str| {
            let (status, body) = get_from(&state, path, &token).await;
            assert_eq!(status, StatusCode::OK, "from {version}: {path}: {body}");
            body
        };
        let updates = get("/api/v1/updates").await;
        let hosts = updates["hosts"].as_array().unwrap();
        assert_eq!(hosts.len(), 2, "from {version}: {updates}");
        if *version >= 4 {
            let homelab = hosts.iter().find(|h| h["host_id"] == "h1").unwrap();
            assert_eq!(homelab["active_run"]["id"], "run-now", "from {version}");
            assert_eq!(updates["last_rollout"]["id"], "ro", "from {version}");
            let run = get("/api/v1/updates/runs/run-now").await;
            assert_eq!(run["log"], "so far", "from {version}: {run}");
        }
        // What else the app reads before it shows a page.
        for path in ["/api/v1/auth/me", "/api/v1/hosts", "/api/v1/tasks"] {
            get(path).await;
        }
        let pinned: String =
            sqlx::query_scalar("SELECT agent_fingerprint FROM hosts WHERE id = 'h1'")
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!(pinned, "f00d", "from {version}");
        db.close().await;
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

/// Sends `text` as an agent would, to the byte.
async fn say(agent: &mut common::hub::TestAgent, text: String) {
    // It must be a message of the protocol as it is now.
    let msg: AgentMsg = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}: {text}"));
    agent.send(&msg).await;
}

/// What the agent of 1.5.0 is asked, and what it answers.
async fn released_agent(agent: &mut common::hub::TestAgent, asked: &str, answer: &str) -> Value {
    let (id, op, args) = loop {
        let (id, op, args) = agent.req().await;
        // The hub reads other things too, in an order of its own.
        if op == asked {
            break (id, op, args);
        }
        let refusal = json!({"type": "res", "id": id, "ok": false,
            "error": {"code": "incus_unavailable", "message": "no"}});
        say(agent, refusal.to_string()).await;
    };
    assert_eq!(op, asked);
    say(
        agent,
        format!(r#"{{"type":"res","id":{id},"ok":true,"data":{answer}}}"#),
    )
    .await;
    args
}

async fn hello_of(hub: &Hub, system: &str) -> (common::hub::TestAgent, String) {
    let cert = AgentCert::new();
    let host_id = match hub.status("id-homelab") {
        None => hub.host("homelab", Some(&cert)).await,
        Some(_) => "id-homelab".to_owned(),
    };
    let mut agent = hub.raw_agent(&cert).await;
    say(
        &mut agent,
        format!(
            r#"{{"type":"hello","agent_version":"1.5.0","protocol_version":3,
            "hostname":"homelab","arch":"x86_64","os":"NixOS 26.05","kernel":"6.12.0",
            "incus_version":"6.20","system":"{system}","booted_kernel":"/nix/store/k",
            "current_kernel":"/nix/store/k","update_enabled":true,"allow_reboot":true,
            "reboot_note":null,"is_hub_host":true,"projects":true}}"#
        ),
    )
    .await;
    hub.wait_status(&host_id, HostStatus::Online).await;
    (agent, host_id)
}

/// A hub of this release updates a host that still has the agent of 1.5.0:
/// that is how the host gets to this release.
#[tokio::test]
async fn a_host_with_a_released_agent_can_be_updated() {
    let hub = setup_hub(Duration::from_secs(5)).await;
    let (mut agent, host_id) = hello_of(&hub, "/nix/store/old").await;

    hub.state
        .updates
        .trigger_check(Some(host_id.clone()))
        .await
        .unwrap();
    let check = r#"{"configured":true,"flake":"/etc/nixos","target":"homelab",
        "incus_ui_input":"incus-ui","current_system":"/nix/store/old",
        "booted_kernel":"/nix/store/k","current_kernel":"/nix/store/k","reboot_needed":false,
        "allow_reboot":true,"reboot_note":null,"inputs":[{"name":"incus-ui",
        "current_rev":"aaaa","current_date":1700000000,"latest_rev":"bbbb",
        "latest_date":1700003600,"update_available":true}],"incus_ui_update":true,
        "any_update":true,"checked_at":1700003600}"#;
    let args = released_agent(&mut agent, "host.update.check", check).await;
    assert_eq!(args, json!({}));
    let found = async {
        loop {
            let overview = hub.state.updates.summary().await.unwrap();
            if overview.hosts[0].incus_ui_update {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), found)
        .await
        .expect("the check wasn't taken");

    let (updates, id) = (hub.state.updates.clone(), host_id.clone());
    let started = tokio::spawn(async move {
        updates
            .start_update(&id, UpdateScope::IncusUi, None, false)
            .await
    });
    let args = released_agent(&mut agent, "host.update.start", r#"{"run_id":"-"}"#).await;
    let run_id = started.await.unwrap().unwrap();
    assert_eq!(args, json!({"run_id": run_id, "scope": "incus_ui"}));

    let status = format!(
        r#"{{"run":{{"run_id":"{run_id}","kind":"update","scope":"incus_ui",
        "state":"succeeded","started_at":1700000000,"finished_at":1700000020,
        "previous_system":"/nix/store/old","target_system":"/nix/store/new","exit_code":0,
        "error":null}},"log_chunk":"done\n","next_offset":5,"truncated":false,
        "current_system":"/nix/store/new","booted_kernel":"/nix/store/k",
        "current_kernel":"/nix/store/k"}}"#
    );
    let args = released_agent(&mut agent, "host.update.status", &status).await;
    assert_eq!(args["run_id"], *run_id, "{args}");
    assert_eq!(args["log_offset"], 0, "{args}");
    let known = ["run_id", "log_offset", "max_bytes"];
    for name in args.as_object().unwrap().keys() {
        assert!(known.contains(&name.as_str()), "{args}");
    }

    let ended = async {
        loop {
            let path = format!("/api/v1/updates/runs/{run_id}");
            let (_, run) = hub.get(&path).await;
            if run["state"] == "succeeded" {
                return run;
            }
            assert_ne!(run["state"], "failed", "{run}");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let run = tokio::time::timeout(Duration::from_secs(5), ended)
        .await
        .expect("the run doesn't end");
    assert_eq!(run["log"], "done\n");
}
