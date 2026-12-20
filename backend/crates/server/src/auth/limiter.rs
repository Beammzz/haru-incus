//! Failed sign-in limits.
//!
//! - Login: 5 failures per client address per 15 min, and 20 in total. The
//!   total cap does not apply to an address that signed in successfully in the
//!   last 30 days, so a flood from elsewhere cannot lock the owner out.
//! - Reauth: 5 failures per session per 15 min, counted apart from logins.
//!
//! IPv6 addresses are keyed by their /64, since one host usually has a whole one.

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

pub const WINDOW: Duration = Duration::from_secs(15 * 60);
pub const PER_IP: usize = 5;
pub const GLOBAL: usize = 20;
pub const PER_SESSION: usize = 5;
/// How long a successful login makes its address exempt from `GLOBAL`.
pub const KNOWN_GOOD_FOR: Duration = Duration::from_secs(30 * 24 * 3600);
/// Most addresses remembered as known good; the oldest is dropped first.
pub const KNOWN_GOOD_MAX: usize = 1000;

/// In-memory sliding windows of failure times.
///
/// `begin_*` counts an attempt as a failure straight away and `*_succeeded`
/// takes it back, so parallel attempts cannot get past a limit before their
/// failures are recorded. Memory is bounded: at most `GLOBAL` unknown and
/// `KNOWN_GOOD_MAX` known addresses hold entries, each at most `PER_IP`; reauth
/// entries need a valid session and are at most `PER_SESSION` each.
#[derive(Debug, Default)]
pub struct Limiter {
    inner: Mutex<Inner>,
}

#[derive(Debug, Default)]
struct Inner {
    per_ip: HashMap<IpAddr, VecDeque<SystemTime>>,
    /// Failures from addresses that are not known good.
    global: VecDeque<SystemTime>,
    /// Address key → time of its last successful login.
    known_good: HashMap<IpAddr, SystemTime>,
    per_session: HashMap<i64, VecDeque<SystemTime>>,
}

/// A login attempt, counted as a failure until `Limiter::login_succeeded`.
#[derive(Debug)]
#[must_use]
pub struct LoginAttempt {
    key: IpAddr,
    at: SystemTime,
    in_global: bool,
}

/// A reauth attempt, counted as a failure until `Limiter::reauth_succeeded`.
#[derive(Debug)]
#[must_use]
pub struct ReauthAttempt {
    session_id: i64,
    at: SystemTime,
}

/// The rate-limit key for an address: IPv4 as is, IPv6 cut to its /64.
pub fn ip_key(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => {
            let prefix = u128::from(v6) & !((1u128 << 64) - 1);
            IpAddr::V6(Ipv6Addr::from(prefix))
        }
        v4 => v4,
    }
}

impl Limiter {
    /// Start a login from `ip`, or `None` if it is over a limit.
    pub fn begin_login(&self, ip: IpAddr, now: SystemTime) -> Option<LoginAttempt> {
        let key = ip_key(ip);
        let mut inner = self.inner.lock().unwrap();
        inner.prune(now);
        let known_good = inner.known_good.contains_key(&key);
        let from_ip = inner.per_ip.get(&key).map_or(0, VecDeque::len);
        if from_ip >= PER_IP || (!known_good && inner.global.len() >= GLOBAL) {
            return None;
        }
        inner.per_ip.entry(key).or_default().push_back(now);
        if !known_good {
            inner.global.push_back(now);
        }
        Some(LoginAttempt {
            key,
            at: now,
            in_global: !known_good,
        })
    }

    /// The login succeeded: it no longer counts as a failure (earlier failures
    /// still do), and its address is known good for `KNOWN_GOOD_FOR`.
    pub fn login_succeeded(&self, attempt: LoginAttempt, now: SystemTime) {
        let mut inner = self.inner.lock().unwrap();
        if attempt.in_global {
            remove_one(&mut inner.global, attempt.at);
        }
        take_back(&mut inner.per_ip, &attempt.key, attempt.at);
        if !inner.known_good.contains_key(&attempt.key) && inner.known_good.len() >= KNOWN_GOOD_MAX
        {
            let oldest = inner
                .known_good
                .iter()
                .min_by_key(|(_, t)| **t)
                .map(|(k, _)| *k);
            if let Some(oldest) = oldest {
                inner.known_good.remove(&oldest);
            }
        }
        inner.known_good.insert(attempt.key, now);
    }

