//! A shared flag that ends a run, waking anything that waits on it.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::Notify;

/// Cloned into every part of a run that must end when the run is stopped: the engine's interrupt
/// handler, blocking sleeps and in-flight async operations.
#[derive(Clone, Default)]
pub struct StopToken(Arc<Shared>);

#[derive(Default)]
struct Shared {
    stopped: Mutex<bool>,
    sleepers: Condvar,
    waiters: Notify,
}

impl StopToken {
    pub fn stop(&self) {
        *self.flag() = true;
        self.0.sleepers.notify_all();
        self.0.waiters.notify_waiters();
    }

    pub fn is_stopped(&self) -> bool {
        *self.flag()
    }

    /// Blocks for `duration` or until stopped. Returns false if stopped.
    pub fn sleep(&self, duration: Duration) -> bool {
        let (stopped, _) = self
            .0
            .sleepers
            .wait_timeout_while(self.flag(), duration, |stopped| !*stopped)
            .unwrap_or_else(PoisonError::into_inner);
        !*stopped
    }

    /// Completes once stopped.
    pub async fn stopped(&self) {
        // Registered before the check, so a stop in between still wakes this waiter.
        let notified = self.0.waiters.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if self.is_stopped() {
            return;
        }
        notified.await;
    }

    /// The flag holds a plain bool, so a panic elsewhere cannot leave it inconsistent.
    fn flag(&self) -> MutexGuard<'_, bool> {
        self.0
            .stopped
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WAKE_TIMEOUT: Duration = Duration::from_secs(1);

    #[tokio::test]
    async fn stopped_wakes_a_waiter_registered_before_the_stop() {
        let token = StopToken::default();
        let waiter = tokio::spawn({
            let token = token.clone();
            async move { token.stopped().await }
        });
        tokio::task::yield_now().await;

        token.stop();

        tokio::time::timeout(WAKE_TIMEOUT, waiter)
            .await
            .expect("the waiter wakes")
            .expect("the waiter finishes");
    }

    #[tokio::test]
    async fn stopped_returns_at_once_when_already_stopped() {
        let token = StopToken::default();
        token.stop();

        tokio::time::timeout(WAKE_TIMEOUT, token.stopped())
            .await
            .expect("returns at once");
        assert!(token.is_stopped());
        assert!(!token.sleep(Duration::from_secs(60)));
    }
}
