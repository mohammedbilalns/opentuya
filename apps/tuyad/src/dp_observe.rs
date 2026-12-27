//! Device connection lookups and observed DP persistence.

use crate::backend::now_ms;
use crate::lan::ObservedDp;
use rusqlite::{Connection, OptionalExtension, Result, params};
use serde_json::{Value, json};
use tuya_ipc::ErrorCode;

pub(crate) struct DeviceConnection {
    pub(crate) vendor_id: String,
    pub(crate) addr: String,
    pub(crate) protocol: Option<String>,
    pub(crate) key_ref: String,
}

pub(crate) fn list_probe_targets(conn: &Connection, home_id: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare_cached(
        "SELECT id FROM devices
         WHERE home_id = ?1
           AND host_hint IS NOT NULL AND trim(host_hint) <> ''
           AND key_ref IS NOT NULL AND trim(key_ref) <> ''
         ORDER BY id;",
    )?;
    stmt.query_map([home_id], |row| row.get(0))?.collect()
}

pub(crate) fn lookup_device_conn(
    conn: &Connection,
    home_id: &str,
    dev_id: &str,
) -> std::result::Result<DeviceConnection, (ErrorCode, String)> {
    let (vendor_id, host, protocol, key_ref) = conn
        .query_row(
            "SELECT vendor_id, host_hint, protocol, key_ref FROM devices WHERE home_id = ?1 AND id = ?2;",
            params![home_id, dev_id],
            |row| Ok((row.get(0)?, row.get::<_, Option<String>>(1)?, row.get(2)?, row.get::<_, Option<String>>(3)?)),
        )
        .optional()
        .map_err(|error| (ErrorCode::InternalError, error.to_string()))?
        .ok_or_else(|| (ErrorCode::NotFound, "device not found".to_owned()))?;
    let addr = host
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| {
            (
                ErrorCode::Offline,
                "device has no IP host hint; set it before probing".to_owned(),
            )
        })?;
    let key_ref = key_ref
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| {
            (
                ErrorCode::Forbidden,
                "device has no stored keyring reference".to_owned(),
            )
        })?;
    Ok(DeviceConnection {
        vendor_id,
        addr,
        protocol,
        key_ref,
    })
}

/// Persist fresh DPs for existing channels and update the device's last-seen time.
/// The caller owns the transaction and serializes reports for the device through commit.
pub fn record_observed_dps(
    conn: &Connection,
    home_id: &str,
    device_id: &str,
    dps: &[ObservedDp],
) -> Result<()> {
    if !dps.is_empty() {
        record_dps(conn, home_id, device_id, dps, false)?;
    }
    Ok(())
}

/// Persist a probe and register previously unseen DPs as read-only channels.
pub(crate) fn record_probed_dps(
    conn: &Connection,
    home_id: &str,
    device_id: &str,
    dps: &[ObservedDp],
) -> Result<Vec<Value>> {
    record_dps(conn, home_id, device_id, dps, true)
}

fn record_dps(
    conn: &Connection,
    home_id: &str,
    device_id: &str,
    dps: &[ObservedDp],
    register_unknown: bool,
) -> Result<Vec<Value>> {
    let ts = now_ms();
    conn.execute(
        "UPDATE devices SET last_seen_ms = ?1 WHERE home_id = ?2 AND id = ?3;",
        params![ts, home_id, device_id],
    )?;
    let mut observe = conn.prepare_cached(
        "INSERT INTO observations (home_id, channel_id, value_json, source, revision, observed_ms)
         SELECT home_id, id, ?4, 'lan', 1, ?5
         FROM channels WHERE home_id = ?1 AND device_id = ?2 AND lan_dp = ?3
         ON CONFLICT(home_id, channel_id) DO UPDATE SET
           value_json = excluded.value_json, source = 'lan',
           revision = observations.revision + 1, observed_ms = excluded.observed_ms
         RETURNING channel_id;",
    )?;
    let mut recorded = Vec::new();
    for item in dps.iter().filter(|item| item.dp > 0) {
        if register_unknown {
            conn.prepare_cached(
                "INSERT INTO channels (home_id, id, device_id, name, kind, lan_dp, lan_verified, cloud_verified)
                 VALUES (?1, ?2, ?3, ?4, 'unknown', ?5, 0, 0)
                 ON CONFLICT(home_id, device_id, lan_dp) DO NOTHING;",
            )?.execute(params![
                home_id,
                format!("{device_id}_dp{}", item.dp),
                device_id,
                format!("DP {}", item.dp),
                i64::from(item.dp),
            ])?;
        }
        let value_json = serde_json::to_string(&item.value)
            .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
        let mut rows = observe.query(params![
            home_id,
            device_id,
            i64::from(item.dp),
            value_json,
            ts
        ])?;
        while let Some(row) = rows.next()? {
            if register_unknown {
                let channel_id = row.get::<_, String>(0)?;
                recorded
                    .push(json!({"channel_id": channel_id, "dp": item.dp, "value": item.value}));
            }
        }
    }
    Ok(recorded)
}
