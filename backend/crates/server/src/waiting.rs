//! Connections that haven't shown yet who they are. Each takes memory and a
//! file descriptor, so there may only be so many: in all, and from one address,
//! so that nobody keeps the others out.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};

use crate::auth::limiter::ip_key;

pub struct Waiting {
    total: usize,
    per_address: usize,
    now: Mutex<HashMap<IpAddr, usize>>,
}

impl Waiting {
    pub fn new(total: usize, per_address: usize) -> Arc<Self> {
        Arc::new(Self {
            total,
            per_address,
            now: Mutex::default(),
        })
    }

    /// A place for a connection from `address` (IPv6: its /64), until it is
    /// dropped; `None` if all are taken.
    pub fn enter(self: &Arc<Self>, address: IpAddr) -> Option<Place> {
        let address = ip_key(address);
        let mut now = self.now.lock().unwrap();
        let here = now.get(&address).copied().unwrap_or(0);
        if here >= self.per_address || now.values().sum::<usize>() >= self.total {
            return None;
        }
        now.insert(address, here + 1);
        Some(Place {
            of: self.clone(),
            address,
        })
    }
}

/// Gives its place back when it is dropped.
pub struct Place {
    of: Arc<Waiting>,
    address: IpAddr,
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut now = self.of.now.lock().unwrap();
        if let Some(here) = now.get_mut(&self.address) {
            *here -= 1;
            if *here == 0 {
                now.remove(&self.address);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn one_address_cant_take_every_place() {
        let waiting = Waiting::new(3, 2);
        let first = waiting.enter(ip("192.0.2.1")).unwrap();
        let _second = waiting.enter(ip("::ffff:192.0.2.1")).unwrap();
        assert!(waiting.enter(ip("192.0.2.1")).is_none());
        let _other = waiting.enter(ip("192.0.2.2")).unwrap();
        assert!(waiting.enter(ip("192.0.2.3")).is_none(), "over the total");
        drop(first);
        assert!(waiting.enter(ip("192.0.2.1")).is_some());
    }

    /// One client usually has a whole `/64`.
    #[test]
    fn a_network_of_ipv6_counts_as_one_address() {
        let waiting = Waiting::new(3, 2);
        let _first = waiting.enter(ip("2001:db8:1:2::1")).unwrap();
        let _second = waiting.enter(ip("2001:db8:1:2:3:4:5:6")).unwrap();
        assert!(waiting.enter(ip("2001:db8:1:2::3")).is_none());
        assert!(waiting.enter(ip("2001:db8:1:3::1")).is_some());
    }

    #[test]
    fn an_address_that_is_gone_is_forgotten() {
        let waiting = Waiting::new(3, 2);
        drop(waiting.enter(ip("192.0.2.1")));
        assert!(waiting.now.lock().unwrap().is_empty());
    }
}
