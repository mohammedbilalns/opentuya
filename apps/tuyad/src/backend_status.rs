use crate::backend::RealDaemon;
use crate::{dp_observe, lan, ops_core};
use serde_json::Value;
use tuya_ipc::{ErrorCode, IpcRequest, error_frame};

impl RealDaemon {
    pub(crate) async fn op_status(&self, req: &IpcRequest) -> Value {
        let targets = {
            let Ok(core) = self.core.lock() else {
                return error_frame(Some(&req.id), ErrorCode::InternalError, "lock poisoned");
            };
            let home_id = ops_core::selected_home_id(&core, req);
            dp_observe::list_probe_targets(&core, &home_id)
        };

        let mut tasks = tokio::task::JoinSet::new();
        for target in targets {
            let local_key = match tuya_storage::SecretStore::get(
                self.secret_store.as_ref(),
                &tuya_storage::SecretRef::from_stored(&target.key_ref),
            ) {
                Ok(Some(key)) => key.transport_bytes(),
                Ok(None) | Err(_) => continue,
            };
            let pool = self.lan_pool.clone();
            tasks.spawn(async move {
                let device_key = format!("{}:{}", target.home_id, target.device_id);
                let result = lan::probe_device_dps_if_idle(
                    &pool,
                    lan::LanEndpoint {
                        device_key: &device_key,
                        vendor_id: &target.vendor_id,
                        addr: &target.addr,
                        protocol: target.protocol.as_deref(),
                        local_key: &local_key,
                    },
                )
                .await;
                (target.home_id, target.device_id, result)
            });
        }

        let mut observed = Vec::new();
        while let Some(joined) = tasks.join_next().await {
            if let Ok((home_id, device_id, Ok(Some(dps)))) = joined {
                observed.push((home_id, device_id, dps));
            }
        }
        let Ok(mut core) = self.core.lock() else {
            return error_frame(Some(&req.id), ErrorCode::InternalError, "lock poisoned");
        };
        for (home_id, device_id, dps) in observed {
            dp_observe::record_observed_dps(&mut core, &home_id, &device_id, &dps);
        }
        ops_core::ui_snapshot(&core, req)
    }
}