    /// Start a reauth for `session_id`, or `None` if it is over its limit.
    pub fn begin_reauth(&self, session_id: i64, now: SystemTime) -> Option<ReauthAttempt> {
        let mut inner = self.inner.lock().unwrap();
        inner.prune(now);
        let times = inner.per_session.entry(session_id).or_default();
        if times.len() >= PER_SESSION {
            return None;
        }
        times.push_back(now);
        Some(ReauthAttempt {
            session_id,
            at: now,
        })
    }

    /// The reauth succeeded: it no longer counts as a failure.
    pub fn reauth_succeeded(&self, attempt: ReauthAttempt) {
        let mut inner = self.inner.lock().unwrap();
        take_back(&mut inner.per_session, &attempt.session_id, attempt.at);
    }
}

impl Inner {
    fn prune(&mut self, now: SystemTime) {
        let older_than = |limit: Duration| {
            move |t: &SystemTime| now.duration_since(*t).is_ok_and(|a| a >= limit)
        };
        let expired = older_than(WINDOW);
        while self.global.front().is_some_and(expired) {
            self.global.pop_front();
        }
        prune_map(&mut self.per_ip, expired);
        prune_map(&mut self.per_session, expired);
        let stale = older_than(KNOWN_GOOD_FOR);
        self.known_good.retain(|_, t| !stale(t));
    }
}

fn prune_map<K>(map: &mut HashMap<K, VecDeque<SystemTime>>, expired: impl Fn(&SystemTime) -> bool) {
    map.retain(|_, times| {
        while times.front().is_some_and(&expired) {
            times.pop_front();
        }
        !times.is_empty()
    });
}

fn take_back<K: Eq + Hash>(map: &mut HashMap<K, VecDeque<SystemTime>>, key: &K, at: SystemTime) {
    if let Some(times) = map.get_mut(key) {
        remove_one(times, at);
        if times.is_empty() {
            map.remove(key);
        }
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

    fn t0() -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(1000)
    }

    #[test]
    fn in_flight_attempts_count_until_they_succeed() {
        let l = Limiter::default();
        let now = t0();
        let held: Vec<_> = (0..PER_IP)
            .map(|_| l.begin_login(ip("192.0.2.1"), now).unwrap())
            .collect();
        assert!(l.begin_login(ip("192.0.2.1"), now).is_none());
        for a in held {
            l.login_succeeded(a, now);
        }
        assert!(l.begin_login(ip("192.0.2.1"), now).is_some());
    }

    #[test]
    fn map_is_emptied_as_the_window_slides() {
        let l = Limiter::default();
        let now = t0();
        let _ = l.begin_login(ip("192.0.2.1"), now).unwrap();
        let _ = l.begin_reauth(7, now).unwrap();
        let _ = l.begin_login(ip("192.0.2.2"), now + WINDOW).unwrap();
        let inner = l.inner.lock().unwrap();
        assert_eq!(inner.per_ip.len(), 1);
        assert_eq!(inner.global.len(), 1);
        assert!(inner.per_session.is_empty());
    }

    #[test]
    fn ipv6_is_keyed_by_64_and_mapped_v4_as_v4() {
        assert_eq!(ip_key(ip("2001:db8:1:2:3:4:5:6")), ip("2001:db8:1:2::"));
        assert_eq!(ip_key(ip("::ffff:192.0.2.1")), ip("192.0.2.1"));
        assert_eq!(ip_key(ip("192.0.2.1")), ip("192.0.2.1"));
    }

    #[test]
    fn known_good_set_is_capped_dropping_the_oldest() {
        let l = Limiter::default();
        for i in 0..=KNOWN_GOOD_MAX as u32 {
            let now = t0() + Duration::from_secs(u64::from(i));
            let addr = IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, i as u16, 0, 0, 0, 1));
            let a = l.begin_login(addr, now).unwrap();
            l.login_succeeded(a, now);
        }
        let inner = l.inner.lock().unwrap();
        assert_eq!(inner.known_good.len(), KNOWN_GOOD_MAX);
        assert!(
            !inner.known_good.contains_key(&ip("2001:db8::")),
            "oldest dropped"
        );
        assert!(inner.known_good.contains_key(&ip("2001:db8:0:1::")));
    }
}
