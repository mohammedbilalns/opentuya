//! Async automation execution dispatching live actions through the authorized command path.

use crate::backend::{RealDaemon, now_ms, ok_frame};
use crate::command_request::{CommandRequest, CommandTarget};
use crate::ops_core::selected_home_id;
use serde_json::{Value, json};
use tuya_automation::{
    ActionOutcome, ActionResult, AutomationError, ExecutionRequest, PreparedRun, RunRecord,
};
use tuya_domain::{HomeId, MAX_ID_LEN, PropertyValue};
use tuya_ipc::{ErrorCode, IpcRequest, PROTOCOL_VERSION, error_frame};

impl RealDaemon {
    pub(crate) async fn op_automation_run(&self, req: &IpcRequest) -> Value {
        let Some(automation_id) = req
            .payload
            .as_ref()
            .and_then(|p| p.get("automation_id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
        else {
            return error_frame(
                Some(&req.id),
                ErrorCode::InvalidValue,
                "automation_id required",
            );
        };
        let dry_run = req
            .payload
            .as_ref()
            .and_then(|p| p.get("dry_run"))
            .and_then(Value::as_bool)
            .unwrap_or(true);

        let request = req.clone();
        let auto_id = automation_id.clone();
        let prepared = self
            .with_core(move |core| {
                let home_raw = selected_home_id(core, &request);
                if !core.owns_home(&home_raw) {
                    return Err((ErrorCode::Forbidden, "home not available".to_owned()));
                }
                let home_id =
                    HomeId::new(home_raw).map_err(|e| (ErrorCode::InvalidValue, e.to_string()))?;
                let run_req = ExecutionRequest {
                    home_id,
                    automation_id: auto_id,
                    occurrence_key: request.id.clone(),
                    now_ms: now_ms(),
                    chain_depth: 0,
                    dry_run,
                };
                let state = core
                    .automation_engine
                    .prepare_run(&core.conn, &run_req)
                    .map_err(map_automation_error)?;
                Ok((run_req, state))
            })
            .await;

        let (run_req, state) = match prepared {
            Ok(Ok(pair)) => pair,
            Ok(Err((code, msg))) => return error_frame(Some(&req.id), code, msg),
            Err(err) => return error_frame(Some(&req.id), ErrorCode::InternalError, err),
        };
        let auto = match state {
            PreparedRun::Finished(record) => return ok_frame(&req.id, run_json(&record)),
            PreparedRun::Ready(auto) => auto,
        };

        // Finish and release reserved queue capacity even if the IPC client disconnects mid-run.
        let daemon = self.clone();
        let req_id = req.id.clone();
        let task = tokio::spawn(async move {
            let mut results = Vec::with_capacity(auto.actions.len());
            for (position, action) in auto.actions.iter().enumerate() {
                let (outcome, detail) = match action.desired {
                    PropertyValue::Bool(desired) => {
                        let action_req = IpcRequest {
                            v: PROTOCOL_VERSION,
                            id: action_request_id(&req_id, position),
                            op: "channel.set".to_owned(),
                            home: Some(run_req.home_id.as_str().to_owned()),
                            device: None,
                            channel: Some(action.channel_id.as_str().to_owned()),
                            group: None,
                            value: Some(desired),
                            expected_revision: None,
                            since_cursor: None,
                            instance_id: None,
                            payload: None,
                        };
                        match CommandRequest::parse(
                            &action_req,
                            CommandTarget::Channel(action.channel_id.clone()),
                        ) {
                            Ok(cmd) => match daemon.execute_command(cmd).await {
                                Ok(resp) => outcome_from_command_frame(&resp),
                                Err((_, msg)) => (ActionOutcome::Failed, msg),
                            },
                            Err((_, msg)) => (ActionOutcome::Failed, msg),
                        }
                    }
                    _ => (
                        ActionOutcome::Failed,
                        "only boolean switch actions are supported".to_owned(),
                    ),
                };
                results.push(ActionResult {
                    position,
                    channel_id: action.channel_id.clone(),
                    desired: action.desired.clone(),
                    outcome,
                    detail,
                });
            }
            let reserved = auto.actions.len();
            daemon
                .with_core(move |core| {
                    core.automation_engine
                        .finish_run(&core.conn, &run_req, reserved, results)
                        .map_err(map_automation_error)
                })
                .await
                .map_err(|e| (ErrorCode::InternalError, e))
                .and_then(|res| res)
        });

        match task.await {
            Ok(Ok(record)) => ok_frame(&req.id, run_json(&record)),
            Ok(Err((code, msg))) => error_frame(Some(&req.id), code, msg),
            Err(err) => error_frame(Some(&req.id), ErrorCode::InternalError, err.to_string()),
        }
    }
}

fn outcome_from_command_frame(resp: &Value) -> (ActionOutcome, String) {
    let message = resp
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if resp.get("event").and_then(Value::as_str) == Some("error") {
        return (ActionOutcome::Failed, message);
    }
    match resp.get("status").and_then(Value::as_str) {
        Some("confirmed") => (ActionOutcome::Confirmed, message),
        Some("unknown") => (ActionOutcome::Unknown, message),
        _ => (ActionOutcome::Failed, message),
    }
}

fn action_request_id(parent_id: &str, position: usize) -> String {
    let suffix = format!("_a{position}");
    let sanitized: String = parent_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    let max_prefix = MAX_ID_LEN.saturating_sub(5 + suffix.len());
    if !sanitized.is_empty() && sanitized.len() == parent_id.len() && sanitized.len() <= max_prefix
    {
        return format!("auto_{sanitized}{suffix}");
    }
    // FNV-1a keeps arbitrary caller IDs deterministic, unique, and within RequestId rules.
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in parent_id.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("auto_{hash:016x}{suffix}")
}

fn run_json(run: &RunRecord) -> Value {
    json!({
        "run_id": run.id,
        "status": format!("{:?}", run.status),
        "dry_run": run.dry_run,
        "detail": run.detail,
        "results": run.results,
    })
}

fn map_automation_error(err: AutomationError) -> (ErrorCode, String) {
    let code = match err {
        AutomationError::NotFound(_) => ErrorCode::NotFound,
        AutomationError::GlobalStopActive | AutomationError::QueueFull { .. } => ErrorCode::Busy,
        AutomationError::CreatorUnauthorized { .. } => ErrorCode::Forbidden,
        AutomationError::Storage(_) | AutomationError::Serialization(_) => ErrorCode::InternalError,
        _ => ErrorCode::InvalidValue,
    };
    (code, err.to_string())
}

#[cfg(test)]
#[path = "backend_automation_tests.rs"]
mod tests;
