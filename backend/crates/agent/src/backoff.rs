//! Reconnect delays: 1 s, doubling to 30 s.

use std::time::Duration;

/// Longest wait between attempts.
pub const MAX: Duration = Duration::from_secs(30);

/// Delay before retry number `attempt` (0-based): 1, 2, 4, 8, 16, 30, 30… s.
pub fn delay(attempt: u32) -> Duration {
    let secs = 1u64.checked_shl(attempt).unwrap_or(u64::MAX);
    Duration::from_secs(secs).min(MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_schedule() {
        let got: Vec<u64> = (0..8).map(|a| delay(a).as_secs()).collect();
        assert_eq!(got, [1, 2, 4, 8, 16, 30, 30, 30]);
        assert_eq!(delay(63), MAX);
        assert_eq!(delay(64), MAX);
        assert_eq!(delay(u32::MAX), MAX);
    }
}
