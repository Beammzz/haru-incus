//! What the running instances use, from the list the instance cache reads.

use std::collections::HashMap;
use std::time::{Duration, SystemTime};

use serde_json::Value;

use crate::instances::network;
use crate::projects::Project;

/// Two readings closer than this give no CPU share: the list is also read on
/// events, and a share of a moment jumps.
const SHARE_MIN: Duration = Duration::from_secs(10);

/// One CPU: nanoseconds of CPU time per second.
const ONE_CPU: f64 = 1e9;

#[derive(Debug, Clone, PartialEq)]
pub struct InstanceNow {
    /// Part of what it may use, 0 to 1. `None` until there are two readings.
    pub cpu: Option<f64>,
    /// CPU time since it started, in nanoseconds.
    pub cpu_ns: u64,
    pub memory_used: u64,
    pub memory_total: Option<u64>,
    /// Bytes received and sent on its Incus NICs since it started.
    pub net: Option<(u64, u64)>,
    /// When it was started, as Incus writes it.
    started: String,
    /// The reading that the next share starts from.
    base: (SystemTime, u64),
}

/// The running instances of a host.
pub type Running = HashMap<(Project, String), InstanceNow>;

/// The running ones among `records`. `before` is the last result.
pub fn read(before: &Running, records: &Value, now: SystemTime) -> Running {
    let mut all = HashMap::new();
    for record in records.as_array().into_iter().flatten() {
        let state = &record["state"];
        if state["status"] != "Running" {
            continue;
        }
        let (Some(name), Some(cpu_ns)) = (record["name"].as_str(), state["cpu"]["usage"].as_u64())
        else {
            continue;
        };
        let id = (Project::of(record), name.to_owned());
        let memory_used = state["memory"]["usage"].as_u64().unwrap_or(0);
        // A VM without its agent says nothing of itself; whatever runs has used some.
        if cpu_ns == 0 && memory_used == 0 {
            continue;
        }
        let started = record["last_used_at"].as_str().unwrap_or_default();
        let allowed = state["cpu"]["allocated_time"]
            .as_f64()
            .filter(|ns| *ns > 0.0)
            .unwrap_or(ONE_CPU);
        let same_run = before
            .get(&id)
            .filter(|b| b.started == started && b.cpu_ns <= cpu_ns);
        let (cpu, base) = match same_run {
            None => (None, (now, cpu_ns)),
            Some(b) => match now.duration_since(b.base.0) {
                Ok(gone) if gone < SHARE_MIN => (b.cpu, b.base),
                Ok(gone) => {
                    let used = (cpu_ns - b.base.1) as f64;
                    let share = used / (gone.as_secs_f64() * allowed);
                    (Some(share.min(1.0)), (now, cpu_ns))
                }
                Err(_) => (None, (now, cpu_ns)),
            },
        };
        let one = InstanceNow {
            cpu,
            cpu_ns,
            memory_used,
            memory_total: state["memory"]["total"].as_u64().filter(|n| *n > 0),
            net: network::nic_bytes(record),
            started: started.to_owned(),
            base,
        };
        all.insert(id, one);
    }
    all
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn at(secs: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000 + secs)
    }

    fn web(cpu_ms: u64, started: &str) -> Value {
        json!([{
            "name": "web",
            "last_used_at": started,
            "state": {
                "status": "Running",
                "cpu": {"usage": cpu_ms * 1_000_000, "allocated_time": 2_000_000_000u64},
                "memory": {"usage": 5, "total": 0},
            },
        }])
    }

    fn shares(readings: &[(u64, u64, &str)]) -> Vec<Option<f64>> {
        let mut last = HashMap::new();
        readings
            .iter()
            .map(|(secs, cpu_ms, started)| {
                last = read(&last, &web(*cpu_ms, started), at(*secs));
                last[&(Project::default(), "web".to_owned())].cpu
            })
            .collect()
    }

    #[test]
    fn the_share_is_of_what_it_may_use() {
        // 30 s of two CPUs are 60 s; 15 used.
        assert_eq!(
            shares(&[(0, 1000, "a"), (30, 16_000, "a"), (60, 999_000, "a")]),
            [None, Some(0.25), Some(1.0)]
        );
    }

    #[test]
    fn quick_readings_keep_the_share_and_count_later() {
        let readings = [
            (0, 0, "a"),
            (30, 6000, "a"),
            (33, 12_000, "a"),
            (60, 36_000, "a"),
        ];
        assert_eq!(shares(&readings), [None, Some(0.1), Some(0.1), Some(0.5)]);
    }

    #[test]
    fn a_restart_starts_again() {
        let readings = [
            (0, 1000, "a"),
            (30, 5000, "b"),
            (60, 3000, "b"),
            (90, 9000, "b"),
        ];
        assert_eq!(shares(&readings), [None, None, None, Some(0.1)]);
    }

    #[test]
    fn one_that_says_nothing_is_not_idle() {
        // A VM without its agent.
        let state = json!({"status": "Running", "cpu": {"usage": 0}, "memory": {"usage": 0}});
        let records = json!([{"name": "vm", "state": state}]);
        assert!(read(&HashMap::new(), &records, at(0)).is_empty());
    }

    #[test]
    fn stopped_ones_are_not_there() {
        let records = json!([{"name": "db", "state": {"status": "Stopped", "cpu": {"usage": 0}}}]);
        assert!(read(&HashMap::new(), &records, at(0)).is_empty());
    }
}
