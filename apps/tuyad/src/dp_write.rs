//! Verified channel-write preparation and final persistence.

use crate::backend::{DaemonCore, now_ms};
use crate::dp_observe::record_observed_dps;
use crate::lan::WriteOutcome;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use tuya_domain::PropertyValue;
use tuya_ipc::{ErrorCode, error_frame};

pub struct WriteTarget {
    pub device_id: String,
    pub vendor_id: String,
    pub addr: String,
    pub protocol: Option<String>,
    pub key_ref: String,
    pub lan_dp: u16,
}

pub fn prepare_channel_write(
    core: &DaemonCore,
    home_id: &str,
    ch_id: &str,
    expected_rev: Option<u64>,
) -> Result<WriteTarget, (ErrorCode, String)> {
    let row = core.conn.query_row(
        "SELECT c.device_id, c.kind, c.lan_verified, c.lan_dp, d.vendor_id, d.host_hint, d.protocol, d.key_ref, o.revision
         FROM channels AS c
         JOIN devices AS d ON d.home_id = c.home_id AND d.id = c.device_id
         LEFT JOIN observations AS o ON o.home_id = c.home_id AND o.channel_id = c.id
         WHERE c.home_id = ?1 AND c.id = ?2;",
        params![home_id, ch_id],
        |r| Ok((
            r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)? == 1, r.get::<_, Option<i64>>(3)?,
            r.get::<_, String>(4)?, r.get::<_, Option<String>>(5)?, r.get::<_, Option<String>>(6)?,
            r.get::<_, Option<String>>(7)?, r.get::<_, Option<i64>>(8)?,
        )),
    ).optional().map_err(|e| (ErrorCode::InternalError, e.to_string()))?
     .ok_or_else(|| (ErrorCode::NotFound, "channel not found".to_owned()))?;
    let (device_id, kind, verified, dp_opt, vendor_id, host_opt, protocol, key_opt, rev_opt) = row;
    if kind != "switch" || !verified {
        return Err((
            ErrorCode::Unsupported,
            "channel is unverified or read-only".to_owned(),
        ));
    }
    if let (Some(exp), Some(actual)) = (expected_rev, rev_opt)
        && exp != u64::try_from(actual).unwrap_or(0)
    {
        return Err((
            ErrorCode::RevisionConflict,
            format!("stale revision: expected {exp}, actual {actual}"),
        ));
    }
    let dp = dp_opt
        .and_then(|d| u16::try_from(d).ok())
        .ok_or_else(|| (ErrorCode::Unsupported, "missing LAN DP".to_owned()))?;
    let addr = host_opt
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| (ErrorCode::Offline, "device missing IP host hint".to_owned()))?;
    let key_ref = key_opt.ok_or_else(|| {
        (
            ErrorCode::Forbidden,
            "device missing keyring reference".to_owned(),
        )
    })?;
    Ok(WriteTarget {
        device_id,
        vendor_id,
        addr,
        protocol,
        key_ref,
        lan_dp: dp,
    })
}

/// Record fresh observations from the write outcome and persist its command/audit status.
pub fn finish_channel_write(
    core: &mut DaemonCore,
    req_id: &str,
    home_id: &str,
    device_id: &str,
    ch_id: &str,
    desired: bool,
    outcome: &WriteOutcome,
) -> Value {
    if let WriteOutcome::Unavailable { reason } = outcome {
        return error_frame(Some(req_id), ErrorCode::Offline, reason.clone());
    }
    record_observed_dps(core, home_id, device_id, outcome.observed());
    let ts = now_ms();
    let desired_json =
        serde_json::to_string(&PropertyValue::Bool(desired)).unwrap_or_else(|_| "false".to_owned());
    let (status, msg) = match outcome {
        WriteOutcome::Confirmed { .. } => ("confirmed", "matching report confirmed".to_owned()),
        WriteOutcome::Failed { reason, .. } => ("failed", reason.clone()),
        WriteOutcome::Unknown { reason, .. } => ("unknown", reason.clone()),
        WriteOutcome::Unavailable { reason } => ("unknown", reason.clone()),
    };
    let _ = core.conn.execute(
        "INSERT OR REPLACE INTO commands (home_id, actor_id, request_id, channel_id, desired_json, status, created_ms, finished_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7);",
        params![home_id, core.owner_id, req_id, ch_id, desired_json, status, ts],
    );
    let _ = core.conn.execute(
        "INSERT INTO audit_events (home_id, actor_id, action, target_id, outcome, created_ms)
         VALUES (?1, ?2, 'channel.set', ?3, ?4, ?5);",
        params![home_id, core.owner_id, ch_id, status, ts],
    );
    json!({ "v": 1, "event": "ok", "id": req_id, "status": status, "message": msg })
}
