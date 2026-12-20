//! Failed sign-in limits: 5 per client address and 20 in total per 15 minutes.

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

pub const WINDOW: Duration = Duration::from_secs(15 * 60);
pub const PER_IP: usize = 5;
pub const GLOBAL: usize = 20;

/// In-memory sliding windows of failure times, per address and in total.
///
/// `begin` counts an attempt as a failure straight away and `succeeded` takes
/// it back. So parallel attempts cannot get past the limit before their
/// failures are recorded, and the map never holds more than `GLOBAL` addresses.
#[derive(Debug, Default)]
pub struct Limiter {
    inner: Mutex<Inner>,
}

#[derive(Debug, Default)]
struct Inner {
    per_ip: HashMap<IpAddr, VecDeque<SystemTime>>,
    global: VecDeque<SystemTime>,
}

/// An attempt that has been counted as a failure until `Limiter::succeeded`.
#[derive(Debug)]
#[must_use]
pub struct Attempt {
    ip: IpAddr,
    at: SystemTime,
}

impl Limiter {
    /// Start an attempt from `ip`, or `None` if it is over a limit.
    pub fn begin(&self, ip: IpAddr, now: SystemTime) -> Option<Attempt> {
        let mut inner = self.inner.lock().unwrap();
        inner.prune(now);
        let from_ip = inner.per_ip.get(&ip).map_or(0, VecDeque::len);
        if from_ip >= PER_IP || inner.global.len() >= GLOBAL {
            return None;
        }
        inner.per_ip.entry(ip).or_default().push_back(now);
        inner.global.push_back(now);
        Some(Attempt { ip, at: now })
    }

    /// The attempt succeeded: it no longer counts as a failure. Earlier
    /// failures from the same address still count.
    pub fn succeeded(&self, attempt: Attempt) {
        let mut inner = self.inner.lock().unwrap();
        remove_one(&mut inner.global, attempt.at);
        if let Some(times) = inner.per_ip.get_mut(&attempt.ip) {
            remove_one(times, attempt.at);
            if times.is_empty() {
                inner.per_ip.remove(&attempt.ip);
            }
        }
    }
}

impl Inner {
    fn prune(&mut self, now: SystemTime) {
        let expired = |t: &SystemTime| now.duration_since(*t).is_ok_and(|age| age >= WINDOW);
        while self.global.front().is_some_and(expired) {
            self.global.pop_front();
        }
        self.per_ip.retain(|_, times| {
            while times.front().is_some_and(expired) {
                times.pop_front();
            }
            !times.is_empty()
        });
    }
}

fn remove_one(times: &mut VecDeque<SystemTime>, at: SystemTime) {
    if let Some(i) = times.iter().rposition(|t| *t == at) {
        times.remove(i);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn in_flight_attempts_count_until_they_succeed() {
        let l = Limiter::default();
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1000);
        let held: Vec<_> = (0..PER_IP)
            .map(|_| l.begin(ip("192.0.2.1"), now).unwrap())
            .collect();
        assert!(l.begin(ip("192.0.2.1"), now).is_none());
        for a in held {
            l.succeeded(a);
        }
        assert!(l.begin(ip("192.0.2.1"), now).is_some());
    }

    #[test]
    fn map_is_emptied_as_the_window_slides() {
        let l = Limiter::default();
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1000);
        let _ = l.begin(ip("192.0.2.1"), now).unwrap();
        let _ = l.begin(ip("192.0.2.2"), now + WINDOW).unwrap();
        let inner = l.inner.lock().unwrap();
        assert_eq!(inner.per_ip.len(), 1);
        assert_eq!(inner.global.len(), 1);
    }
}
