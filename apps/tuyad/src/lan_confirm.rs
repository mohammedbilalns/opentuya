//! Fresh-report confirmation and readback reconciliation for LAN writes.

use crate::lan::{LanEndpoint, ObservedDp};
use crate::lan_session::{
    CachedConn, IO_TIMEOUT, QUIET_WINDOW, collect_dps, drop_cached, ensure_connected, extract_dps,
};
use crate::lan_write::{BatchWriteOutcome, WriteOutcome};
use rustuya::tokio::{Event, Listener};
use std::collections::BTreeMap;
use std::time::Duration;
use tokio::time::Instant;
use tuya_domain::PropertyValue;

const CONFIRM_TIMEOUT: Duration = Duration::from_millis(1_200);
const READBACK_TIMEOUT: Duration = Duration::from_millis(1_500);

pub(crate) async fn resolve_many(
    guard: &mut Option<CachedConn>,
    listener: &mut Listener,
    ep: &LanEndpoint<'_>,
    port: u16,
    targets: &[(u16, bool)],
    deadline: Instant,
) -> BatchWriteOutcome {
    let mut observed = BTreeMap::new();
    let confirm_deadline = (Instant::now() + CONFIRM_TIMEOUT).min(deadline);
    let mut quiet_deadline: Option<Instant> = None;
    while Instant::now() < confirm_deadline {
        let receive_deadline =
            quiet_deadline.map_or(confirm_deadline, |quiet| quiet.min(confirm_deadline));
        if Instant::now() >= receive_deadline {
            break;
        }
        let remaining = receive_deadline.saturating_duration_since(Instant::now());
        match tokio::time::timeout(remaining, listener.recv()).await {
            Ok(Some(Event::Frame(msg))) if !msg.payload.is_empty() => {
                let fresh = extract_dps(&msg.payload);
                if !fresh.is_empty() {
                    quiet_deadline = Some(Instant::now() + QUIET_WINDOW);
                }
                for item in fresh {
                    observed.insert(item.dp, item.value);
                }
                let all_reported = targets.iter().all(|(dp, _)| observed.contains_key(dp));
                let conflict = targets.iter().any(|(dp, desired)| {
                    observed
                        .get(dp)
                        .is_some_and(|value| value != &PropertyValue::Bool(*desired))
                });
                if conflict {
                    break;
                }
                if all_reported {
                    return outcomes_from_observed(targets, observed);
                }
            }
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => break,
        }
    }

    let mut fresh = readback(guard, deadline).await;
    if fresh.is_empty() && Instant::now() < deadline {
        drop_cached(guard).await;
        if ensure_connected(
            guard,
            ep.vendor_id,
            ep.addr,
            port,
            ep.protocol,
            ep.local_key,
        )
        .await
        .is_ok()
        {
            fresh = readback(guard, deadline).await;
        }
    }
    for item in fresh {
        observed.insert(item.dp, item.value);
    }

    outcomes_from_observed(targets, observed)
}

fn outcomes_from_observed(
    targets: &[(u16, bool)],
    observed: BTreeMap<u16, PropertyValue>,
) -> BatchWriteOutcome {
    let outcomes = targets
        .iter()
        .map(|(dp, desired)| match observed.get(dp) {
            Some(PropertyValue::Bool(flag)) if flag == desired => WriteOutcome::Confirmed,
            Some(PropertyValue::Bool(flag)) => WriteOutcome::Failed {
                reason: format!(
                    "device reports {} instead",
                    if *flag { "On" } else { "Off" }
                ),
            },
            Some(_) => WriteOutcome::Failed {
                reason: "device returned a non-boolean state".to_owned(),
            },
            None => WriteOutcome::Unknown {
                reason: "fresh status did not include this switch".to_owned(),
            },
        })
        .collect();
    let observed = observed
        .into_iter()
        .map(|(dp, value)| ObservedDp { dp, value })
        .collect();
    BatchWriteOutcome { outcomes, observed }
}

pub(crate) async fn readback(guard: &Option<CachedConn>, deadline: Instant) -> Vec<ObservedDp> {
    let Some(conn) = guard.as_ref() else {
        return Vec::new();
    };
    let mut listener = conn.device.listener();
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Vec::new();
    }
    if !matches!(
        tokio::time::timeout(remaining.min(IO_TIMEOUT), conn.device.query()).await,
        Ok(Ok(()))
    ) {
        return Vec::new();
    }
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Vec::new();
    }
    collect_dps(&mut listener, remaining.min(READBACK_TIMEOUT), QUIET_WINDOW).await
}
