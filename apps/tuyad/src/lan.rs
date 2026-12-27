//! Persistent per-device LAN connection pool, read-only probe, and discovery.

use crate::lan_session::{
    CachedConn, IO_TIMEOUT, QUIET_WINDOW, collect_dps, drop_cached, ensure_connected,
};
use rustuya::tokio::Discovery;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use tuya_domain::PropertyValue;
use tuya_domain::trace::mask_identifier;

pub(crate) use crate::lan_batch_write::write_and_confirm_bools;
pub(crate) use crate::lan_write::WriteOutcome;

const PROBE_WINDOW: Duration = Duration::from_secs(3);
const PROBE_BUDGET: Duration = Duration::from_secs(8);
use crate::lan_slot::DeviceSlot;
type DeviceSlots = Arc<Mutex<HashMap<String, Arc<DeviceSlot>>>>;

/// Discovered LAN announcement with redacted public fields (`vendor_id` stays crate-internal).
#[derive(Debug, Clone)]
pub struct DiscoveredUnit {
    pub(crate) vendor_id: String,
    pub masked_vendor_id: String,
    pub masked_product_id: Option<String>,
    pub addr: String,
    pub protocol: String,
}

/// One raw property observed during a read-only probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObservedDp {
    pub dp: u16,
    pub value: PropertyValue,
}

/// Single connection owner per enrolled device; independent devices never block each other.
#[derive(Clone)]
pub struct LanPool {
    slots: DeviceSlots,
    pub(crate) port: u16,
}

impl LanPool {
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(test)]
    pub(crate) fn with_port(port: u16) -> Self {
        Self {
            slots: Arc::default(),
            port,
        }
    }

    pub(crate) async fn slot(&self, device_key: &str) -> Arc<DeviceSlot> {
        let mut map = self.slots.lock().await;
        Arc::clone(map.entry(device_key.to_owned()).or_default())
    }

    /// Verify a discovery candidate on a separate socket without replacing the enrolled endpoint.
    pub(crate) async fn probe_discovered(
        &self,
        ep: LanEndpoint<'_>,
    ) -> Result<Vec<ObservedDp>, String> {
        let mut connection = None;
        let result = tokio::time::timeout(
            PROBE_BUDGET,
            probe_session(&mut connection, &ep, self.port, 1),
        )
        .await;
        drop_cached(&mut connection).await;
        result.map_err(|_| "discovered device status probe timed out".to_owned())?
    }

    /// Close and drop any cached socket for `device_key` (after key rotation, IP change, or removal).
    pub async fn evict(&self, device_key: &str) {
        let slot = {
            let mut map = self.slots.lock().await;
            map.remove(device_key)
        };
        if let Some(slot) = slot
            && let Some(mut session) = slot.checkout().await
        {
            drop_cached(&mut session.connection).await;
        }
    }
}

impl Default for LanPool {
    fn default() -> Self {
        Self {
            slots: Arc::default(),
            port: crate::lan_session::DEFAULT_PORT,
        }
    }
}

/// Run a bounded LAN broadcast scan and return announcements (vendor IDs stay crate-internal).
pub async fn discover_units(seconds: u64) -> Result<Vec<DiscoveredUnit>, String> {
    let disco = Discovery::new().map_err(|e| format!("discovery init failed: {e}"))?;
    let found = disco.scan(Duration::from_secs(seconds.clamp(1, 15))).await;
    disco.close().await;
    Ok(found
        .into_iter()
        .map(|info| DiscoveredUnit {
            masked_vendor_id: mask_identifier(&info.id),
            masked_product_id: info.product_key.as_deref().map(mask_identifier),
            vendor_id: info.id,
            addr: info.ip.to_string(),
            protocol: protocol_label(info.version).to_owned(),
        })
        .collect())
}

