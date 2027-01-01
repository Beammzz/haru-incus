//! Usage over time, of now, and its export for Prometheus.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use protocol::AgentMsg;
use serde_json::{Value, json};
use server::app::router;
use server::clock::Clock;
use server::hosts::status::HostStatus;
use server::keys::access::{KeyHosts, Level, Permissions, ReadLevel};
use server::keys::store::{self, NewKey};
use server::metrics;
use tower::ServiceExt;

mod common;

use common::hub::{Hub, T, wait_until};
use common::incus::{LINK_LOST, env, fixture, sync, wait_until_async};
use common::tls::AgentCert;

const SETTINGS: &str = "/api/v1/settings/metrics";
const TOKEN: &str = "/api/v1/settings/metrics/token";
const DAY: u64 = 86_400;

/// `T` is the start of an hour, but not of a day.
const _: () = assert!(T.is_multiple_of(3600));

impl Push {
    fn json(&self) -> Value {
        json!({
            "cpu_used": self.cpu, "mem_used": self.mem, "mem_total": 100,
            "disk_used": 30, "disk_total": 60, "net_rx": self.rx, "net_tx": self.tx,
        })
    }
}

#[derive(Clone, Copy)]
struct Push {
    cpu: f64,
    mem: u64,
    rx: u64,
    tx: u64,
}

/// `n` pushes for `host`, 15 s apart, the first one after 15 s.
fn push(hub: &Hub, host: &str, n: u64, f: impl Fn(u64) -> Push) {
    for i in 0..n {
        hub.clock.advance(Duration::from_secs(15));
        let data = f(i).json();
        hub.state.metrics.host_stats(host, &data, hub.clock.now());
    }
}

fn steady(cpu: f64) -> impl Fn(u64) -> Push {
    move |i| Push {
        cpu,
        mem: 40,
        rx: i * 15_000,
        tx: i * 1500,
    }
}

