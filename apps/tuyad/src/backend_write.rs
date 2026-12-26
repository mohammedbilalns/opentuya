use crate::backend::RealDaemon;
use crate::{dp_write, lan};
use serde_json::Value;
use tuya_ipc::{ErrorCode, IpcRequest, error_frame};

impl RealDaemon {
    pub(crate) async fn op_channel_set(&self, req: &IpcRequest) -> Value {
        let Some(home_id) = req.home.as_deref() else {
            return error_frame(Some(&req.id), ErrorCode::InvalidValue, "home is required");
        };
        let Some(ch_id) = req.channel.as_deref() else {
            return error_frame(
                Some(&req.id),
                ErrorCode::InvalidValue,
                "channel is required",
            );
        };
        let Some(desired) = req.value else {
            return error_frame(
                Some(&req.id),
                ErrorCode::InvalidValue,
                "boolean value is required",
            );
        };
        let prep = {
            let Ok(core) = self.core.lock() else {
                return error_frame(Some(&req.id), ErrorCode::InternalError, "lock poisoned");
            };
            dp_write::prepare_channel_write(&core, home_id, ch_id, req.expected_revision)
        };
        let target = match prep {
            Ok(t) => t,
            Err((code, msg)) => return error_frame(Some(&req.id), code, msg),
        };
        let key = match tuya_storage::SecretStore::get(
            self.secret_store.as_ref(),
            &tuya_storage::SecretRef::from_stored(&target.key_ref),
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
                    format!("keyring locked or unavailable: {err:?}"),
                );
            }
        };
        let device_key = format!("{home_id}:{}", target.device_id);
        let outcome = lan::write_and_confirm_bool(
            &self.lan_pool,
            lan::LanEndpoint {
                device_key: &device_key,
                vendor_id: &target.vendor_id,
                addr: &target.addr,
                protocol: target.protocol.as_deref(),
                local_key: &key,
            },
            target.lan_dp,
            desired,
        )
        .await;
        let Ok(mut core) = self.core.lock() else {
            return error_frame(Some(&req.id), ErrorCode::InternalError, "lock poisoned");
        };
        dp_write::finish_channel_write(
            &mut core,
            &req.id,
            home_id,
            &target.device_id,
            ch_id,
            desired,
            &outcome,
        )
    }
}
