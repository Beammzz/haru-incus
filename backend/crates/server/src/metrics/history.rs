//! The kept samples of the hosts, and the lists a graph is drawn from.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use utoipa::ToSchema;

use super::Metrics;

const DAY: i64 = 86_400;

/// The time one row of `host_samples_5m` stands for.
const FIVE_MIN: i64 = 300;

/// A push may come this late and still be the value of now, in [`MetricsRange::Live`].
const LATE: i64 = 30;

/// What a host used at one time. Shares are 0 to 1, network is bytes a second.
#[derive(Debug, Clone, PartialEq)]
pub struct Sample {
    pub host_id: String,
    pub at: i64,
    pub cpu: Option<f64>,
    pub memory: Option<f64>,
    pub battery: Option<f64>,
    pub net_rx: Option<f64>,
    pub net_tx: Option<f64>,
}

/// How far back to look.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub enum MetricsRange {
    /// The last 5 minutes.
    #[serde(rename = "live")]
    Live,
    #[serde(rename = "1h")]
    Hour,
    #[serde(rename = "24h")]
    Day,
    #[serde(rename = "7d")]
    Week,
    #[serde(rename = "30d")]
    Month,
    #[serde(rename = "90d")]
    Quarter,
}

impl MetricsRange {
    /// Seconds from one point to the next, and how many points.
    fn steps(self) -> (i64, usize) {
        match self {
            Self::Live => (15, 20),
            Self::Hour => (60, 60),
            Self::Day => (900, 96),
            Self::Week => (7200, 84),
            Self::Month => (28_800, 90),
            Self::Quarter => (DAY, 90),
        }
    }

    /// Whether the 15-second samples, kept for a day, go back that far.
    fn fine(self) -> bool {
        matches!(self, Self::Live | Self::Hour | Self::Day)
    }

    /// The days that must be kept to show it.
    pub fn days(self) -> i64 {
        match self {
            Self::Live | Self::Hour | Self::Day => 1,
            Self::Week => 7,
            Self::Month => 30,
            Self::Quarter => 90,
        }
    }
}

/// Usage of the hosts over time. In every list the first entry is the time from
/// `from` to `from + step`, and null means that nothing is known of it.
#[derive(Debug, PartialEq, Serialize, ToSchema)]
pub struct MetricsHistory {
    /// Unix seconds.
    pub from: i64,
    /// Seconds.
    pub step: i64,
    /// By name.
    pub hosts: Vec<HostHistory>,
}

#[derive(Debug, PartialEq, Serialize, ToSchema)]
pub struct HostHistory {
    pub host_id: String,
    /// Part of all cores, 0 to 1: the average.
    pub cpu: Vec<Option<f64>>,
    /// The highest of 15 seconds.
    pub cpu_max: Vec<Option<f64>>,
    /// Part of the memory, 0 to 1: the average.
    pub memory: Vec<Option<f64>>,
    pub memory_max: Vec<Option<f64>>,
    /// Battery charge, 0 to 1: the average.
    pub battery: Vec<Option<f64>>,
    pub battery_max: Vec<Option<f64>>,
    /// Bytes a second received, on average.
    pub net_rx: Vec<Option<f64>>,
    /// Bytes a second sent, on average.
    pub net_tx: Vec<Option<f64>>,
    /// The highest of both ways together.
    pub net_max: Vec<Option<f64>>,
}

/// Averages and highest values, as one row of samples adds to them.
#[derive(Debug, Clone, Default)]
struct Step {
    cpu: Mean,
    memory: Mean,
    battery: Mean,
    net_rx: Mean,
    net_tx: Mean,
    net_max: Option<f64>,
}

#[derive(Debug, Clone, Default)]
struct Mean {
    sum: f64,
    count: i64,
    max: Option<f64>,
}

impl Mean {
    fn add(&mut self, sum: Option<f64>, count: i64, max: Option<f64>) {
        if let Some(sum) = sum {
            self.sum += sum;
            self.count += count;
            self.max = higher(self.max, max);
        }
    }

    fn mean(&self) -> Option<f64> {
        (self.count > 0).then(|| self.sum / self.count as f64)
    }
}

fn higher(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    }
}

