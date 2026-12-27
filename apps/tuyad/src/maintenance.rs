//! Bound sensitive preview lifetimes and retire historical records in small batches.

use crate::backend::{RealDaemon, now_ms};
use std::collections::VecDeque;
use std::io::{self, Write};
use std::time::{Duration, Instant};
use tokio::sync::watch;
use tuya_storage::{ImportBatch, retention::prune_history};

const MAX_PREVIEWS: usize = 8;
const PREVIEW_TTL: Duration = Duration::from_secs(600);

#[derive(Default)]
pub(crate) struct ImportPreviews(VecDeque<(Instant, String, ImportBatch)>);

impl ImportPreviews {
    pub(crate) fn insert(&mut self, token: String, batch: ImportBatch) {
        self.expire(Instant::now());
        if self.0.len() == MAX_PREVIEWS {
            self.0.pop_front();
        }
        self.0.push_back((Instant::now(), token, batch));
    }

    pub(crate) fn remove(&mut self, token: &str) -> Option<ImportBatch> {
        self.expire(Instant::now());
        let index = self.0.iter().position(|(_, key, _)| key == token)?;
        self.0.remove(index).map(|(_, _, batch)| batch)
    }

    fn expire(&mut self, now: Instant) {
        self.0
            .retain(|(created, _, _)| now.duration_since(*created) < PREVIEW_TTL);
    }
}

pub(crate) async fn run(daemon: RealDaemon, mut shutdown: watch::Receiver<bool>) {
    let mut interval = tokio::time::interval(Duration::from_secs(60));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = shutdown.changed() => break,
            _ = interval.tick() => {
                let result = daemon.with_core(|core| {
                    core.pending_imports.expire(Instant::now());
                    prune_history(&mut core.conn, now_ms())
                }).await;
                if !matches!(result, Ok(Ok(()))) {
                    let _ = writeln!(io::stderr().lock(), "history cleanup failed, retrying next minute");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_are_bounded_single_use_and_expire_when_idle() {
        let mut previews = ImportPreviews::default();
        for i in 0..=MAX_PREVIEWS {
            previews.insert(
                i.to_string(),
                tuya_storage::parse_tinytuya_export("[]").expect("empty preview"),
            );
        }
        assert!(previews.remove("0").is_none());
        assert!(previews.remove("1").is_some());
        assert!(previews.remove("1").is_none());
        previews.expire(Instant::now() + PREVIEW_TTL);
        assert!(previews.0.is_empty());
    }
}
