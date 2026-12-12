//! Groups a run's log lines so the UI gets at most one batch per interval, however fast the
//! script logs.

use std::time::{Duration, Instant};

pub const LOG_EMIT_INTERVAL: Duration = Duration::from_millis(100);

/// What to do after a line was added.
#[derive(Debug, PartialEq)]
pub enum LogBatchStep<T> {
    /// Send these lines now.
    Send(Vec<T>),
    /// Flush after this delay; no flush was pending yet.
    FlushAfter(Duration),
    /// A flush is already pending and will carry the line.
    Wait,
}

pub struct LogBatch<T> {
    lines: Vec<T>,
    last_sent: Option<Instant>,
    flush_pending: bool,
}

impl<T> Default for LogBatch<T> {
    fn default() -> Self {
        Self {
            lines: Vec::new(),
            last_sent: None,
            flush_pending: false,
        }
    }
}

impl<T> LogBatch<T> {
    pub fn push(&mut self, line: T, now: Instant) -> LogBatchStep<T> {
        self.lines.push(line);
        if self.flush_pending {
            return LogBatchStep::Wait;
        }
        let since_sent = self
            .last_sent
            .map_or(LOG_EMIT_INTERVAL, |last| now.duration_since(last));
        if since_sent >= LOG_EMIT_INTERVAL {
            return LogBatchStep::Send(self.take(now));
        }
        self.flush_pending = true;
        LogBatchStep::FlushAfter(LOG_EMIT_INTERVAL - since_sent)
    }

    /// Everything held, for a pending flush or the end of the run. Empty when nothing is held.
    pub fn flush(&mut self, now: Instant) -> Vec<T> {
        self.flush_pending = false;
        if self.lines.is_empty() {
            return Vec::new();
        }
        self.take(now)
    }

    fn take(&mut self, now: Instant) -> Vec<T> {
        self.last_sent = Some(now);
        std::mem::take(&mut self.lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LATER: Duration = Duration::from_millis(30);

    #[test]
    fn sends_the_first_line_at_once() {
        let mut batch = LogBatch::default();
        assert_eq!(batch.push(1, Instant::now()), LogBatchStep::Send(vec![1]));
    }

    #[test]
    fn holds_lines_that_follow_quickly_until_one_flush() {
        let start = Instant::now();
        let mut batch = LogBatch::default();
        batch.push(1, start);

        assert_eq!(
            batch.push(2, start + LATER),
            LogBatchStep::FlushAfter(LOG_EMIT_INTERVAL - LATER)
        );
        assert_eq!(batch.push(3, start + LATER), LogBatchStep::Wait);
        assert_eq!(batch.flush(start + LOG_EMIT_INTERVAL), vec![2, 3]);
    }

    #[test]
    fn a_flood_of_lines_sends_one_batch_per_interval() {
        let start = Instant::now();
        let mut batch = LogBatch::default();
        let mut sends = 0;
        let mut flushes = 0;
        for millis in 0..1000 {
            let now = start + Duration::from_millis(millis);
            match batch.push(millis, now) {
                LogBatchStep::Send(_) => sends += 1,
                LogBatchStep::FlushAfter(delay) => {
                    flushes += 1;
                    assert!(delay <= LOG_EMIT_INTERVAL);
                }
                LogBatchStep::Wait => {}
            }
            if millis % 100 == 99 {
                batch.flush(now);
            }
        }

        assert_eq!(sends, 1);
        assert!(flushes <= 10, "{flushes}");
    }

    #[test]
    fn sends_at_once_again_after_a_quiet_interval() {
        let start = Instant::now();
        let mut batch = LogBatch::default();
        batch.push(1, start);

        assert_eq!(
            batch.push(2, start + LOG_EMIT_INTERVAL),
            LogBatchStep::Send(vec![2])
        );
    }

    #[test]
    fn flushing_nothing_sends_nothing() {
        let mut batch: LogBatch<u32> = LogBatch::default();
        assert!(batch.flush(Instant::now()).is_empty());
    }
}
