use crate::backend::{RealDaemon, error_with_id};
use crate::{dp_observe, lan};
use serde_json::Value;
use tuya_ipc::{ErrorCode, IpcRequest, error_frame};

impl RealDaemon {
    pub(crate) async fn op_probe(&self, req: &IpcRequest) -> Value {
        let Some(home_id) = req.home.as_deref() else {
            return error_frame(Some(&req.id), ErrorCode::InvalidValue, "home is required");
        };
        let Some(dev_id) = req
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
        let lookup = {
            let Ok(core) = self.core.lock() else {
                return error_frame(Some(&req.id), ErrorCode::InternalError, "lock poisoned");
            };
            dp_observe::lookup_device_conn(&core, home_id, dev_id)
        };
        let (vendor_id, addr, proto, key_ref) = match lookup {
            Ok(tuple) => tuple,
            Err(frame) => return error_with_id(&req.id, frame),
        };
        let Some(key_ref) = key_ref else {
            return error_frame(
                Some(&req.id),
                ErrorCode::Forbidden,
                "device has no stored keyring reference",
            );
        };
        let local_key = match tuya_storage::SecretStore::get(
            self.secret_store.as_ref(),
            &tuya_storage::SecretRef::from_stored(&key_ref),
        ) {
            Ok(Some(k)) => k.transport_bytes(),
            Ok(None) => {
                return error_frame(
                    Some(&req.id),
                    ErrorCode::Forbidden,
                    "credential missing from OS keyring",
                );
            }
            Err(err) => {
                return error_frame(
                    Some(&req.id),
                    ErrorCode::Forbidden,
                    format!("keyring unavailable: {err:?}"),
                );
            }
        };
        let device_key = format!("{home_id}:{dev_id}");
        match lan::probe_device_dps(
            &self.lan_pool,
            lan::LanEndpoint {
                device_key: &device_key,
                vendor_id: &vendor_id,
                addr: &addr,
                protocol: proto.as_deref(),
                local_key: &local_key,
            },
        )
        .await
        {
            Ok(dps) => {
                let Ok(mut core) = self.core.lock() else {
                    return error_frame(Some(&req.id), ErrorCode::InternalError, "lock poisoned");
                };
                dp_observe::record_probed_dps(&mut core, &req.id, home_id, dev_id, &dps)
            }
            Err(err) => error_frame(Some(&req.id), ErrorCode::Offline, err),
        }
    }
}
