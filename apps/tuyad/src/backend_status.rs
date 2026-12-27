use crate::backend::RealDaemon;
use crate::{dp_observe, ops_core};
use serde_json::Value;
use std::future::Future;
use tokio::task::JoinSet;
use tuya_ipc::{ErrorCode, IpcRequest, error_frame};

pub(crate) const MAX_CONCURRENT_REFRESHES: usize = 8;

impl RealDaemon {
    pub(crate) async fn op_status(&self, req: &IpcRequest) -> Value {
        let request = req.clone();
        let selection = self
            .with_core(move |core| {
                let home_id = ops_core::selected_home_id(core, &request);
                if !core.owns_home(&home_id) {
                    return Err((ErrorCode::Forbidden, "home not available".to_owned()));
                }
                let devices = dp_observe::list_probe_targets(&core.conn, &home_id)
                    .map_err(|error| (ErrorCode::InternalError, error.to_string()))?;
                Ok((home_id, devices))
            })
            .await
            .map_err(|error| (ErrorCode::InternalError, error))
            .and_then(|result| result);
        let (home_id, devices) = match selection {
            Ok(selection) => selection,
            Err((code, error)) => return error_frame(Some(&req.id), code, error),
        };

        let (known, discovered) = tokio::join!(
            run_device_refreshes(devices.into_iter().map(|device_id| {
                let daemon = self.clone();
                let home_id = home_id.clone();
                async move { daemon.refresh_device(home_id, device_id).await }
            })),
            self.auto_locate_missing_hosts(&home_id, 3),
        );
        if let Err(error) = known.and(discovered) {
            return error_frame(Some(&req.id), ErrorCode::InternalError, error);
        }

        let mut request = req.clone();
        request.home = Some(home_id);
        self.with_core(move |core| ops_core::ui_snapshot(core, &request))
            .await
            .unwrap_or_else(|error| error_frame(Some(&req.id), ErrorCode::InternalError, error))
    }

    async fn refresh_device(&self, home_id: String, device_id: String) -> Result<(), String> {
        let _refresh_permit = self
            .refresh_permits
            .acquire()
            .await
            .map_err(|error| error.to_string())?;
        let Some(lane) = self.try_device_lane(&home_id, &device_id) else {
            return Ok(());
        };
        // Read the endpoint after acquiring the device lane in case its address or key changed.
        let dps = match self.read_device_dps(&home_id, &device_id, true).await {
            Ok(Some(dps)) => dps,
            Ok(None) => return Ok(()),
            Err((ErrorCode::InternalError, error)) => return Err(error),
            Err(_) => return Ok(()),
        };
        self.with_core(move |core| {
            // A queued database job can outlive the IPC request that submitted it.
            let _lane = lane;
            if !core.owns_home(&home_id) {
                return Ok(());
            }
            let tx = core.conn.transaction()?;
            dp_observe::record_observed_dps(&tx, &home_id, &device_id, &dps)?;
            tx.commit()?;
            core.publish_home(&home_id);
            Ok::<_, rusqlite::Error>(())
        })
        .await?
        .map_err(|error| format!("failed to persist LAN status: {error}"))
    }
}

/// Bound pending jobs in each request. Each job also acquires a daemon-wide refresh permit.
pub(crate) async fn run_device_refreshes<F, T>(
    jobs: impl Iterator<Item = F>,
) -> Result<Vec<T>, String>
where
    F: Future<Output = Result<T, String>> + Send + 'static,
    T: Send + 'static,
{
    let mut jobs = jobs.fuse();
    let mut tasks = JoinSet::new();
    let mut results = Vec::new();
    let mut first_error = None;
    loop {
        while tasks.len() < MAX_CONCURRENT_REFRESHES {
            let Some(job) = jobs.next() else { break };
            tasks.spawn(job);
        }
        let Some(joined) = tasks.join_next().await else {
            break;
        };
        match joined
            .map_err(|error| error.to_string())
            .and_then(|result| result)
        {
            Ok(result) => results.push(result),
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
    }
    first_error.map_or(Ok(results), Err)
}

#[cfg(test)]
#[path = "backend_refresh_tests.rs"]
mod tests;
