//! Clock abstraction and deterministic fake clock for tests and simulation.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Monotonic millisecond clock used by adapters and tests.
pub trait Clock {
    fn now_ms(&self) -> u64;
}

/// Thread-safe manually controlled clock starting at a chosen timestamp.
#[derive(Debug, Clone)]
pub struct FakeClock {
    now_ms: Arc<AtomicU64>,
}

impl FakeClock {
    /// Create a clock fixed at `initial_ms` until advanced.
    pub fn new(initial_ms: u64) -> Self {
        Self {
            now_ms: Arc::new(AtomicU64::new(initial_ms)),
        }
    }

    /// Advance the clock by `duration`, saturating on overflow.
    pub fn advance(&self, duration: Duration) -> u64 {
        let delta = u64::try_from(duration.as_millis()).unwrap_or(u64::MAX);
        self.advance_ms(delta)
    }

    /// Advance the clock by `delta_ms`, saturating on overflow.
    pub fn advance_ms(&self, delta_ms: u64) -> u64 {
        let mut current = self.now_ms.load(Ordering::SeqCst);
        loop {
            let next = current.saturating_add(delta_ms);
            match self.now_ms.compare_exchange_weak(
                current,
                next,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => return next,
                Err(observed) => current = observed,
            }
        }
    }
}

impl Clock for FakeClock {
    fn now_ms(&self) -> u64 {
        self.now_ms.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_clock_advances_deterministically_and_saturates() {
        let clock = FakeClock::new(1_000);
        assert_eq!(clock.now_ms(), 1_000);
        assert_eq!(clock.advance(Duration::from_millis(250)), 1_250);
        assert_eq!(clock.now_ms(), 1_250);
        assert_eq!(clock.advance_ms(u64::MAX), u64::MAX);
        assert_eq!(clock.now_ms(), u64::MAX);
    }
}