/// Sums of the rows of one step.
#[derive(sqlx::FromRow)]
struct Row {
    step: i64,
    cpu: Option<f64>,
    cpu_n: i64,
    cpu_max: Option<f64>,
    memory: Option<f64>,
    memory_n: i64,
    memory_max: Option<f64>,
    battery: Option<f64>,
    battery_n: i64,
    battery_max: Option<f64>,
    net_rx: Option<f64>,
    net_tx: Option<f64>,
    net_n: i64,
    net_max: Option<f64>,
}

const FINE: &str = "SELECT (at - ?2) / ?3 AS step, \
    SUM(cpu) AS cpu, COUNT(cpu) AS cpu_n, MAX(cpu) AS cpu_max, \
    SUM(memory) AS memory, COUNT(memory) AS memory_n, MAX(memory) AS memory_max, \
    SUM(battery) AS battery, COUNT(battery) AS battery_n, MAX(battery) AS battery_max, \
    SUM(net_rx) AS net_rx, SUM(net_tx) AS net_tx, COUNT(net_rx) AS net_n, \
    MAX(net_rx + net_tx) AS net_max \
    FROM host_samples WHERE host_id = ?1 AND at >= ?2 AND at < ?4 GROUP BY 1";

const COARSE: &str = "SELECT (at - ?2) / ?3 AS step, \
    SUM(cpu * cpu_n) AS cpu, SUM(cpu_n) AS cpu_n, MAX(cpu_max) AS cpu_max, \
    SUM(memory * memory_n) AS memory, SUM(memory_n) AS memory_n, MAX(memory_max) AS memory_max, \
    SUM(battery * battery_n) AS battery, SUM(battery_n) AS battery_n, MAX(battery_max) AS battery_max, \
    SUM(net_rx * net_n) AS net_rx, SUM(net_tx * net_n) AS net_tx, SUM(net_n) AS net_n, \
    MAX(net_max) AS net_max \
    FROM host_samples_5m WHERE host_id = ?1 AND at >= ?2 AND at < ?4 GROUP BY 1";

/// The usage of `hosts` over `range`, up to `now`.
pub async fn read(
    metrics: &Metrics,
    db: &SqlitePool,
    hosts: Vec<String>,
    range: MetricsRange,
    now: i64,
) -> sqlx::Result<MetricsHistory> {
    let (step, count) = range.steps();
    let end = (now.div_euclid(step) + 1) * step;
    let from = end - step * count as i64;
    let _moving = metrics.moving.lock().await;
    let pending = metrics.inner.lock().unwrap().pending.clone();
    let mut all = Vec::with_capacity(hosts.len());
    for host_id in hosts {
        let recent = pending.iter().filter(|s| s.host_id == host_id);
        let steps = if range == MetricsRange::Live {
            let mut samples = samples(db, &host_id, from - LATE).await?;
            samples.extend(recent.cloned());
            live(&samples, from, step, count)
        } else {
            let mut steps = vec![Step::default(); count];
            let rows: Vec<Row> = sqlx::query_as(if range.fine() { FINE } else { COARSE })
                .bind(&host_id)
                .bind(from)
                .bind(step)
                .bind(end)
                .fetch_all(db)
                .await?;
            for row in rows {
                steps[row.step as usize].add_row(&row);
            }
            for s in recent.filter(|s| (from..end).contains(&s.at)) {
                steps[((s.at - from) / step) as usize].add(s);
            }
            steps
        };
        all.push(HostHistory::new(host_id, &steps));
    }
    Ok(MetricsHistory {
        from,
        step,
        hosts: all,
    })
}

async fn samples(db: &SqlitePool, host_id: &str, from: i64) -> sqlx::Result<Vec<Sample>> {
    type Row = (
        i64,
        Option<f64>,
        Option<f64>,
        Option<f64>,
        Option<f64>,
        Option<f64>,
    );
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT at, cpu, memory, battery, net_rx, net_tx FROM host_samples \
         WHERE host_id = ? AND at >= ? ORDER BY at",
    )
    .bind(host_id)
    .bind(from)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(at, cpu, memory, battery, net_rx, net_tx)| Sample {
            host_id: host_id.to_owned(),
            at,
            cpu,
            memory,
            battery,
            net_rx,
            net_tx,
        })
        .collect())
}

/// The latest sample in each step. The pushes come as often as the steps, but
/// not on the dot: one that is a little late must not leave a hole.
fn live(samples: &[Sample], from: i64, step: i64, count: usize) -> Vec<Step> {
    (1..=count as i64)
        .map(|i| {
            let end = from + i * step;
            let mut one = Step::default();
            let latest = samples
                .iter()
                .rev()
                .find(|s| s.at < end && s.at >= end - LATE);
            if let Some(s) = latest {
                one.add(s);
            }
            one
        })
        .collect()
}

