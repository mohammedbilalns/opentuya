//! Persistent per-device Rustuya LAN connection pool, discovery, probe, and verified writes.

use rustuya::tokio::{Device, Discovery, Event, Listener, Version};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use tuya_domain::PropertyValue;
use tuya_domain::trace::mask_identifier;

const DEFAULT_PORT: u16 = 6668;
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const CONFIRM_TIMEOUT: Duration = Duration::from_millis(2_500);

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

struct CachedConn {
    addr: String,
    protocol: Option<String>,
    device: Device,
}

/// Single connection owner per enrolled device; independent devices never block each other.
#[derive(Default)]
pub struct LanPool {
    slots: Mutex<HashMap<String, Arc<Mutex<Option<CachedConn>>>>>,
}

impl LanPool {
    pub fn new() -> Self {
        Self::default()
    }

    async fn slot(&self, device_key: &str) -> Arc<Mutex<Option<CachedConn>>> {
        let mut map = self.slots.lock().await;
        Arc::clone(
            map.entry(device_key.to_owned())
                .or_insert_with(|| Arc::new(Mutex::new(None))),
        )
    }

    /// Close and drop any cached socket for `device_key` (after key rotation, IP change, or removal).
    pub async fn evict(&self, device_key: &str) {
        let slot = {
            let mut map = self.slots.lock().await;
            map.remove(device_key)
        };
        if let Some(slot) = slot {
            let existing = slot.lock().await.take();
            if let Some(conn) = existing {
                conn.device.close().await;
            }
        }
    }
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

async fn ensure_connected<'a>(
    guard: &'a mut Option<CachedConn>,
    vendor_id: &str,
    addr_str: &str,
    protocol: Option<&str>,
    local_key: &[u8],
) -> Result<&'a Device, String> {
    let proto_owned = protocol.map(str::to_owned);
    let matches = guard
        .as_ref()
        .is_some_and(|c| c.addr == addr_str && c.protocol == proto_owned);
    if !matches {
        if let Some(old) = guard.take() {
            old.device.close().await;
        }
        let device = connect_with_hint(vendor_id, addr_str, protocol, local_key.to_vec())?;
        *guard = Some(CachedConn {
            addr: addr_str.to_owned(),
            protocol: proto_owned,
            device,
        });
    }
    match guard.as_ref() {
        Some(conn) => Ok(&conn.device),
        None => Err("LAN connection slot unexpectedly empty".to_owned()),
    }
}

/// Connection parameters for one enrolled device.
pub struct LanEndpoint<'a> {
    pub device_key: &'a str,
    pub vendor_id: &'a str,
    pub addr: &'a str,
    pub protocol: Option<&'a str>,
    pub local_key: &'a [u8],
}

/// Read the device's current DP snapshot, reusing the cached socket and retrying once on stale drop.
pub async fn probe_device_dps(
    pool: &LanPool,
    ep: LanEndpoint<'_>,
) -> Result<Vec<ObservedDp>, String> {
    let slot = pool.slot(ep.device_key).await;
    let mut guard = slot.lock().await;
    for attempt in 0..2 {
        let dev =
            ensure_connected(&mut guard, ep.vendor_id, ep.addr, ep.protocol, ep.local_key).await?;
        let mut listener = dev.listener();
        let query_res = tokio::time::timeout(IO_TIMEOUT, dev.query()).await;
        if matches!(query_res, Ok(Ok(()))) {
            let dps = read_dps_from_listener(&mut listener, Duration::from_secs(3)).await;
            if !dps.is_empty() {
                return Ok(dps);
            }
        }
        if let Some(stale) = guard.take() {
            stale.device.close().await;
        }
        if attempt == 1 {
            return Err("device did not return a DP snapshot (check IP, key, or Wi-Fi)".to_owned());
        }
    }
    Err("device did not return a DP snapshot".to_owned())
}

/// Send one verified boolean write on the persistent device socket and wait for confirmation.
///
/// Evicts a broken socket on transport error without replaying the uncertain write.
pub async fn write_and_confirm_bool(
    pool: &LanPool,
    ep: LanEndpoint<'_>,
    dp: u16,
    desired: bool,
) -> Result<bool, String> {
    let slot = pool.slot(ep.device_key).await;
    let mut guard = slot.lock().await;
    let dev =
        ensure_connected(&mut guard, ep.vendor_id, ep.addr, ep.protocol, ep.local_key).await?;
    let mut listener = dev.listener();
    let send_res = tokio::time::timeout(IO_TIMEOUT, dev.set_value(dp.to_string(), desired)).await;
    if !matches!(send_res, Ok(Ok(()))) {
        if let Some(broken) = guard.take() {
            broken.device.close().await;
        }
        return Err("LAN write attempt failed or timed out; state is unknown".to_owned());
    }

    let deadline = tokio::time::Instant::now() + CONFIRM_TIMEOUT;
    while tokio::time::Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(remaining, listener.recv()).await {
            Ok(Some(Event::Frame(msg))) if !msg.payload.is_empty() => {
                if extract_dps(&msg.payload)
                    .iter()
                    .any(|item| item.dp == dp && item.value == PropertyValue::Bool(desired))
                {
                    return Ok(true);
                }
            }
            Ok(Some(_)) => continue,
            Ok(None) => {
                if let Some(broken) = guard.take() {
                    broken.device.close().await;
                }
                return Ok(false);
            }
            Err(_) => return Ok(false),
        }
    }
    Ok(false)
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
