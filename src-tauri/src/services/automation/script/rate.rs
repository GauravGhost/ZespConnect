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

    /// How long the caller must wait before one operation may run. The operation is recorded
    /// as taken at `now` plus that delay.
    pub fn delay(&mut self, now: Instant) -> Duration {
        self.delay_for(now, 1)
    }

    /// Like [`delay`](Self::delay) for an operation that counts as `slots` operations. One
    /// larger than the whole limit waits for a full window, then runs.
    pub fn delay_for(&mut self, now: Instant, slots: u32) -> Duration {
        let slots = usize::try_from(slots).unwrap_or(usize::MAX).max(1);
        if slots > self.per_minute {
            self.taken.clear();
            self.record(now + WINDOW, self.per_minute);
            return WINDOW;
        }
        self.forget_expired(now);
        let overflow = (self.taken.len() + slots).saturating_sub(self.per_minute);
        let mut delay = Duration::ZERO;
        for _ in 0..overflow {
            if let Some(oldest) = self.taken.pop_front() {
                delay = expiry(oldest).saturating_duration_since(now);
            }
        }
        self.record(now + delay, slots);
        delay
    }

    fn record(&mut self, at: Instant, slots: usize) {
        self.taken.extend(std::iter::repeat_n(at, slots));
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

    #[test]
    fn a_burst_takes_one_slot_per_operation() {
        let start = Instant::now();
        let mut limiter = RateLimiter::new(10);
        assert_eq!(limiter.delay_for(start, 8), Duration::ZERO);
        assert_eq!(limiter.delay_for(start, 5), WINDOW);
    }

    #[test]
    fn a_burst_larger_than_the_limit_waits_one_window() {
        let start = Instant::now();
        let mut limiter = RateLimiter::new(3);
        assert_eq!(limiter.delay_for(start, 10), WINDOW);
        assert_eq!(limiter.delay_for(start + WINDOW * 2, 3), Duration::ZERO);
    }
}