impl Step {
    fn add(&mut self, s: &Sample) {
        self.cpu.add(s.cpu, 1, s.cpu);
        self.memory.add(s.memory, 1, s.memory);
        self.battery.add(s.battery, 1, s.battery);
        self.net_rx.add(s.net_rx, 1, None);
        self.net_tx.add(s.net_tx, 1, None);
        let both = s.net_rx.zip(s.net_tx).map(|(rx, tx)| rx + tx);
        self.net_max = higher(self.net_max, both);
    }

    fn add_row(&mut self, row: &Row) {
        self.cpu.add(row.cpu, row.cpu_n, row.cpu_max);
        self.memory.add(row.memory, row.memory_n, row.memory_max);
        self.battery
            .add(row.battery, row.battery_n, row.battery_max);
        self.net_rx.add(row.net_rx, row.net_n, None);
        self.net_tx.add(row.net_tx, row.net_n, None);
        self.net_max = higher(self.net_max, row.net_max);
    }
}

impl HostHistory {
    fn new(host_id: String, steps: &[Step]) -> Self {
        let share = |f: fn(&Step) -> Option<f64>| {
            let round = |v: f64| (v * 10_000.0).round() / 10_000.0;
            steps.iter().map(|s| f(s).map(round)).collect()
        };
        let bytes =
            |f: fn(&Step) -> Option<f64>| steps.iter().map(|s| f(s).map(f64::round)).collect();
        Self {
            host_id,
            cpu: share(|s| s.cpu.mean()),
            cpu_max: share(|s| s.cpu.max),
            memory: share(|s| s.memory.mean()),
            memory_max: share(|s| s.memory.max),
            battery: share(|s| s.battery.mean()),
            battery_max: share(|s| s.battery.max),
            net_rx: bytes(|s| s.net_rx.mean()),
            net_tx: bytes(|s| s.net_tx.mean()),
            net_max: bytes(|s| s.net_max),
        }
    }
}

/// Write `samples`, and make the 5 minutes they are in again from all of theirs.
pub(super) async fn write(db: &SqlitePool, samples: &[Sample]) -> sqlx::Result<()> {
    let mut tx = db.begin().await?;
    let mut touched = BTreeSet::new();
    for s in samples {
        // Not for a host that was deleted meanwhile.
        sqlx::query(
            "INSERT OR REPLACE INTO host_samples (host_id, at, cpu, memory, battery, net_rx, net_tx) \
             SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7 WHERE EXISTS (SELECT 1 FROM hosts WHERE id = ?1)",
        )
        .bind(&s.host_id)
        .bind(s.at)
        .bind(s.cpu)
        .bind(s.memory)
        .bind(s.battery)
        .bind(s.net_rx)
        .bind(s.net_tx)
        .execute(&mut *tx)
        .await?;
        touched.insert((&s.host_id, s.at.div_euclid(FIVE_MIN) * FIVE_MIN));
    }
    for (host_id, at) in touched {
        sqlx::query(
            "INSERT OR REPLACE INTO host_samples_5m \
             (host_id, at, cpu, cpu_n, cpu_max, memory, memory_n, memory_max, \
              battery, battery_n, battery_max, net_rx, net_tx, net_n, net_max) \
             SELECT host_id, ?2, AVG(cpu), COUNT(cpu), MAX(cpu), \
                    AVG(memory), COUNT(memory), MAX(memory), \
                    AVG(battery), COUNT(battery), MAX(battery), \
                    AVG(net_rx), AVG(net_tx), COUNT(net_rx), MAX(net_rx + net_tx) \
             FROM host_samples WHERE host_id = ?1 AND at >= ?2 AND at < ?3 GROUP BY host_id",
        )
        .bind(host_id)
        .bind(at)
        .bind(at + FIVE_MIN)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await
}

/// Delete what is older than is kept.
pub async fn prune(db: &SqlitePool, now: i64, keep_days: i64) -> sqlx::Result<()> {
    for (sql, days) in [
        ("DELETE FROM host_samples WHERE at < ?", 1),
        ("DELETE FROM host_samples_5m WHERE at < ?", keep_days),
    ] {
        sqlx::query(sql).bind(now - days * DAY).execute(db).await?;
    }
    Ok(())
}
