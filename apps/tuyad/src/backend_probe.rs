use crate::backend::{RealDaemon, error_with_id, ok_frame};
use crate::{dp_observe, lan};
use serde_json::{Value, json};
use tuya_ipc::{ErrorCode, IpcRequest, error_frame};

impl RealDaemon {
    pub(crate) async fn op_probe(&self, req: &IpcRequest) -> Value {
        let Some(home_id) = req.home.as_deref() else {
            return error_frame(Some(&req.id), ErrorCode::InvalidValue, "home is required");
        };
        let Some(device_id) = req
            .device
            .as_deref()
            .or_else(|| req.payload.as_ref()?.get("device_id")?.as_str())
        else {
            return error_frame(
                Some(&req.id),
                ErrorCode::InvalidValue,
                "device_id is required",
            );
        };
        let _refresh_permit = match self.refresh_permits.acquire().await {
            Ok(permit) => permit,
            Err(error) => {
                return error_frame(Some(&req.id), ErrorCode::InternalError, error.to_string());
            }
        };
        let lane = match self.device_lane(home_id, device_id).await {
            Ok(lane) => lane,
            Err(error) => return error_with_id(&req.id, error),
        };
        let dps = match self.read_device_dps(home_id, device_id, false).await {
            Ok(Some(dps)) => dps,
            Ok(None) => return error_frame(Some(&req.id), ErrorCode::Busy, "device is busy"),
            Err(error) => return error_with_id(&req.id, error),
        };
        let home_id = home_id.to_owned();
        let device_id = device_id.to_owned();
        let recorded = self
            .with_core(move |core| {
                let _lane = lane;
                if !core.owns_home(&home_id) {
                    return Ok(None);
                }
                let tx = core.conn.transaction()?;
                let recorded = dp_observe::record_probed_dps(&tx, &home_id, &device_id, &dps)?;
                tx.commit()?;
                core.publish_home(&home_id);
                Ok::<_, rusqlite::Error>(Some(recorded))
            })
            .await
            .and_then(|result| {
                result.map_err(|error| format!("failed to persist probed DPs: {error}"))
            });
        match recorded {
            Ok(Some(dps)) => ok_frame(
                &req.id,
                json!({
                    "dps": dps,
                    "note": "new DPs remain read-only until owner verifies them",
                }),
            ),
            Ok(None) => error_frame(Some(&req.id), ErrorCode::Forbidden, "home not available"),
            Err(error) => error_frame(Some(&req.id), ErrorCode::InternalError, error),
        }
    }

    /// Read the current endpoint and use it while the caller holds the device lane.
    pub(crate) async fn read_device_dps(
        &self,
        home_id: &str,
        device_id: &str,
        only_if_idle: bool,
    ) -> Result<Option<Vec<lan::ObservedDp>>, (ErrorCode, String)> {
        let key = format!("{home_id}:{device_id}");
        let home_id = home_id.to_owned();
        let device_id = device_id.to_owned();
        let target = self
            .with_core(move |core| {
                if !core.owns_home(&home_id) {
                    return Err((ErrorCode::Forbidden, "home not available".to_owned()));
                }
                dp_observe::lookup_device_conn(&core.conn, &home_id, &device_id)
            })
            .await
            .map_err(|error| (ErrorCode::InternalError, error))??;
        let local_key = self.device_key(target.key_ref).await?;
        let endpoint = lan::LanEndpoint {
            device_key: &key,
            vendor_id: &target.vendor_id,
            addr: &target.addr,
            protocol: target.protocol.as_deref(),
            local_key: &local_key,
        };
        if only_if_idle {
            lan::probe_device_dps_if_idle(&self.lan_pool, endpoint).await
        } else {
            lan::probe_device_dps(&self.lan_pool, endpoint)
                .await
                .map(Some)
        }
        .map_err(|error| (ErrorCode::Offline, error))
    }
}
