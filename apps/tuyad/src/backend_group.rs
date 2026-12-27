use crate::backend::{RealDaemon, ok_frame};
use crate::command_request::CommandTarget;
use serde_json::{Value, json};
use tuya_ipc::{ErrorCode, IpcRequest, error_frame};

impl RealDaemon {
    pub(crate) async fn op_group_set(&self, req: &IpcRequest) -> Value {
        let Some(group_id) = req.group.as_ref() else {
            return error_frame(Some(&req.id), ErrorCode::InvalidValue, "group is required");
        };
        self.op_write(req, CommandTarget::Group(group_id.clone()))
            .await
    }
}

pub(crate) fn group_result(req_id: &str, group: &str, results: Vec<(String, Value)>) -> Value {
    let mut confirmed = Vec::new();
    let mut unavailable = Vec::new();
    let mut failed = Vec::new();
    let mut unknown = Vec::new();
    for (channel, result) in results {
        let entry = json!({
            "channel_id": channel,
            "status": result["status"],
            "detail": result["detail"],
        });
        match result["status"].as_str() {
            Some("confirmed") => confirmed.push(entry),
            Some("unavailable") => unavailable.push(entry),
            Some("unknown") => unknown.push(entry),
            _ => failed.push(entry),
        }
    }
    ok_frame(
        req_id,
        json!({
            "group": group,
            "confirmed": confirmed,
            "unavailable": unavailable,
            "failed": failed,
            "unknown": unknown,
        }),
    )
}
