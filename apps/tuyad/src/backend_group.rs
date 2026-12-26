use crate::backend::{RealDaemon, ok_frame};
use crate::{dp_write, lan};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use tuya_ipc::{ErrorCode, IpcRequest, error_frame};

struct GroupEntry {
    channel_id: String,
    status: &'static str,
    detail: String,
}

struct PendingChannel {
    index: usize,
    channel_id: String,
    request_id: String,
    lan_dp: u16,
}

struct PendingDevice {
    device_id: String,
    vendor_id: String,
    addr: String,
    protocol: Option<String>,
    local_key: Vec<u8>,
    channels: Vec<PendingChannel>,
}

impl RealDaemon {
    pub(crate) async fn op_group_set(&self, req: &IpcRequest) -> Value {
        let Some(home_id) = req.home.as_deref() else {
            return error_frame(Some(&req.id), ErrorCode::InvalidValue, "home is required");
        };
        let Some(group_id) = req.group.as_deref() else {
            return error_frame(Some(&req.id), ErrorCode::InvalidValue, "group is required");
        };
        let Some(desired) = req.value else {
            return error_frame(
                Some(&req.id),
                ErrorCode::InvalidValue,
                "boolean value is required",
            );
        };
        let channels = {
            let Ok(core) = self.core.lock() else {
                return error_frame(Some(&req.id), ErrorCode::InternalError, "lock poisoned");
            };
            let Ok(home) = tuya_domain::HomeId::new(home_id.to_owned()) else {
                return error_frame(Some(&req.id), ErrorCode::InvalidValue, "invalid home id");
            };
            match tuya_storage::list_group_channels(&core.conn, &home, group_id) {
                Ok(list) => list,
                Err(err) => {
                    return error_frame(Some(&req.id), ErrorCode::NotFound, err.to_string());
                }
            }
        };
        let prepared = {
            let Ok(core) = self.core.lock() else {
                return error_frame(Some(&req.id), ErrorCode::InternalError, "lock poisoned");
            };
            channels
                .iter()
                .map(|channel| {
                    dp_write::prepare_channel_write(&core, home_id, channel.as_str(), None)
                })
                .collect::<Vec<_>>()
        };
        let mut entries: Vec<Option<GroupEntry>> = (0..channels.len()).map(|_| None).collect();
        let mut pending: BTreeMap<String, PendingDevice> = BTreeMap::new();
        for (index, (channel, result)) in channels.into_iter().zip(prepared).enumerate() {
            let target = match result {
                Ok(target) => target,
                Err((code, detail)) => {
                    entries[index] = Some(GroupEntry {
                        channel_id: channel.as_str().to_owned(),
                        status: if code == ErrorCode::Offline {
                            "unavailable"
                        } else {
                            "failed"
                        },
                        detail,
                    });
                    continue;
                }
            };
            let local_key = match tuya_storage::SecretStore::get(
                self.secret_store.as_ref(),
                &tuya_storage::SecretRef::from_stored(&target.key_ref),
            ) {
                Ok(Some(key)) => key.transport_bytes(),
                Ok(None) => {
                    entries[index] = Some(GroupEntry {
                        channel_id: channel.as_str().to_owned(),
                        status: "failed",
                        detail: "credential missing from OS keyring".to_owned(),
                    });
                    continue;
                }
                Err(err) => {
                    entries[index] = Some(GroupEntry {
                        channel_id: channel.as_str().to_owned(),
                        status: "failed",
                        detail: format!("keyring locked or unavailable: {err:?}"),
                    });
                    continue;
                }
            };
            let device = pending
                .entry(target.device_id.clone())
                .or_insert_with(|| PendingDevice {
                    device_id: target.device_id.clone(),
                    vendor_id: target.vendor_id.clone(),
                    addr: target.addr.clone(),
                    protocol: target.protocol.clone(),
                    local_key,
                    channels: Vec::new(),
                });
            device.channels.push(PendingChannel {
                index,
                channel_id: channel.as_str().to_owned(),
                request_id: format!("{}_{index}", req.id),
                lan_dp: target.lan_dp,
            });
        }

        // One control frame per physical device; independent devices run concurrently.
        let mut tasks = tokio::task::JoinSet::new();
        for device in pending.into_values() {
            let pool = self.lan_pool.clone();
            let home = home_id.to_owned();
            tasks.spawn(async move {
                let device_key = format!("{home}:{}", device.device_id);
                let targets = device
                    .channels
                    .iter()
                    .map(|channel| (channel.lan_dp, desired))
                    .collect::<Vec<_>>();
                let outcomes = lan::write_and_confirm_bools(
                    &pool,
                    lan::LanEndpoint {
                        device_key: &device_key,
                        vendor_id: &device.vendor_id,
                        addr: &device.addr,
                        protocol: device.protocol.as_deref(),
                        local_key: &device.local_key,
                    },
                    &targets,
                )
                .await;
                (device, outcomes)
            });
        }
        let mut completed = Vec::new();
        while let Some(joined) = tasks.join_next().await {
            match joined {
                Ok(pair) => completed.push(pair),
                Err(err) => {
                    tasks.abort_all();
                    return error_frame(
                        Some(&req.id),
                        ErrorCode::InternalError,
                        format!("group write task failed: {err}"),
                    );
                }
            }
        }
        let Ok(mut core) = self.core.lock() else {
            return error_frame(Some(&req.id), ErrorCode::InternalError, "lock poisoned");
        };
        for (device, outcomes) in completed {
            for (channel, outcome) in device.channels.into_iter().zip(outcomes) {
                if let lan::WriteOutcome::Unavailable { reason } = &outcome {
                    entries[channel.index] = Some(GroupEntry {
                        channel_id: channel.channel_id,
                        status: "unavailable",
                        detail: reason.clone(),
                    });
                    continue;
                }
                let response = dp_write::finish_channel_write(
                    &mut core,
                    &channel.request_id,
                    home_id,
                    &device.device_id,
                    &channel.channel_id,
                    desired,
                    &outcome,
                );
                let status = match response.get("status").and_then(Value::as_str) {
                    Some("confirmed") => "confirmed",
                    Some("unknown") => "unknown",
                    _ => "failed",
                };
                let detail = response
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("no detail")
                    .to_owned();
                entries[channel.index] = Some(GroupEntry {
                    channel_id: channel.channel_id,
                    status,
                    detail,
                });
            }
        }
        let mut confirmed = Vec::new();
        let mut unavailable = Vec::new();
        let mut failed = Vec::new();
        let mut unknown = Vec::new();
        for entry in entries.into_iter().flatten() {
            let result = json!({
                "channel_id": entry.channel_id,
                "status": entry.status,
                "detail": entry.detail,
            });
            match entry.status {
                "confirmed" => confirmed.push(result),
                "unavailable" => unavailable.push(result),
                "unknown" => unknown.push(result),
                _ => failed.push(result),
            }
        }
        ok_frame(
            &req.id,
            json!({
                "group": group_id,
                "confirmed": confirmed,
                "unavailable": unavailable,
                "failed": failed,
                "unknown": unknown,
            }),
        )
    }
}
