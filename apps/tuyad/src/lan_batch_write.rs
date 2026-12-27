//! Batched absolute LAN writes for channels sharing one physical device.

use crate::lan::{LanEndpoint, LanPool};
use crate::lan_session::{CachedConn, IO_TIMEOUT, drop_cached, ensure_connected};
use crate::lan_write::{BatchWriteOutcome, WriteOutcome};
use std::time::Duration;
use tokio::time::Instant;

const WRITE_BUDGET: Duration = Duration::from_secs(11);

/// Send one DP control frame for all requested channels on a physical device.
///
/// Results preserve the input order. The frame is never replayed after a send
/// error because Rustuya may already have queued it for transmission.
pub(crate) async fn write_and_confirm_bools(
    pool: &LanPool,
    ep: LanEndpoint<'_>,
    targets: &[(u16, bool)],
    deadline: Instant,
) -> BatchWriteOutcome {
    write_batch_before(
        pool,
        ep,
        targets,
        deadline.min(Instant::now() + WRITE_BUDGET),
    )
    .await
}

async fn write_batch_before(
    pool: &LanPool,
    ep: LanEndpoint<'_>,
    targets: &[(u16, bool)],
    deadline: Instant,
) -> BatchWriteOutcome {
    if targets.is_empty() {
        return BatchWriteOutcome::unresolved(0, WriteOutcome::Confirmed);
    }
    if Instant::now() >= deadline {
        return BatchWriteOutcome::unresolved(
            targets.len(),
            WriteOutcome::Unavailable {
                reason: "LAN write timed out before it could be sent".to_owned(),
            },
        );
    }
    let slot = pool.slot(ep.device_key).await;
    // Include queue wait time in the command budget so IPC never times out first.
    let Ok(Some(mut session)) = tokio::time::timeout_at(deadline, slot.checkout()).await else {
        return BatchWriteOutcome::unresolved(
            targets.len(),
            WriteOutcome::Unavailable {
                reason: "device is busy with another command; try again".to_owned(),
            },
        );
    };
    match tokio::time::timeout_at(
        deadline,
        write_session(&mut session.connection, &ep, pool.port, targets, deadline),
    )
    .await
    {
        Ok(outcomes) => {
            session.recycle();
            outcomes
        }
        Err(_) => {
            drop_cached(&mut session.connection).await;
            BatchWriteOutcome::unresolved(
                targets.len(),
                WriteOutcome::Unknown {
                    reason: "LAN batch did not resolve before the deadline".to_owned(),
                },
            )
        }
    }
}

async fn write_session(
    guard: &mut Option<CachedConn>,
    ep: &LanEndpoint<'_>,
    port: u16,
    targets: &[(u16, bool)],
    deadline: Instant,
) -> BatchWriteOutcome {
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
        return BatchWriteOutcome::unresolved(targets.len(), WriteOutcome::Unavailable { reason });
    }
    let Some(conn) = guard.as_ref() else {
        return BatchWriteOutcome::unresolved(
            targets.len(),
            WriteOutcome::Unavailable {
                reason: "LAN connection slot unexpectedly empty".to_owned(),
            },
        );
    };
    let mut listener = conn.device.listener();
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return BatchWriteOutcome::unresolved(
            targets.len(),
            WriteOutcome::Unavailable {
                reason: "LAN write timed out before it could be sent".to_owned(),
            },
        );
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn busy_slot_returns_unavailable_for_every_target_within_budget() {
        let pool = LanPool::new();
        let slot = pool.slot("home:busy").await;
        let _held = slot.checkout().await.expect("socket available");
        let outcomes = write_batch_before(
            &pool,
            LanEndpoint {
                device_key: "home:busy",
                vendor_id: "01234567890123456789ab",
                addr: "127.0.0.1",
                protocol: Some("3.5"),
                local_key: b"0123456789abcdef",
            },
            &[(1, true), (2, false)],
            Instant::now() + Duration::from_millis(50),
        )
        .await;
        assert_eq!(outcomes.outcomes.len(), 2);
        assert!(
            outcomes
                .outcomes
                .iter()
                .all(|outcome| matches!(outcome, WriteOutcome::Unavailable { .. }))
        );
    }
}
