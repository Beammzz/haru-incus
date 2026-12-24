//! In-memory rate limits and open-socket caps per API key.
//!
//! - Requests: at most 120 per minute per key, on the hub's clock (`state.clock`).
//! - Open sockets (events + shells combined): at most 4 per key, freed on drop.
//! - `last_used` write throttle: at most once per minute per key.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use crate::error::ApiError;

pub const REQUEST_WINDOW: Duration = Duration::from_secs(60);
pub const MAX_REQUESTS_PER_MINUTE: usize = 120;
pub const MAX_OPEN_SOCKETS: usize = 4;
pub const LAST_USED_INTERVAL_SECS: i64 = 60;

const RATE_LIMIT_MSG: &str = "at most 120 requests a minute with this key";
const SOCKET_LIMIT_MSG: &str = "at most 4 open connections with this key";

#[derive(Debug, Default)]
pub struct KeyLimits {
    inner: Arc<Mutex<Inner>>,
}

#[derive(Debug, Default)]
struct Inner {
    requests: HashMap<i64, VecDeque<SystemTime>>,
    sockets: HashMap<i64, usize>,
    last_used: HashMap<i64, i64>,
}

/// Holds one open WebSocket slot for an API key; dropping it frees the slot.
#[derive(Debug)]
pub struct SocketSlot {
    inner: Arc<Mutex<Inner>>,
    id: i64,
}

impl Drop for SocketSlot {
    fn drop(&mut self) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(count) = inner.sockets.get_mut(&self.id) {
            if *count <= 1 {
                inner.sockets.remove(&self.id);
            } else {
                *count -= 1;
            }
        }
    }
}

impl KeyLimits {
    /// Check and record one request for key `id` at `now` (from `state.clock`).
    /// Returns `429 rate_limited` on the 121st request within 1 minute.
    pub fn request(&self, id: i64, now: SystemTime) -> Result<(), ApiError> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let expired = |t: &SystemTime| now.duration_since(*t).is_ok_and(|d| d >= REQUEST_WINDOW);
        inner.requests.retain(|_, times| {
            while times.front().is_some_and(expired) {
                times.pop_front();
            }
            !times.is_empty()
        });
        let times = inner.requests.entry(id).or_default();
        if times.len() >= MAX_REQUESTS_PER_MINUTE {
            return Err(ApiError::RATE_LIMITED.with_message(RATE_LIMIT_MSG));
        }
        times.push_back(now);
        Ok(())
    }

    /// Reserve one open WebSocket slot for key `id`, freed when the returned
    /// [`SocketSlot`] is dropped. Returns `429 rate_limited` when 4 are already open.
    pub fn socket(&self, id: i64) -> Result<SocketSlot, ApiError> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let current = inner.sockets.get(&id).copied().unwrap_or(0);
        if current >= MAX_OPEN_SOCKETS {
            return Err(ApiError::RATE_LIMITED.with_message(SOCKET_LIMIT_MSG));
        }
        inner.sockets.insert(id, current + 1);
        Ok(SocketSlot {
            inner: Arc::clone(&self.inner),
            id,
        })
    }

    /// Returns `true` if `api_keys.last_used` should be written for key `id` at
    /// `now` (unix seconds) — at most once per minute per key.
    pub fn should_touch_last_used(&self, id: i64, now: i64) -> bool {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&prev) = inner.last_used.get(&id)
            && now >= prev
            && now - prev < LAST_USED_INTERVAL_SECS
        {
            return false;
        }
        inner.last_used.insert(id, now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(secs: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000 + secs)
    }

    #[test]
    fn request_limit_slides_with_clock() {
        let limits = KeyLimits::default();
        for _ in 0..MAX_REQUESTS_PER_MINUTE {
            limits.request(1, t(0)).unwrap();
        }
        let err = limits.request(1, t(59)).unwrap_err();
        assert_eq!(err.code, "rate_limited");
        assert_eq!(err.message, RATE_LIMIT_MSG);

        // Other keys are unaffected.
        limits.request(2, t(59)).unwrap();

        // After 60 s the window opens again.
        limits.request(1, t(60)).unwrap();
    }

    #[test]
    fn socket_slots_free_on_drop() {
        let limits = KeyLimits::default();
        let slots: Vec<_> = (0..MAX_OPEN_SOCKETS)
            .map(|_| limits.socket(7).unwrap())
            .collect();
        let err = limits.socket(7).unwrap_err();
        assert_eq!(err.code, "rate_limited");
        assert_eq!(err.message, SOCKET_LIMIT_MSG);

        drop(slots);
        let _reopened = limits.socket(7).unwrap();
    }
}
