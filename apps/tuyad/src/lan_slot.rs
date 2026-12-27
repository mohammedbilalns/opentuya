//! A socket leaves the cache for the duration of an operation. The short cache
//! lock is never held across I/O. Cancellation discards the unfinished session.

use crate::lan_session::CachedConn;
use std::sync::Mutex;
use tokio::sync::{Semaphore, SemaphorePermit};

pub(crate) struct DeviceSlot {
    available: Semaphore,
    cached: Mutex<Option<CachedConn>>,
}

impl Default for DeviceSlot {
    fn default() -> Self {
        Self {
            available: Semaphore::new(1),
            cached: Mutex::default(),
        }
    }
}

impl DeviceSlot {
    pub(crate) async fn checkout(&self) -> Option<Session<'_>> {
        self.take(self.available.acquire().await.ok()?)
    }

    pub(crate) fn try_checkout(&self) -> Option<Session<'_>> {
        self.take(self.available.try_acquire().ok()?)
    }

    fn take<'a>(&'a self, permit: SemaphorePermit<'a>) -> Option<Session<'a>> {
        let connection = self.cached.lock().ok()?.take();
        Some(Session {
            connection,
            slot: self,
            _permit: permit,
        })
    }
}

pub(crate) struct Session<'a> {
    pub(crate) connection: Option<CachedConn>,
    slot: &'a DeviceSlot,
    _permit: SemaphorePermit<'a>,
}

impl Session<'_> {
    pub(crate) fn recycle(self) {
        if let Ok(mut cached) = self.slot.cached.lock() {
            *cached = self.connection;
        }
    }
}
