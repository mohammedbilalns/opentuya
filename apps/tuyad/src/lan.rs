//! Bounded Rustuya LAN discovery, read-only DP snapshot, and verified switch writes.

use rustuya::tokio::{Device, Discovery, Event, Listener, Version};
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::Duration;
use tuya_domain::PropertyValue;
use tuya_domain::trace::mask_identifier;

const DEFAULT_PORT: u16 = 6668;
const IO_TIMEOUT: Duration = Duration::from_secs(6);

/// Discovered LAN announcement with redacted identifiers.
#[derive(Debug, Clone)]
pub struct DiscoveredUnit {
    pub masked_vendor_id: String,
    pub masked_product_id: Option<String>,
    pub addr: String,
    pub protocol: String,
}

/// One raw property observed during a read-only probe.
#[derive(Debug, Clone)]
pub struct ObservedDp {
    pub dp: u16,
    pub value: PropertyValue,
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

/// Run a bounded LAN broadcast scan and return redacted results.
pub async fn discover_units(seconds: u64) -> Result<Vec<DiscoveredUnit>, String> {
    let disco = Discovery::new().map_err(|e| format!("discovery init failed: {e}"))?;
    let found = disco.scan(Duration::from_secs(seconds.clamp(1, 15))).await;
    disco.close().await;
    Ok(found
        .into_iter()
        .map(|info| DiscoveredUnit {
            masked_vendor_id: mask_identifier(&info.id),
            masked_product_id: info.product_key.as_deref().map(mask_identifier),
            addr: info.ip.to_string(),
            protocol: format!("{:?}", info.version),
        })
        .collect())
}

fn connect_with_hint(
    vendor_id: &str,
    addr_str: &str,
    protocol: Option<&str>,
    local_key: Vec<u8>,
) -> Result<Device, String> {
    Device::builder(vendor_id.to_owned(), local_key)
        .port(DEFAULT_PORT)
        .version(parse_version(protocol))
        .address(addr_str.to_owned())
        .connect()
        .map_err(|e| format!("LAN connect init failed: {e}"))
}

/// Connect to an enrolled device and read its current DP snapshot without writing.
pub async fn probe_device_dps(
    vendor_id: &str,
    addr_str: &str,
    protocol: Option<&str>,
    local_key: &[u8],
) -> Result<Vec<ObservedDp>, String> {
    let dev = connect_with_hint(vendor_id, addr_str, protocol, local_key.to_vec())?;
    // Subscribe before querying so initial pushes cannot race.
    let mut listener = dev.listener();
    let res = async {
        tokio::time::timeout(IO_TIMEOUT, dev.query())
            .await
            .map_err(|_| "LAN status query timed out".to_owned())?
            .map_err(|e| format!("LAN status query failed: {e}"))?;
        let dps = read_dps_from_listener(&mut listener, Duration::from_secs(4)).await;
        if dps.is_empty() {
            return Err("device connected but returned no DP snapshot".to_owned());
        }
        Ok(dps)
    }
    .await;
    dev.close().await;
    res
}

/// Send one verified boolean write and wait for a fresh matching DP report.
pub async fn write_and_confirm_bool(
    vendor_id: &str,
    addr_str: &str,
    protocol: Option<&str>,
    local_key: &[u8],
    dp: u16,
    desired: bool,
) -> Result<bool, String> {
    let dev = connect_with_hint(vendor_id, addr_str, protocol, local_key.to_vec())?;
    let mut listener = dev.listener();
    let send_res = tokio::time::timeout(IO_TIMEOUT, dev.set_value(dp.to_string(), desired)).await;
    if let Err(_) | Ok(Err(_)) = send_res {
        dev.close().await;
        return Err("LAN write attempt failed or timed out; state is unknown".to_owned());
    }

    let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
    let mut confirmed = false;
    while tokio::time::Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(remaining, listener.recv()).await {
            Ok(Some(Event::Frame(msg))) if !msg.payload.is_empty() => {
                if extract_dps(&msg.payload)
                    .iter()
                    .any(|item| item.dp == dp && item.value == PropertyValue::Bool(desired))
                {
                    confirmed = true;
                    break;
                }
            }
            Ok(Some(_)) => continue,
            Ok(None) | Err(_) => break,
        }
    }
    dev.close().await;
    Ok(confirmed)
}

async fn read_dps_from_listener(listener: &mut Listener, window: Duration) -> Vec<ObservedDp> {
    let deadline = tokio::time::Instant::now() + window;
    let mut map: BTreeMap<u16, PropertyValue> = BTreeMap::new();
    while tokio::time::Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(remaining, listener.recv()).await {
            Ok(Some(Event::Frame(msg))) if !msg.payload.is_empty() => {
                for item in extract_dps(&msg.payload) {
                    map.insert(item.dp, item.value);
                }
                if !map.is_empty() {
                    break;
                }
            }
            Ok(Some(_)) => continue,
            Ok(None) | Err(_) => break,
        }
    }
    map.into_iter()
        .map(|(dp, value)| ObservedDp { dp, value })
        .collect()
}

fn extract_dps(raw: &[u8]) -> Vec<ObservedDp> {
    let Ok(val) = serde_json::from_slice::<Value>(raw) else {
        return Vec::new();
    };
    let Some(obj) = val.get("dps").and_then(Value::as_object) else {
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
