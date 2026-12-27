//! The daemon shares one in-flight broadcast listener across discovery requests and homes.

use crate::lan::{self, DiscoveredUnit};
use std::future::Future;
use std::sync::Arc;
use tokio::sync::{Mutex, watch};

type ScanResult = Result<Arc<[DiscoveredUnit]>, String>;
struct Scan {
    receiver: watch::Receiver<Option<ScanResult>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Scan {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Clone, Default)]
pub(crate) struct DiscoveryScans {
    in_flight: Arc<Mutex<Option<Scan>>>,
}

impl DiscoveryScans {
    pub(crate) async fn scan(&self, seconds: u64) -> ScanResult {
        self.join_scan(async move { lan::discover_units(seconds).await.map(Arc::from) })
            .await
    }

    pub(crate) async fn join_scan(
        &self,
        work: impl Future<Output = ScanResult> + Send + 'static,
    ) -> ScanResult {
        let mut receiver = {
            let mut in_flight = self.in_flight.lock().await;
            match in_flight.as_ref() {
                Some(scan)
                    if scan.receiver.borrow().is_none() && scan.receiver.has_changed().is_ok() =>
                {
                    scan.receiver.clone()
                }
                _ => {
                    let (sender, receiver) = watch::channel(None);
                    // The first caller sets the bounded scan window. Keep it alive if that caller disconnects.
                    let task = tokio::spawn(async move {
                        sender.send_replace(Some(work.await));
                    });
                    *in_flight = Some(Scan {
                        receiver: receiver.clone(),
                        task,
                    });
                    receiver
                }
            }
        };
        let result = receiver
            .wait_for(Option::is_some)
            .await
            .map_err(|_| "LAN discovery task stopped".to_owned())?;
        result
            .as_ref()
            .cloned()
            .ok_or_else(|| "LAN discovery returned no result".to_owned())?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{future::poll_fn, task::Poll};
    use tokio::sync::oneshot;

    #[tokio::test]
    async fn dropping_daemon_cancels_an_unfinished_scan() {
        let scans = DiscoveryScans::default();
        let (release, hold) = oneshot::channel::<()>();
        let mut request = Box::pin(scans.join_scan(async move {
            let _ = hold.await;
            Ok(Arc::from([]))
        }));
        poll_fn(|context| {
            assert!(request.as_mut().poll(context).is_pending());
            Poll::Ready(())
        })
        .await;
        drop(request);
        drop(scans);
        let mut release = release;
        tokio::time::timeout(std::time::Duration::from_secs(1), release.closed())
            .await
            .expect("scan task dropped its receiver");
    }

    #[tokio::test]
    async fn concurrent_waiters_share_one_scan_even_if_its_first_waiter_disconnects() {
        let scans = DiscoveryScans::default();
        let (release, hold) = oneshot::channel();
        let mut first = Box::pin(scans.join_scan(async move {
            hold.await.expect("test releases scan");
            Ok(Arc::from([]))
        }));
        poll_fn(|context| {
            assert!(first.as_mut().poll(context).is_pending());
            Poll::Ready(())
        })
        .await;
        drop(first);
        let mut second =
            Box::pin(scans.join_scan(async { Err("started a second scan".to_owned()) }));
        poll_fn(|context| {
            assert!(second.as_mut().poll(context).is_pending());
            Poll::Ready(())
        })
        .await;
        release.send(()).expect("first scan is still active");
        assert!(second.await.expect("shared scan completes").is_empty());
        assert_eq!(
            scans
                .join_scan(async { Err("new scan".to_owned()) })
                .await
                .expect_err("new scan runs"),
            "new scan"
        );
    }
}