async fn history(hub: &Hub, range: &str) -> Value {
    let (status, body) = hub
        .get(&format!("/api/v1/metrics/hosts?range={range}"))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

fn list(history: &Value, host: usize, key: &str) -> Vec<Option<f64>> {
    let list = history["hosts"][host][key].as_array().unwrap();
    list.iter().map(Value::as_f64).collect()
}

async fn flush(hub: &Hub) {
    hub.state.metrics.flush(&hub.state.db).await.unwrap();
}

async fn count(hub: &Hub, table: &'static str) -> i64 {
    let sql = match table {
        "host_samples" => "SELECT COUNT(*) FROM host_samples",
        _ => "SELECT COUNT(*) FROM host_samples_5m",
    };
    sqlx::query_scalar(sql)
        .fetch_one(&hub.state.db)
        .await
        .unwrap()
}

#[tokio::test]
async fn every_range_has_its_steps() {
    let hub = Hub::new().await;
    hub.host("a", None).await;
    sqlx::query("UPDATE metrics_settings SET keep_days = 90")
        .execute(&hub.state.db)
        .await
        .unwrap();
    for (range, step, points) in [
        ("live", 15, 20),
        ("1h", 60, 60),
        ("24h", 900, 96),
        ("7d", 7200, 84),
        ("30d", 28_800, 90),
        ("90d", 86_400, 90),
    ] {
        let got = history(&hub, range).await;
        assert_eq!(got["step"], step, "{range}");
        let last = got["from"].as_i64().unwrap() + step * (points - 1);
        assert!((last..last + step).contains(&(T as i64)), "{range}");
        for key in [
            "cpu",
            "cpu_max",
            "memory",
            "memory_max",
            "net_rx",
            "net_tx",
            "net_max",
        ] {
            assert_eq!(
                list(&got, 0, key),
                vec![None; points as usize],
                "{range} {key}"
            );
        }
    }
    let (status, _) = hub.get("/api/v1/metrics/hosts?range=2h").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn averages_peaks_and_gaps() {
    let hub = Hub::new().await;
    let a = hub.host("a", None).await;
    hub.host("b", None).await;
    // Four pushes a minute: 10, 10, 10, 50 percent. At T+15 to T+240.
    push(&hub, &a, 16, |i| Push {
        cpu: if i % 4 == 2 { 0.5 } else { 0.1 },
        mem: 40 + i,
        rx: if i < 8 {
            i * 15_000
        } else {
            8 * 15_000 + (i - 8) * 150_000
        },
        tx: 0,
    });
    let check = |got: &Value| {
        let cpu = list(got, 0, "cpu");
        assert_eq!(cpu[..55], vec![None; 55]);
        // T to T+60 has three, and T+240 only the push of that moment.
        assert_eq!(
            cpu[55..],
            [Some(0.2333), Some(0.2), Some(0.2), Some(0.2), Some(0.1)]
        );
        let peak = list(got, 0, "cpu_max");
        assert_eq!(
            peak[55..],
            [Some(0.5), Some(0.5), Some(0.5), Some(0.5), Some(0.1)]
        );
        assert_eq!(list(got, 0, "memory_max")[59], Some(0.55));
        let rx = list(got, 0, "net_rx");
        assert_eq!(rx[55], Some(1000.0));
        assert_eq!(rx[58], Some(10_000.0));
        assert_eq!(list(got, 0, "net_max")[57], Some(10_000.0));
        assert_eq!(list(got, 1, "cpu"), vec![None; 60]);
    };
    let before = history(&hub, "1h").await;
    check(&before);
    // The same from memory, from the database, and from both.
    flush(&hub).await;
    assert_eq!(history(&hub, "1h").await, before);
    assert_eq!(count(&hub, "host_samples").await, 16);
    push(&hub, &a, 1, |_| Push {
        cpu: 0.3,
        mem: 40,
        rx: 0,
        tx: 0,
    });
    assert_eq!(list(&history(&hub, "1h").await, 0, "cpu")[59], Some(0.2));
}

#[tokio::test]
async fn five_minutes_written_in_parts_are_right() {
    let hub = Hub::new().await;
    let a = hub.host("a", None).await;
    push(&hub, &a, 10, steady(0.2));
    flush(&hub).await;
    push(&hub, &a, 9, steady(0.8));
    flush(&hub).await;
    // T+15 to T+285.
    assert_eq!(count(&hub, "host_samples_5m").await, 1);
    let row: (f64, f64) = sqlx::query_as("SELECT cpu, cpu_max FROM host_samples_5m")
        .fetch_one(&hub.state.db)
        .await
        .unwrap();
    assert!((row.0 - (10.0 * 0.2 + 9.0 * 0.8) / 19.0).abs() < 1e-9);
    assert_eq!(row.1, 0.8);
    let week = history(&hub, "7d").await;
    assert_eq!(list(&week, 0, "cpu_max")[83], Some(0.8));
}

/// A sample counts the same in memory, in 5 minutes that have just begun, and
/// in full ones.
#[tokio::test]
async fn long_ranges_weigh_every_sample_the_same() {
    let hub = Hub::new().await;
    let a = hub.host("a", None).await;
    metrics::settings::change(&hub.state.db, Some(90), None)
        .await
        .unwrap();
    push(&hub, &a, 4 * 59, steady(0.1));
    flush(&hub).await;
    push(&hub, &a, 4, steady(1.0));
    let mean = (236.0 * 0.1 + 4.0) / 240.0;
    for _ in 0..2 {
        for range in ["7d", "30d", "90d"] {
            let all = history(&hub, range).await;
            let last = list(&all, 0, "cpu").last().unwrap().unwrap();
            assert!((last - mean).abs() < 1e-4, "{range}: {last}, not {mean}");
            let net = list(&all, 0, "net_rx").last().unwrap().unwrap();
            assert!((net - 1000.0).abs() < 1.0, "{range}: {net}");
        }
        flush(&hub).await;
    }
}

#[tokio::test]
async fn samples_are_written_on_stop() {
    let hub = Hub::new().await;
    let a = hub.host("a", None).await;
    push(&hub, &a, 3, steady(0.1));
    let serving = std::future::pending::<Result<(), ()>>();
    let done = metrics::serve_until(&hub.state, serving, async { Ok(()) }).await;
    assert_eq!(done, Ok(()));
    assert_eq!(count(&hub, "host_samples").await, 3);
}

#[tokio::test]
async fn a_late_push_is_no_hole_in_live() {
    let hub = Hub::new().await;
    let a = hub.host("a", None).await;
    // At 1, 16, 32, 45 and 60 s: nothing falls in 30 to 45 s but the one of 32 s,
    // and nothing in 75 to 90 s.
    let mut last = 0;
    for (i, at) in [1u64, 16, 29, 45, 60].into_iter().enumerate() {
        hub.clock.advance(Duration::from_secs(at - last));
        last = at;
        let data = steady(i as f64 / 10.0)(i as u64).json();
        hub.state.metrics.host_stats(&a, &data, hub.clock.now());
    }
    let cpu = list(&history(&hub, "live").await, 0, "cpu");
    assert_eq!(
        cpu[15..],
        [Some(0.0), Some(0.2), Some(0.2), Some(0.3), Some(0.4)]
    );
    assert_eq!(cpu[14], None);
    // Then it goes offline: two steps later there is nothing any more.
    hub.clock.advance(Duration::from_secs(45));
    let cpu = list(&history(&hub, "live").await, 0, "cpu");
    assert_eq!(cpu[16..], [Some(0.4), Some(0.4), None, None]);
}

#[tokio::test]
async fn old_samples_go_and_a_shorter_time_counts_at_once() {
    let hub = Hub::new().await;
    let a = hub.host("a", None).await;
    push(&hub, &a, 1, steady(0.5));
    flush(&hub).await;
    hub.clock.advance(Duration::from_secs(10 * DAY));
    push(&hub, &a, 1, steady(0.5));
    flush(&hub).await;
    let now = T as i64 + 10 * DAY as i64;
    metrics::history::prune(&hub.state.db, now, 30)
        .await
        .unwrap();
    assert_eq!(count(&hub, "host_samples").await, 1);
    assert_eq!(count(&hub, "host_samples_5m").await, 2);

    let patch =
        |body: Value| hub.request(Method::PATCH, SETTINGS, Some(&hub.session), &[], Some(body));
    let (status, _) = hub.get("/api/v1/metrics/hosts?range=90d").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    for bad in [json!({"keep_days": 8}), json!({"keep": 7})] {
        assert_eq!(patch(bad).await.0, StatusCode::BAD_REQUEST);
    }
    // The session is no longer fresh, or even alive, after 10 days.
    let session = server::auth::session::create(&hub.state.db, 1, hub.clock.now())
        .await
        .unwrap();
    let (status, body) = hub
        .request(
            Method::PATCH,
            SETTINGS,
            Some(&session),
            &[],
            Some(json!({"keep_days": 7})),
        )
        .await;
    assert_eq!((status, &body["keep_days"]), (StatusCode::OK, &json!(7)));
    assert_eq!(count(&hub, "host_samples_5m").await, 1);
}

#[tokio::test]
async fn a_removed_host_leaves_nothing_and_blocks_nobody() {
    let hub = Hub::new().await;
    let a = hub.host("a", None).await;
    let b = hub.host("b", None).await;
    push(&hub, &a, 1, steady(0.5));
    flush(&hub).await;
    push(&hub, &a, 1, steady(0.5));
    push(&hub, &b, 1, steady(0.5));
    sqlx::query("DELETE FROM hosts WHERE id = ?")
        .bind(&a)
        .execute(&hub.state.db)
        .await
        .unwrap();
    flush(&hub).await;
    assert_eq!(count(&hub, "host_samples").await, 1);
    assert_eq!(count(&hub, "host_samples_5m").await, 1);
}

#[tokio::test]
async fn samples_wait_while_the_database_refuses() {
    let hub = Hub::new().await;
    let a = hub.host("a", None).await;
    push(&hub, &a, 2, steady(0.5));
    let rename = |from: &str, to: &str| format!("ALTER TABLE {from} RENAME TO {to}");
    for (from, to, ok) in [
        ("host_samples", "gone", false),
        ("gone", "host_samples", true),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(rename(from, to)))
            .execute(&hub.state.db)
            .await
            .unwrap();
        assert_eq!(hub.state.metrics.flush(&hub.state.db).await.is_ok(), ok);
    }
    assert_eq!(count(&hub, "host_samples").await, 2);
}

#[tokio::test]
async fn the_worker_follows_the_agents() {
    let hub = Hub::new().await;
    metrics::spawn(hub.state.clone());
    let cert = AgentCert::new();
    let a = hub.host("a", Some(&cert)).await;
    let mut agent = hub.agent(&a, &cert).await;
    agent
        .send(&AgentMsg::Stats {
            data: steady(0.5)(0).json(),
        })
        .await;
    wait_until(|| hub.state.metrics.host(&a).is_some()).await;
    assert_eq!(list(&history(&hub, "live").await, 0, "cpu")[19], Some(0.5));
    drop(agent);
    wait_until(|| matches!(hub.status(&a), Some(HostStatus::Offline { .. }))).await;
    wait_until(|| hub.state.metrics.host(&a).is_none()).await;
}

/// `GET /metrics` with the header `Authorization: Bearer {token}`.
async fn scrape(hub: &Hub, token: Option<&str>) -> (StatusCode, String) {
    let mut req = Request::builder().uri("/metrics");
    if let Some(token) = token {
        req = req.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let res = router(hub.state.clone())
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

async fn open(hub: &Hub) -> String {
    let (status, _) = hub
        .request(
            Method::PATCH,
            SETTINGS,
            Some(&hub.session),
            &[],
            Some(json!({"prometheus": true})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = hub.api(Method::POST, TOKEN, Some(&hub.session)).await;
    assert_eq!(status, StatusCode::OK);
    body["token"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn only_the_token_opens_the_export_and_it_opens_nothing_else() {
    let hub = Hub::new().await;
    assert_eq!(
        scrape(&hub, Some(&hub.session)).await.0,
        StatusCode::NOT_FOUND
    );
    // On, but no token yet.
    let patch = json!({"prometheus": true});
    hub.request(
        Method::PATCH,
        SETTINGS,
        Some(&hub.session),
        &[],
        Some(patch),
    )
    .await;
    assert_eq!(scrape(&hub, Some("")).await.0, StatusCode::UNAUTHORIZED);

    let first = open(&hub).await;
    assert!(first.starts_with("ium_") && first.len() > 40);
    assert_eq!(scrape(&hub, Some(&first)).await.0, StatusCode::OK);
    let (_, settings) = hub.get(SETTINGS).await;
    assert_eq!(
        settings,
        json!({"keep_days": 30, "prometheus": true, "has_token": true, "last_read_at": T})
    );
    let second = open(&hub).await;
    let (_, key) = store::create(
        &hub.state.db,
        &NewKey {
            name: "all".into(),
            hosts: KeyHosts::All,
            permissions: Permissions {
                hosts: ReadLevel::Read,
                instances: Level::Write,
                ..Default::default()
            },
            host_shell_until: None,
            expires_at: T as i64 + 1000,
        },
        T as i64,
    )
    .await
    .unwrap();
    for wrong in [None, Some(&first), Some(&hub.session), Some(&key)] {
        let status = scrape(&hub, wrong.map(String::as_str)).await.0;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    for path in [
        "/api/v1/hosts",
        "/api/v1/metrics/hosts?range=live",
        SETTINGS,
    ] {
        let (status, _) = hub.api(Method::GET, path, Some(&second)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
    }
    // Whoever signs everybody out closes this too.
    server::auth::session::delete_all(&hub.state.db)
        .await
        .unwrap();
    assert_eq!(scrape(&hub, Some(&second)).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn opening_the_export_needs_a_fresh_code_and_closing_it_does_not() {
    let hub = Hub::new().await;
    open(&hub).await;
    hub.clock.advance(Duration::from_secs(700));
    let set = |on: bool| {
        let body = Some(json!({"prometheus": on}));
        hub.request(Method::PATCH, SETTINGS, Some(&hub.session), &[], body)
    };
    assert_eq!(
        hub.api(Method::POST, TOKEN, Some(&hub.session)).await.0,
        StatusCode::FORBIDDEN
    );
    // It is on already: nothing opens.
    assert_eq!(set(true).await.0, StatusCode::OK);
    assert_eq!(set(false).await.0, StatusCode::OK);
    let (status, body) = set(true).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["error"]["code"], "reauth_required");
}

#[tokio::test]
async fn the_export_has_only_what_is_known_now() {
    let mut records = fixture();
    let listed = records.as_array().unwrap().len();
    records[0]["state"]["cpu"]["usage"] = json!(1_500_000_000u64);
    let lost = Arc::new(AtomicBool::new(false));
    let ends = lost.clone();
    let env = env(move |_| match ends.load(Relaxed) {
        true => (LINK_LOST, Value::Null),
        false => sync(records.clone()),
    })
    .await;
    let hub = &env.hub;
    metrics::spawn(hub.state.clone());
    hub.host("never", None).await;
    let gone = AgentCert::new();
    hub.host("gone", Some(&gone)).await;
    let token = open(hub).await;
    env.wait_instances(listed).await;
    let stats = json!({"cpu_used": 0.25, "mem_used": 40, "mem_total": 100, "net_rx": 7, "net_tx": 8, "battery_percent": 50});
    hub.state
        .metrics
        .host_stats(&env.host, &stats, hub.clock.now());

    let (_, text) = scrape(hub, Some(&token)).await;
    let lines: Vec<&str> = text.lines().collect();
    for want in [
        "# TYPE incusui_host_up gauge",
        "incusui_host_up{host=\"gone\"} 0",
        "incusui_host_up{host=\"web-1\"} 1",
        "incusui_host_cpu_ratio{host=\"web-1\"} 0.25",
        "incusui_host_battery_ratio{host=\"web-1\"} 0.5",
        "incusui_host_memory_total_bytes{host=\"web-1\"} 100",
        "# TYPE incusui_host_network_transmit_bytes_total counter",
        "incusui_host_network_transmit_bytes_total{host=\"web-1\"} 8",
        "incusui_instance_cpu_seconds_total{host=\"web-1\",instance=\"App-CT\"} 1.5",
        "incusui_instance_memory_bytes{host=\"web-1\",instance=\"App-CT\"} 259923968",
        "incusui_instance_network_receive_bytes_total{host=\"web-1\",instance=\"App-CT\"} 19616860813",
    ] {
        assert!(lines.contains(&want), "{want}\n{text}");
    }
    assert!(!text.contains("never") && !text.contains("disk"));

    // Offline: neither old numbers of the host nor of its instances.
    let (_, usage) = hub.get("/api/v1/metrics/instances").await;
    assert!(usage[0]["cpu"].is_null() && usage[0]["memory_used"] == 259_923_968);
    lost.store(true, Relaxed);
    env.fake.lifecycle("instance-updated");
    wait_until(|| env.is_offline()).await;
    let (_, text) = scrape(hub, Some(&token)).await;
    let web: Vec<_> = text.lines().filter(|l| l.contains("web-1")).collect();
    assert_eq!(web, ["incusui_host_up{host=\"web-1\"} 0"]);
    let (_, usage) = hub.get("/api/v1/metrics/instances").await;
    assert_eq!(usage, json!([]));
}

#[tokio::test]
async fn a_key_sees_only_its_hosts() {
    let env = env(|_| sync(fixture())).await;
    let hub = &env.hub;
    let other = hub.host("a-other", None).await;
    wait_until_async(|| async {
        let (_, usage) = hub.get("/api/v1/metrics/instances").await;
        usage.as_array().is_some_and(|a| !a.is_empty())
    })
    .await;
    let key = |host: &str| NewKey {
        name: host.into(),
        hosts: KeyHosts::Only([host.to_owned()].into()),
        permissions: Permissions {
            hosts: ReadLevel::Read,
            instances: Level::Read,
            ..Default::default()
        },
        host_shell_until: None,
        expires_at: T as i64 + 1000,
    };
    let (_, key) = store::create(&hub.state.db, &key(&other), T as i64)
        .await
        .unwrap();
    let (_, seen) = hub
        .api(Method::GET, "/api/v1/metrics/hosts?range=1h", Some(&key))
        .await;
    assert_eq!(seen["hosts"].as_array().unwrap().len(), 1);
    assert_eq!(seen["hosts"][0]["host_id"], json!(other));
    let (status, seen) = hub
        .api(Method::GET, "/api/v1/metrics/instances", Some(&key))
        .await;
    assert_eq!((status, seen), (StatusCode::OK, json!([])));
}
