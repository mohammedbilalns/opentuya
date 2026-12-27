use crate::backend::{RealDaemon, ok_frame};
use crate::backend_status::run_device_refreshes;
use crate::lan::DiscoveredUnit;
use crate::ops_core;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::collections::HashSet;
use tuya_ipc::{ErrorCode, IpcRequest, error_frame};

#[path = "backend_discovery_endpoint.rs"]
mod endpoint;
use endpoint::{configured_value, enrolled_devices};

fn has_missing_hosts(conn: &Connection, home_id: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM devices
            WHERE home_id = ?1
              AND (host_hint IS NULL OR trim(host_hint) = '')
              AND key_ref IS NOT NULL AND trim(key_ref) <> ''
         );",
        [home_id],
        |row| row.get(0),
    )
}

struct DiscoveryMatch {
    vendor_id: String,
    details: Value,
    updated: bool,
}

impl RealDaemon {
    /// Locate devices awaiting an address. Known endpoints refresh concurrently with the scan.
    pub(crate) async fn auto_locate_missing_hosts(
        &self,
        home_id: &str,
        seconds: u64,
    ) -> Result<usize, String> {
        let home = home_id.to_owned();
        let needs_scan = self
            .with_core(move |core| {
                if core.owns_home(&home) {
                    has_missing_hosts(&core.conn, &home)
                } else {
                    Ok(false)
                }
            })
            .await?
            .map_err(|error| error.to_string())?;
        if !needs_scan {
            return Ok(0);
        }
        let Ok(units) = self.discovery.scan(seconds).await else {
            return Ok(0);
        };
        let matches = self
            .reconcile_discovered_devices(home_id, &units, true)
            .await?;
        Ok(matches.iter().filter(|result| result.updated).count())
    }

    pub(crate) async fn op_discover(&self, req: &IpcRequest) -> Value {
        let request = req.clone();
        let home_id = match self
            .with_core(move |core| {
                let home = ops_core::selected_home_id(core, &request);
                core.owns_home(&home).then_some(home)
            })
            .await
        {
            Ok(Some(home)) => home,
            Ok(None) => {
                return error_frame(Some(&req.id), ErrorCode::Forbidden, "home not available");
            }
            Err(error) => return error_frame(Some(&req.id), ErrorCode::InternalError, error),
        };
        let secs = req
            .payload
            .as_ref()
            .and_then(|p| p.get("seconds"))
            .and_then(Value::as_u64)
            .unwrap_or(5);
        let units = match self.discovery.scan(secs).await {
            Ok(units) => units,
            Err(error) => return error_frame(Some(&req.id), ErrorCode::Offline, error),
        };
        let matches = match self
            .reconcile_discovered_devices(&home_id, &units, false)
            .await
        {
            Ok(matches) => matches,
            Err(error) => return error_frame(Some(&req.id), ErrorCode::InternalError, error),
        };
        let enrolled: HashSet<_> = matches
            .iter()
            .map(|result| result.vendor_id.as_str())
            .collect();
        let devices: Vec<_> = units
            .iter()
            .map(|unit| {
                json!({
                    "masked_vendor_id": unit.masked_vendor_id,
                    "masked_product_id": unit.masked_product_id,
                    "addr": unit.addr,
                    "protocol": unit.protocol,
                    "enrolled": enrolled.contains(unit.vendor_id.as_str()),
                })
            })
            .collect();
        let updated_count = matches.iter().filter(|result| result.updated).count();
        let matched: Vec<_> = matches.into_iter().map(|result| result.details).collect();
        ok_frame(
            &req.id,
            json!({ "devices": devices, "matched": matched, "updated_count": updated_count }),
        )
    }

    async fn reconcile_discovered_devices(
        &self,
        home_id: &str,
        units: &[DiscoveredUnit],
        missing_only: bool,
    ) -> Result<Vec<DiscoveryMatch>, String> {
        let home = home_id.to_owned();
        let mut devices = self
            .with_core(move |core| {
                if core.owns_home(&home) {
                    enrolled_devices(&core.conn, &home, missing_only)
                } else {
                    Ok(Default::default())
                }
            })
            .await?
            .map_err(|error| error.to_string())?;
        run_device_refreshes(units.iter().filter_map(|unit| {
            let device = devices.remove(&unit.vendor_id)?;
            let daemon = self.clone();
            let home_id = home_id.to_owned();
            let unit = unit.clone();
            Some(async move {
                let host = configured_value(device.host_hint.as_deref());
                let protocol = configured_value(device.protocol.as_deref());
                let next_proto = protocol
                    .or_else(|| (unit.protocol != "auto").then_some(unit.protocol.as_str()));
                let update_needed = host != Some(unit.addr.as_str()) || protocol != next_proto;
                let details = json!({
                    "device_id": device.id,
                    "name": device.name,
                    "masked_vendor_id": unit.masked_vendor_id,
                    "addr": unit.addr,
                    "protocol": next_proto.unwrap_or(&unit.protocol),
                });
                let next_proto = next_proto.map(str::to_owned);
                let vendor_id = unit.vendor_id.clone();
                let updated = if update_needed {
                    daemon
                        .verify_discovered_endpoint(home_id, device, unit, next_proto)
                        .await?
                } else {
                    false
                };
                let mut details = details;
                details["updated"] = json!(updated);
                Ok(DiscoveryMatch {
                    vendor_id,
                    details,
                    updated,
                })
            })
        }))
        .await
    }

    pub(crate) async fn op_import_confirm(&self, req: &IpcRequest) -> Value {
        let request = req.clone();
        let mut resp = self
            .with_core(move |core| ops_core::device_import_confirm(core, &request))
            .await
            .unwrap_or_else(|error| error_frame(Some(&req.id), ErrorCode::InternalError, error));
        if resp.get("event").and_then(Value::as_str) == Some("ok")
            && let Some(data) = resp.get_mut("data").and_then(Value::as_object_mut)
            && let Some(home_id) = data.get("home_id").and_then(Value::as_str)
        {
            match self.auto_locate_missing_hosts(home_id, 3).await {
                Ok(count) => {
                    data.insert("auto_located".to_owned(), Value::from(count));
                }
                Err(error) => {
                    data.insert("auto_locate_error".to_owned(), Value::from(error));
                }
            }
        }
        resp
    }
}

#[cfg(test)]
#[path = "backend_discovery_tests.rs"]
mod tests;
