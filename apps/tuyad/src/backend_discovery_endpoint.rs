//! Authentication and persistence of candidate LAN endpoints.

use crate::backend::RealDaemon;
use crate::dp_observe;
use crate::lan::{DiscoveredUnit, LanEndpoint};
use rusqlite::{Connection, params};
use std::collections::HashMap;
use tuya_ipc::ErrorCode;

pub(super) struct EnrolledDevice {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) host_hint: Option<String>,
    pub(super) protocol: Option<String>,
    key_ref: Option<String>,
}

pub(super) fn enrolled_devices(
    conn: &Connection,
    home_id: &str,
    missing_only: bool,
) -> rusqlite::Result<HashMap<String, EnrolledDevice>> {
    let mut stmt = conn.prepare_cached(
        "SELECT vendor_id, id, name, host_hint, protocol, key_ref FROM devices
         WHERE home_id = ?1
           AND (NOT ?2 OR (
             (host_hint IS NULL OR trim(host_hint) = '')
             AND key_ref IS NOT NULL AND trim(key_ref) <> ''
           ));",
    )?;
    stmt.query_map(params![home_id, missing_only], |row| {
        Ok((
            row.get(0)?,
            EnrolledDevice {
                id: row.get(1)?,
                name: row.get(2)?,
                host_hint: row.get(3)?,
                protocol: row.get(4)?,
                key_ref: row.get(5)?,
            },
        ))
    })?
    .collect()
}

pub(super) fn configured_value(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

impl RealDaemon {
    pub(super) async fn verify_discovered_endpoint(
        &self,
        home_id: String,
        device: EnrolledDevice,
        unit: DiscoveredUnit,
        protocol: Option<String>,
    ) -> Result<bool, String> {
        let Some(key_ref) = configured_value(device.key_ref.as_deref()) else {
            return Ok(false);
        };
        let _refresh_permit = self
            .refresh_permits
            .acquire()
            .await
            .map_err(|error| error.to_string())?;
        let Some(lane) = self.try_device_lane(&home_id, &device.id) else {
            return Ok(false);
        };
        let home = home_id.clone();
        if !self.with_core(move |core| core.owns_home(&home)).await? {
            return Ok(false);
        }
        let local_key = match self.device_key(key_ref.to_owned()).await {
            Ok(key) => key,
            Err((ErrorCode::InternalError, error)) => return Err(error),
            Err(_) => return Ok(false),
        };
        let device_key = format!("{home_id}:{}", device.id);
        let Ok(dps) = self
            .lan_pool
            .probe_discovered(LanEndpoint {
                device_key: &device_key,
                vendor_id: &unit.vendor_id,
                addr: &unit.addr,
                protocol: protocol.as_deref(),
                local_key: &local_key,
            })
            .await
        else {
            return Ok(false);
        };
        let (updated, _lane) = self
            .with_core(move |core| {
                if !core.owns_home(&home_id) {
                    return Ok((false, lane));
                }
                let tx = core.conn.transaction()?;
                // A manual endpoint or key edit may have completed while the discovery task was queued.
                let updated = tx.execute(
                    "UPDATE devices SET host_hint = ?1, protocol = ?2
                 WHERE home_id = ?3 AND id = ?4 AND vendor_id = ?5
                   AND host_hint IS ?6 AND protocol IS ?7 AND key_ref IS ?8;",
                    params![
                        unit.addr,
                        protocol,
                        home_id,
                        device.id,
                        unit.vendor_id,
                        device.host_hint,
                        device.protocol,
                        device.key_ref
                    ],
                )? > 0;
                if updated {
                    dp_observe::record_observed_dps(&tx, &home_id, &device.id, &dps)?;
                }
                tx.commit()?;
                if updated {
                    core.publish_home(&home_id);
                }
                Ok::<_, rusqlite::Error>((updated, lane))
            })
            .await?
            .map_err(|error| format!("failed to persist discovered endpoint: {error}"))?;
        if updated {
            self.lan_pool.evict(&device_key).await;
        }
        Ok(updated)
    }
}
