//! Batched absolute LAN writes for channels sharing one physical device.

use crate::lan::{LanEndpoint, LanPool};
use crate::lan_session::{CachedConn, IO_TIMEOUT, drop_cached, ensure_connected};
use crate::lan_write::WriteOutcome;
use std::time::Duration;
use tokio::time::Instant;

const WRITE_BUDGET: Duration = Duration::from_secs(11);

/// Send one DP control frame for all requested channels on a physical device.
///
/// Results preserve the input order. The frame is never replayed after a send
/// error because Rustuya may already have queued it for transmission.
pub async fn write_and_confirm_bools(
    pool: &LanPool,
    ep: LanEndpoint<'_>,
    targets: &[(u16, bool)],
) -> Vec<WriteOutcome> {
    if targets.is_empty() {
        return Vec::new();
    }
    let slot = pool.slot(ep.device_key).await;
    let mut guard = slot.lock().await;
    let deadline = Instant::now() + WRITE_BUDGET;
    match tokio::time::timeout_at(
        deadline,
        write_locked(&mut guard, &ep, pool.port, targets, deadline),
    )
    .await
    {
        Ok(outcomes) => outcomes,
        Err(_) => {
            drop_cached(&mut guard).await;
            unknown_outcomes(
                targets.len(),
                "LAN batch did not resolve before the deadline",
            )
        }
    }
}

async fn write_locked(
    guard: &mut Option<CachedConn>,
    ep: &LanEndpoint<'_>,
    port: u16,
    targets: &[(u16, bool)],
    deadline: Instant,
) -> Vec<WriteOutcome> {
    if let Err(reason) = ensure_connected(
        guard,
        ep.vendor_id,
        ep.addr,
        port,
        ep.protocol,
        ep.local_key,
    )
    .await
    {
        return targets
            .iter()
            .map(|_| WriteOutcome::Unavailable {
                reason: reason.clone(),
            })
            .collect();
    }
    let Some(conn) = guard.as_ref() else {
        return unknown_outcomes(targets.len(), "LAN connection slot unexpectedly empty");
    };
    let mut listener = conn.device.listener();
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return targets
            .iter()
            .map(|_| WriteOutcome::Unavailable {
                reason: "LAN write timed out before it could be sent".to_owned(),
            })
            .collect();
    }
    let dps = targets
        .iter()
        .map(|(dp, desired)| (dp.to_string(), serde_json::Value::Bool(*desired)))
        .collect();
    let send = tokio::time::timeout(
        remaining.min(IO_TIMEOUT),
        conn.device.set_dps(serde_json::Value::Object(dps)),
    )
    .await;
    if !matches!(send, Ok(Ok(()))) {
        // An error can occur after queueing, so only read back and never replay.
        drop_cached(guard).await;
    }
    crate::lan_confirm::resolve_many(guard, &mut listener, ep, port, targets, deadline).await
}

fn unknown_outcomes(count: usize, reason: &str) -> Vec<WriteOutcome> {
    (0..count)
        .map(|_| WriteOutcome::Unknown {
            reason: reason.to_owned(),
            observed: Vec::new(),
        })
        .collect()
}
