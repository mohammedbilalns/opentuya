//! Device connection lookups and observed DP persistence.

use crate::backend::{DaemonCore, now_ms, ok_frame};
use crate::lan::ObservedDp;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use tuya_ipc::ErrorCode;

pub type DeviceConnInfo = (String, String, Option<String>, Option<String>);

#[derive(Debug, Clone)]
pub struct DeviceProbeTarget {
    pub home_id: String,
    pub device_id: String,
    pub vendor_id: String,
    pub addr: String,
    pub protocol: Option<String>,
    pub key_ref: String,
}

pub fn list_probe_targets(core: &DaemonCore, home_id: &str) -> Vec<DeviceProbeTarget> {
    let Ok(mut stmt) = core.conn.prepare(
        "SELECT id, vendor_id, host_hint, protocol, key_ref
         FROM devices
         WHERE home_id = ?1
           AND host_hint IS NOT NULL AND trim(host_hint) <> ''
           AND key_ref IS NOT NULL AND trim(key_ref) <> ''
         ORDER BY id;",
    ) else {
        return Vec::new();
    };
    stmt.query_map([home_id], |row| {
        Ok(DeviceProbeTarget {
            home_id: home_id.to_owned(),
            device_id: row.get(0)?,
            vendor_id: row.get(1)?,
            addr: row.get(2)?,
            protocol: row.get(3)?,
            key_ref: row.get(4)?,
        })
    })
    .ok()
    .map(|rows| rows.filter_map(Result::ok).collect())
    .unwrap_or_default()
}

pub fn lookup_device_conn(
    core: &DaemonCore,
    home_id: &str,
    dev_id: &str,
) -> Result<DeviceConnInfo, (ErrorCode, String)> {
    core.conn
        .query_row(
            "SELECT vendor_id, host_hint, protocol, key_ref FROM devices WHERE home_id = ?1 AND id = ?2;",
            params![home_id, dev_id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, Option<String>>(3)?)),
        )
        .optional()
        .map_err(|e| (ErrorCode::InternalError, e.to_string()))?
        .ok_or_else(|| (ErrorCode::NotFound, "device not found".to_owned()))
        .and_then(|(vid, host, proto, kref)| {
            let addr = host.filter(|s| !s.trim().is_empty()).ok_or_else(|| {
                (ErrorCode::Offline, "device has no IP host hint; set it before probing".to_owned())
            })?;
            Ok((vid, addr, proto, kref))
        })
}

/// Persist fresh observed DPs for existing channels of one device and update `last_seen_ms`.
pub fn record_observed_dps(
    core: &mut DaemonCore,
    home_id: &str,
    device_id: &str,
    dps: &[ObservedDp],
) {
    if dps.is_empty() {
        return;
    }
    let ts = now_ms();
    let _ = core.conn.execute(
        "UPDATE devices SET last_seen_ms = ?1 WHERE home_id = ?2 AND id = ?3;",
        params![ts, home_id, device_id],
    );
    for item in dps {
        let Ok(value_json) = serde_json::to_string(&item.value) else {
            continue;
        };
        for channel_id in channel_ids_for_dp(&core.conn, home_id, device_id, item.dp) {
            upsert_lan_observation(&core.conn, home_id, &channel_id, &value_json, ts);
        }
    }
}

pub fn record_probed_dps(
    core: &mut DaemonCore,
    req_id: &str,
    home_id: &str,
    dev_id: &str,
    dps: &[ObservedDp],
) -> Value {
    let ts = now_ms();
    let _ = core.conn.execute(
        "UPDATE devices SET last_seen_ms = ?1 WHERE home_id = ?2 AND id = ?3;",
        params![ts, home_id, dev_id],
    );
    let mut recorded = Vec::new();
    for item in dps {
        let ch_id = format!("{dev_id}_dp{}", item.dp);
        let name = format!("DP {}", item.dp);
        let _ = core.conn.execute(
            "INSERT OR IGNORE INTO channels (home_id, id, device_id, name, kind, lan_dp, lan_verified, cloud_verified)
             VALUES (?1, ?2, ?3, ?4, 'unknown', ?5, 0, 0);",
            params![home_id, ch_id, dev_id, name, i64::from(item.dp)],
        );
        let Ok(value_json) = serde_json::to_string(&item.value) else {
            continue;
        };
        for channel_id in channel_ids_for_dp(&core.conn, home_id, dev_id, item.dp) {
            upsert_lan_observation(&core.conn, home_id, &channel_id, &value_json, ts);
            recorded.push(json!({ "channel_id": channel_id, "dp": item.dp, "value": item.value }));
        }
    }
    ok_frame(
        req_id,
        json!({ "dps": recorded, "note": "new DPs remain read-only until owner verifies them" }),
    )
}

fn channel_ids_for_dp(conn: &Connection, home_id: &str, device_id: &str, dp: u16) -> Vec<String> {
    let Ok(mut stmt) = conn
        .prepare("SELECT id FROM channels WHERE home_id = ?1 AND device_id = ?2 AND lan_dp = ?3;")
    else {
        return Vec::new();
    };
    stmt.query_map(params![home_id, device_id, i64::from(dp)], |r| r.get(0))
        .ok()
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
}

fn upsert_lan_observation(
    conn: &Connection,
    home_id: &str,
    channel_id: &str,
    value_json: &str,
    ts: i64,
) {
    let _ = conn.execute(
        "INSERT INTO observations (home_id, channel_id, value_json, source, revision, observed_ms)
         VALUES (?1, ?2, ?3, 'lan', 1, ?4)
         ON CONFLICT(home_id, channel_id) DO UPDATE SET
           value_json = excluded.value_json, source = 'lan',
           revision = observations.revision + 1, observed_ms = excluded.observed_ms;",
        params![home_id, channel_id, value_json, ts],
    );
}
