//! Bounded foreground admission and credentials outside the SQLite worker.

use crate::backend::{DaemonCore, RealDaemon};
use std::time::{Duration, Instant};
use tokio::time::timeout;
use tuya_device_manager::DevicePermit;
use tuya_domain::{DeviceId, HomeId};
use tuya_ipc::ErrorCode;
use tuya_storage::SecretRef;

type OperationError = (ErrorCode, String);

impl RealDaemon {
    pub(crate) async fn with_core<T: Send + 'static>(
        &self,
        op: impl FnOnce(&mut DaemonCore) -> T + Send + 'static,
    ) -> Result<T, String> {
        let snapshots = self.snapshots.clone();
        let start = Instant::now();
        let result = self
            .worker
            .execute(move |core| {
                let changes = core.conn.total_changes();
                let stopped = core.automation_engine.is_global_stopped();
                let accounts = core.cloud_accounts.len();
                let result = op(core);
                if core.conn.total_changes() != changes
                    || stopped != core.automation_engine.is_global_stopped()
                    || accounts != core.cloud_accounts.len()
                {
                    snapshots.clear();
                }
                result
            })
            .await
            .map_err(|err| err.to_string());
        self.metrics.database.record(start.elapsed());
        result
    }

    pub(crate) async fn device_lane(
        &self,
        home: &str,
        device: &str,
    ) -> Result<DevicePermit, OperationError> {
        let home = HomeId::new(home).map_err(|e| (ErrorCode::InvalidValue, e.to_string()))?;
        let device = DeviceId::new(device).map_err(|e| (ErrorCode::InvalidValue, e.to_string()))?;
        let start = Instant::now();
        let permit = timeout(Duration::from_secs(1), self.scheduler.acquire(home, device))
            .await
            .ok()
            .flatten();
        self.metrics.queue_wait.record(start.elapsed());
        permit.ok_or_else(|| (ErrorCode::Busy, "device queue is full or busy".to_owned()))
    }

    pub(crate) fn try_device_lane(&self, home: &str, device: &str) -> Option<DevicePermit> {
        self.scheduler
            .try_idle(HomeId::new(home).ok()?, DeviceId::new(device).ok()?)
    }

    pub(crate) async fn device_key(&self, key_ref: String) -> Result<Vec<u8>, OperationError> {
        let store = self.secret_store.clone();
        let permits = self.keyring_permits.clone();
        timeout(Duration::from_secs(2), async move {
            let permit = permits
                .acquire_owned()
                .await
                .map_err(|_| (ErrorCode::Busy, "keyring worker closed".to_owned()))?;
            tokio::task::spawn_blocking(move || {
                // Keep the permit until the OS call exits, even if its caller timed out.
                let _permit = permit;
                match store.get(&SecretRef::from_stored(key_ref)) {
                    Ok(Some(key)) => Ok(key.transport_bytes()),
                    Ok(None) => Err((
                        ErrorCode::Forbidden,
                        "credential missing from OS keyring".to_owned(),
                    )),
                    Err(_) => Err((
                        ErrorCode::Forbidden,
                        "keyring locked or unavailable".to_owned(),
                    )),
                }
            })
            .await
            .map_err(|_| (ErrorCode::InternalError, "keyring task failed".to_owned()))?
        })
        .await
        .map_err(|_| (ErrorCode::Busy, "keyring timed out".to_owned()))?
    }
}