fn protocol_label(version: Option<rustuya::tokio::Version>) -> &'static str {
    match version {
        Some(rustuya::tokio::Version::V3_1) => "3.1",
        Some(rustuya::tokio::Version::V3_2) => "3.2",
        Some(rustuya::tokio::Version::V3_3) => "3.3",
        Some(rustuya::tokio::Version::V3_4) => "3.4",
        Some(rustuya::tokio::Version::V3_5) => "3.5",
        Some(rustuya::tokio::Version::Auto) | None => "auto",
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
    let deadline = tokio::time::Instant::now() + PROBE_BUDGET;
    let slot = pool.slot(ep.device_key).await;
    let Ok(Some(mut session)) = tokio::time::timeout_at(deadline, slot.checkout()).await else {
        return Err("device is busy with another command".to_owned());
    };
    match tokio::time::timeout_at(
        deadline,
        probe_session(&mut session.connection, &ep, pool.port, 2),
    )
    .await
    {
        Ok(res) => {
            session.recycle();
            res
        }
        Err(_) => {
            drop_cached(&mut session.connection).await;
            Err("device status probe timed out".to_owned())
        }
    }
}

/// Probe only when no other command currently owns the device session.
///
/// Background status refreshes use this so they never queue behind or stall user toggles.
pub async fn probe_device_dps_if_idle(
    pool: &LanPool,
    ep: LanEndpoint<'_>,
) -> Result<Option<Vec<ObservedDp>>, String> {
    let deadline = tokio::time::Instant::now() + PROBE_BUDGET;
    let slot = pool.slot(ep.device_key).await;
    let Some(mut session) = slot.try_checkout() else {
        return Ok(None);
    };
    match tokio::time::timeout_at(
        deadline,
        probe_session(&mut session.connection, &ep, pool.port, 2),
    )
    .await
    {
        Ok(res) => {
            session.recycle();
            res.map(Some)
        }
        Err(_) => {
            drop_cached(&mut session.connection).await;
            Err("device status probe timed out".to_owned())
        }
    }
}

async fn probe_session(
    guard: &mut Option<CachedConn>,
    ep: &LanEndpoint<'_>,
    port: u16,
    attempts: u8,
) -> Result<Vec<ObservedDp>, String> {
    for attempt in 0..attempts {
        ensure_connected(
            guard,
            ep.vendor_id,
            ep.addr,
            port,
            ep.protocol,
            ep.local_key,
        )
        .await?;
        let snapshot = {
            let Some(conn) = guard.as_ref() else {
                return Err("LAN connection slot unexpectedly empty".to_owned());
            };
            let mut listener = conn.device.listener();
            match tokio::time::timeout(IO_TIMEOUT, conn.device.query()).await {
                Ok(Ok(())) => collect_dps(&mut listener, PROBE_WINDOW, QUIET_WINDOW).await,
                _ => Vec::new(),
            }
        };
        if !snapshot.is_empty() {
            return Ok(snapshot);
        }
        drop_cached(guard).await;
        if attempt + 1 >= attempts {
            break;
        }
    }
    Err("device did not return a DP snapshot (check IP, key, or Wi-Fi)".to_owned())
}

// Keep this module's test surface small: pure DP parsing is tested in lan_session/tests.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_discovered_unit_identifiers() {
        let unit = DiscoveredUnit {
            vendor_id: "0123456789abcdef012345".to_owned(),
            masked_vendor_id: mask_identifier("0123456789abcdef012345"),
            masked_product_id: Some(mask_identifier("product-key")),
            addr: "192.0.2.10".to_owned(),
            protocol: "3.5".to_owned(),
        };
        assert!(!unit.masked_vendor_id.contains("0123456789"));
        assert!(unit.masked_product_id.is_some());
    }

    #[test]
    fn observed_dp_equality_compares_value() {
        let a = ObservedDp {
            dp: 1,
            value: PropertyValue::Bool(true),
        };
        let b = ObservedDp {
            dp: 1,
            value: PropertyValue::Bool(false),
        };
        assert_ne!(a, b);
    }

    #[tokio::test]
    async fn probe_if_idle_skips_busy_device_immediately() {
        let pool = LanPool::new();
        let slot = pool.slot("home:busy").await;
        let _held = slot.checkout().await.expect("socket available");
        let res = tokio::time::timeout(
            Duration::from_millis(200),
            probe_device_dps_if_idle(
                &pool,
                LanEndpoint {
                    device_key: "home:busy",
                    vendor_id: "01234567890123456789ab",
                    addr: "127.0.0.1",
                    protocol: Some("3.5"),
                    local_key: b"0123456789abcdef",
                },
            ),
        )
        .await
        .expect("idle probe must not wait on a busy slot");
        assert_eq!(res, Ok(None));
    }
}
