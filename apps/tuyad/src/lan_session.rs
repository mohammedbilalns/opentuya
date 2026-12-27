//! Low-level Rustuya session lifecycle, DP frame extraction, and quiet-window collection.

use crate::lan::ObservedDp;
use rustuya::tokio::{Device, Event, Listener, Version};
use std::collections::BTreeMap;
use std::time::Duration;
use tokio::time::Instant;
use tuya_domain::PropertyValue;

pub(crate) const DEFAULT_PORT: u16 = 6668;
pub(crate) const IO_TIMEOUT: Duration = Duration::from_secs(3);
pub(crate) const QUIET_WINDOW: Duration = Duration::from_millis(100);

pub(crate) struct CachedConn {
    pub(crate) addr: String,
    pub(crate) port: u16,
    pub(crate) protocol: Option<String>,
    pub(crate) device: Device,
}

/// Parse an optional protocol version string into Rustuya's `Version`.
pub fn parse_version(raw: Option<&str>) -> Version {
    match raw.map(str::trim) {
        Some("3.1") => Version::V3_1,
        Some("3.2") => Version::V3_2,
        Some("3.3") => Version::V3_3,
        Some("3.4") => Version::V3_4,
        Some("3.5") => Version::V3_5,
        _ => Version::Auto,
    }
}

fn connect_with_hint(
    vendor_id: &str,
    addr_str: &str,
    port: u16,
    protocol: Option<&str>,
    local_key: Vec<u8>,
) -> Result<Device, String> {
    Device::builder(vendor_id.to_owned(), local_key)
        .port(port)
        .version(parse_version(protocol))
        .address(addr_str.to_owned())
        .connect_timeout(Duration::from_secs(3))
        .send_timeout(Duration::from_secs(3))
        .connect()
        .map_err(|e| format!("LAN connect init failed: {e}"))
}

/// Ensure a live cached connection for the device and report whether it was reused.
pub(crate) async fn ensure_connected<'a>(
    guard: &'a mut Option<CachedConn>,
    vendor_id: &str,
    addr_str: &str,
    port: u16,
    protocol: Option<&str>,
    local_key: &[u8],
) -> Result<(&'a Device, bool), String> {
    let proto_owned = protocol.map(str::to_owned);
    let reusable = guard.as_ref().is_some_and(|c| {
        c.addr == addr_str && c.port == port && c.protocol == proto_owned && c.device.is_connected()
    });
    if !reusable {
        drop_cached(guard).await;
        let device = connect_with_hint(vendor_id, addr_str, port, protocol, local_key.to_vec())?;
        *guard = Some(CachedConn {
            addr: addr_str.to_owned(),
            port,
            protocol: proto_owned,
            device,
        });
    }
    match guard.as_ref() {
        Some(conn) => Ok((&conn.device, reusable)),
        None => Err("LAN connection slot unexpectedly empty".to_owned()),
    }
}

/// Close and drop the cached connection, if any.
pub(crate) async fn drop_cached(guard: &mut Option<CachedConn>) {
    if let Some(old) = guard.take() {
        old.device.close().await;
    }
}

/// Collect DP reports until the stream is quiet for `quiet` or `total` elapses.
///
/// Merging frames avoids reporting only a partial snapshot when a device splits
/// state across multiple pushes.
pub(crate) async fn collect_dps(
    listener: &mut Listener,
    total: Duration,
    quiet: Duration,
) -> Vec<ObservedDp> {
    let hard_deadline = Instant::now() + total;
    let mut quiet_deadline: Option<Instant> = None;
    let mut map: BTreeMap<u16, PropertyValue> = BTreeMap::new();
    loop {
        let now = Instant::now();
        let limit = match quiet_deadline {
            Some(q) => q.min(hard_deadline),
            None => hard_deadline,
        };
        if now >= limit {
            break;
        }
        let remaining = limit.saturating_duration_since(now);
        match tokio::time::timeout(remaining, listener.recv()).await {
            Ok(Some(Event::Frame(msg))) if !msg.payload.is_empty() => {
                let dps = extract_dps(&msg.payload);
                if !dps.is_empty() {
                    for item in dps {
                        map.insert(item.dp, item.value);
                    }
                    quiet_deadline = Some(Instant::now() + quiet);
                }
            }
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => break,
        }
    }
    map.into_iter()
        .map(|(dp, value)| ObservedDp { dp, value })
        .collect()
}

/// Extract typed DPs from a decrypted Tuya JSON payload.
pub(crate) fn extract_dps(raw: &[u8]) -> Vec<ObservedDp> {
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(raw) else {
        return Vec::new();
    };
    let Some(obj) = val
        .get("dps")
        .and_then(serde_json::Value::as_object)
        .or_else(|| {
            val.get("data")
                .and_then(|data| data.get("dps"))
                .and_then(serde_json::Value::as_object)
        })
    else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(obj.len());
    for (k, v) in obj {
        let Ok(dp) = k.parse::<u16>() else {
            continue;
        };
        let pv = if let Some(b) = v.as_bool() {
            PropertyValue::Bool(b)
        } else if let Some(n) = v.as_i64() {
            PropertyValue::Integer(n)
        } else if let Some(s) = v.as_str() {
            PropertyValue::Text(s.to_owned())
        } else {
            continue;
        };
        out.push(ObservedDp { dp, value: pv });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_dps_accepts_direct_and_nested_data_envelopes() {
        let direct = extract_dps(br#"{"dps":{"1":true,"7":0}}"#);
        assert_eq!(direct.len(), 2);
        let nested = extract_dps(br#"{"data":{"dps":{"2":false}}}"#);
        assert_eq!(
            nested,
            vec![ObservedDp {
                dp: 2,
                value: PropertyValue::Bool(false),
            }]
        );
    }
}
