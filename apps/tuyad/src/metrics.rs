//! Process-local aggregate timings. No identifiers, observed values or payloads.

use serde_json::{Value, json};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

#[derive(Default)]
pub(crate) struct Timings {
    count: AtomicU64,
    total_us: AtomicU64,
    peak_us: AtomicU64,
}

impl Timings {
    pub(crate) fn record(&self, elapsed: Duration) {
        let micros = u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX);
        self.count.fetch_add(1, Ordering::Relaxed);
        self.total_us.fetch_add(micros, Ordering::Relaxed);
        self.peak_us.fetch_max(micros, Ordering::Relaxed);
    }

    fn summary(&self) -> Value {
        let count = self.count.load(Ordering::Relaxed);
        json!({
            "count": count,
            "mean_us": self.total_us.load(Ordering::Relaxed).checked_div(count),
            "max_us": self.peak_us.load(Ordering::Relaxed),
        })
    }
}

#[derive(Default)]
pub(crate) struct Metrics {
    pub(crate) database: Timings,
    pub(crate) commands: Timings,
    pub(crate) queue_wait: Timings,
    pub(crate) refreshes: Timings,
}

impl Metrics {
    pub(crate) fn summary(&self, queued: usize) -> Value {
        json!({
            "db_queue_depth": queued,
            "db_round_trip": self.database.summary(),
            "device_wait": self.queue_wait.summary(),
            "command_request": self.commands.summary(),
            "status_request": self.refreshes.summary(),
        })
    }
}
