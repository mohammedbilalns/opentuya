//! Verified boolean LAN writes with fresh-report confirmation and readback reconciliation.

use crate::lan::{LanEndpoint, LanPool, ObservedDp};
use crate::lan_session::{CachedConn, IO_TIMEOUT, drop_cached, ensure_connected};
use std::time::Duration;
use tokio::time::Instant;

const WRITE_BUDGET: Duration = Duration::from_secs(11);

/// Outcome of one absolute boolean write attempt on the LAN.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteOutcome {
    /// A fresh matching report confirmed the desired value.
    Confirmed { observed: Vec<ObservedDp> },
    /// The device was reached and reports a value different from the request.
    Failed {
        reason: String,
        observed: Vec<ObservedDp>,
    },
    /// The write may have been sent but no fresh evidence resolved its outcome.
    Unknown {
        reason: String,
        observed: Vec<ObservedDp>,
    },
    /// The command was not dispatched (connection failure before queueing).
    Unavailable { reason: String },
}

impl WriteOutcome {
    /// Fresh DPs learned while resolving this write, if any.
    #[must_use]
    pub fn observed(&self) -> &[ObservedDp] {
        match self {
            Self::Confirmed { observed }
            | Self::Failed { observed, .. }
            | Self::Unknown { observed, .. } => observed,
            Self::Unavailable { .. } => &[],
        }
    }
}

/// Send one absolute boolean write and resolve it from fresh reports only.
///
/// On confirmation timeout (or a conflicting report), read back on a healthy
/// session, rebuilding the socket once if the readback needs it. The write frame
/// is never blindly replayed after it may have been queued.
pub async fn write_and_confirm_bool(
    pool: &LanPool,
    ep: LanEndpoint<'_>,
    dp: u16,
    desired: bool,
) -> WriteOutcome {
    write_with_budget(pool, ep, dp, desired, WRITE_BUDGET).await
}

async fn write_with_budget(
    pool: &LanPool,
    ep: LanEndpoint<'_>,
    dp: u16,
    desired: bool,
    budget: Duration,
) -> WriteOutcome {
    let deadline = Instant::now() + budget;
    let slot = pool.slot(ep.device_key).await;
    // Include queue wait time in the command budget so IPC never times out first.
    let Ok(mut guard) = tokio::time::timeout_at(deadline, slot.lock()).await else {
        return WriteOutcome::Unavailable {
            reason: "device is busy with another command; try again".to_owned(),
        };
    };
    match tokio::time::timeout_at(
        deadline,
        write_locked(&mut guard, &ep, pool.port, dp, desired, deadline),
    )
    .await
    {
        Ok(outcome) => outcome,
        Err(_) => {
            drop_cached(&mut guard).await;
            WriteOutcome::Unknown {
                reason: "LAN write did not resolve before the deadline; state is unknown"
                    .to_owned(),
                observed: Vec::new(),
            }
        }
    }
}

async fn write_locked(
    guard: &mut Option<CachedConn>,
    ep: &LanEndpoint<'_>,
    port: u16,
    dp: u16,
    desired: bool,
    deadline: Instant,
) -> WriteOutcome {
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
        return WriteOutcome::Unavailable { reason };
    }
    let Some(conn) = guard.as_ref() else {
        return WriteOutcome::Unavailable {
            reason: "LAN connection slot unexpectedly empty".to_owned(),
        };
    };
    let mut listener = conn.device.listener();
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return WriteOutcome::Unavailable {
            reason: "LAN write timed out before it could be sent".to_owned(),
        };
    }
    let send = tokio::time::timeout(
        remaining.min(IO_TIMEOUT),
        conn.device.set_value(dp.to_string(), desired),
    )
    .await;
    if !matches!(send, Ok(Ok(()))) {
        // Rustuya's send result can be ambiguous once the frame entered the actor queue.
        // Reconcile from fresh state; never resend a possibly dispatched action.
        drop_cached(guard).await;
    }
    crate::lan_confirm::resolve_write(guard, &mut listener, ep, port, dp, desired, deadline).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn busy_slot_returns_unavailable_within_budget() {
        let pool = LanPool::new();
        let slot = pool.slot("home:busy").await;
        let _held = slot.lock().await;
        let outcome = write_with_budget(
            &pool,
            LanEndpoint {
                device_key: "home:busy",
                vendor_id: "01234567890123456789ab",
                addr: "127.0.0.1",
                protocol: Some("3.5"),
                local_key: b"0123456789abcdef",
            },
            1,
            true,
            Duration::from_millis(50),
        )
        .await;
        assert!(matches!(outcome, WriteOutcome::Unavailable { .. }));
    }
}
