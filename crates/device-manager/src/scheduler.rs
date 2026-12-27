//! Admission for asynchronous device work. A permit covers validation through
//! observation commit, including the gap after the transport releases its socket.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tuya_domain::{DeviceId, HomeId};

struct Lane {
    available: Arc<Semaphore>,
    capacity: Arc<Semaphore>,
}

/// One active operation per physical device, plus a bounded FIFO of foreground requests.
pub struct DeviceScheduler {
    lanes: Mutex<HashMap<(HomeId, DeviceId), Weak<Lane>>>,
    queue_limit: usize,
}

/// Releasing this permit or cancelling a waiter immediately restores capacity.
pub struct DevicePermit {
    _active: OwnedSemaphorePermit,
    _capacity: OwnedSemaphorePermit,
    _lane: Arc<Lane>,
}

impl DeviceScheduler {
    pub fn new(queue_limit: usize) -> Self {
        Self {
            lanes: Mutex::default(),
            queue_limit: queue_limit.min(Semaphore::MAX_PERMITS - 1),
        }
    }

    fn lane(&self, home: HomeId, device: DeviceId) -> Option<Arc<Lane>> {
        let mut lanes = self.lanes.lock().ok()?;
        let key = (home, device);
        if let Some(lane) = lanes.get(&key).and_then(Weak::upgrade) {
            return Some(lane);
        }
        lanes.retain(|_, lane| lane.strong_count() > 0);
        let lane = Arc::new(Lane {
            available: Arc::new(Semaphore::new(1)),
            capacity: Arc::new(Semaphore::new(self.queue_limit + 1)),
        });
        lanes.insert(key, Arc::downgrade(&lane));
        Some(lane)
    }

    /// Reject excess requests immediately. The caller sets its own queue deadline.
    pub async fn acquire(&self, home: HomeId, device: DeviceId) -> Option<DevicePermit> {
        let lane = self.lane(home, device)?;
        let capacity = lane.capacity.clone().try_acquire_owned().ok()?;
        let active = lane.available.clone().acquire_owned().await.ok()?;
        Some(DevicePermit {
            _active: active,
            _capacity: capacity,
            _lane: lane,
        })
    }

    /// Opportunistic refresh must never queue behind a command.
    pub fn try_idle(&self, home: HomeId, device: DeviceId) -> Option<DevicePermit> {
        let lane = self.lane(home, device)?;
        let capacity = lane.capacity.clone().try_acquire_owned().ok()?;
        let active = lane.available.clone().try_acquire_owned().ok()?;
        Some(DevicePermit {
            _active: active,
            _capacity: capacity,
            _lane: lane,
        })
    }
}
