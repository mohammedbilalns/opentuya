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
    let slot = pool.slot(ep.device_key).await;
    let mut guard = slot.lock().await;
    let deadline = Instant::now() + WRITE_BUDGET;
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
