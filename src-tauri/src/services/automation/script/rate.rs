//! Sliding-window limit on how many operations a script may issue per minute.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

const WINDOW: Duration = Duration::from_secs(60);

pub struct RateLimiter {
    per_minute: usize,
    taken: VecDeque<Instant>,
}

impl RateLimiter {
    pub fn new(per_minute: u32) -> Self {
        let per_minute = usize::try_from(per_minute).unwrap_or(usize::MAX).max(1);
        Self {
            per_minute,
            taken: VecDeque::new(),
        }
    }

    /// How long the caller must wait before the operation may run. The operation is recorded
    /// as taken at `now` plus that delay.
    pub fn delay(&mut self, now: Instant) -> Duration {
        self.forget_expired(now);
        if self.taken.len() < self.per_minute {
            self.taken.push_back(now);
            return Duration::ZERO;
        }
        let delay = self.taken.pop_front().map_or(Duration::ZERO, |oldest| {
            expiry(oldest).saturating_duration_since(now)
        });
        self.taken.push_back(now + delay);
        delay
    }

    fn forget_expired(&mut self, now: Instant) {
        while self
            .taken
            .front()
            .is_some_and(|&taken| expiry(taken) <= now)
        {
            self.taken.pop_front();
        }
    }
}

/// When an entry leaves the window.
fn expiry(taken: Instant) -> Instant {
    taken.checked_add(WINDOW).unwrap_or(taken)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_up_to_the_limit_then_waits() {
        let start = Instant::now();
        let mut limiter = RateLimiter::new(3);
        for _ in 0..3 {
            assert_eq!(limiter.delay(start), Duration::ZERO);
        }
        assert_eq!(limiter.delay(start), WINDOW);
        assert_eq!(limiter.delay(start + WINDOW), Duration::ZERO);
    }

    #[test]
    fn frees_slots_as_entries_leave_the_window() {
        let start = Instant::now();
        let mut limiter = RateLimiter::new(2);
        assert_eq!(limiter.delay(start), Duration::ZERO);
        assert_eq!(
            limiter.delay(start + Duration::from_secs(10)),
            Duration::ZERO
        );
        assert_eq!(
            limiter.delay(start + Duration::from_secs(20)),
            Duration::from_secs(40)
        );
    }
}
