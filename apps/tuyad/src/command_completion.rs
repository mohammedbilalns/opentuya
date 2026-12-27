//! Atomic completion of all target results and observations for a device.

use crate::backend::{DaemonCore, now_ms};
use crate::command_request::ReservedCommand;
use crate::dp_observe::record_observed_dps;
use crate::dp_write::{CommandError, DeviceTargets, internal_error};
use crate::lan::{ObservedDp, WriteOutcome};
use rusqlite::TransactionBehavior;
use serde_json::{Value, json};
use tuya_domain::ChannelId;
use tuya_ipc::ErrorCode;
use tuya_storage::StoredCommandStatus;
use tuya_storage::command_requests::{self, TargetCompletion};

#[derive(Default)]
pub(super) struct DeviceCompletion {
    pub(super) targets: Vec<(ChannelId, ChannelCompletion)>,
    pub(super) observed: Vec<ObservedDp>,
}

impl DeviceCompletion {
    pub(super) fn rejected(device: &DeviceTargets, error: CommandError) -> Self {
        Self {
            targets: device
                .channels
                .iter()
                .cloned()
                .map(|channel| (channel, ChannelCompletion::rejected(error.clone())))
                .collect(),
            observed: Vec::new(),
        }
    }
}

pub(super) struct ChannelCompletion {
    status: StoredCommandStatus,
    wire_status: &'static str,
    detail: String,
    error_code: Option<ErrorCode>,
}

impl ChannelCompletion {
    pub(super) fn rejected((code, detail): CommandError) -> Self {
        let status = if code == ErrorCode::Forbidden {
            StoredCommandStatus::Cancelled
        } else {
            StoredCommandStatus::Failed
        };
        let wire_status = if code == ErrorCode::Offline {
            "unavailable"
        } else {
            "failed"
        };
        Self {
            status,
            wire_status,
            detail,
            error_code: Some(code),
        }
    }

    pub(super) fn from_lan(outcome: WriteOutcome) -> Self {
        let (status, detail) = match outcome {
            WriteOutcome::Confirmed => (
                StoredCommandStatus::Confirmed,
                "matching report confirmed".to_owned(),
            ),
            WriteOutcome::Failed { reason } => (StoredCommandStatus::Failed, reason),
            WriteOutcome::Unknown { reason } => (StoredCommandStatus::Unknown, reason),
            WriteOutcome::Unavailable { reason } => {
                return Self::rejected((ErrorCode::Offline, reason));
            }
        };
        Self {
            status,
            wire_status: status.as_str(),
            detail,
            error_code: None,
        }
    }

    fn to_json(&self) -> Value {
        let mut result = json!({ "status": self.wire_status, "detail": self.detail });
        if let Some(code) = self.error_code {
            result["code"] = json!(code.as_str());
        }
        result
    }
}

pub(super) fn persist_device(
    core: &mut DaemonCore,
    command: &ReservedCommand,
    device_id: &str,
    completion: DeviceCompletion,
) -> Result<(), CommandError> {
    let key = command.key();
    let now = now_ms();
    let tx = core
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(internal_error)?;
    record_observed_dps(&tx, key.home_id, device_id, &completion.observed)
        .map_err(internal_error)?;
    for (channel, result) in completion.targets {
        command_requests::finish_target(
            &tx,
            key,
            TargetCompletion {
                channel_id: channel.as_str(),
                command_id: &command.channel_command_id(&channel),
                status: result.status,
                audit_outcome: result.wire_status,
                result_json: &result.to_json().to_string(),
            },
            now,
        )
        .map_err(internal_error)?;
    }
    command_requests::finish_request_if_complete(&tx, key, now).map_err(internal_error)?;
    tx.commit().map_err(internal_error)?;
    if !completion.observed.is_empty() {
        core.publish_home(key.home_id);
    }
    Ok(())
}
