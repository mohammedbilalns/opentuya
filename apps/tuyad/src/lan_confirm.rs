//! Fresh-report confirmation and readback reconciliation for LAN writes.

use crate::lan::{LanEndpoint, ObservedDp};
use crate::lan_session::{
    CachedConn, IO_TIMEOUT, QUIET_WINDOW, collect_dps, drop_cached, ensure_connected, extract_dps,
};
use crate::lan_write::WriteOutcome;
use rustuya::tokio::{Event, Listener};
use std::collections::BTreeMap;
use std::time::Duration;
use tokio::time::Instant;
use tuya_domain::PropertyValue;

const CONFIRM_TIMEOUT: Duration = Duration::from_millis(2_500);
const READBACK_TIMEOUT: Duration = Duration::from_secs(2);

pub(crate) async fn resolve_write(
    guard: &mut Option<CachedConn>,
    listener: &mut Listener,
    ep: &LanEndpoint<'_>,
    port: u16,
    dp: u16,
    desired: bool,
    deadline: Instant,
) -> WriteOutcome {
    let mut observed: BTreeMap<u16, PropertyValue> = BTreeMap::new();
    let confirm_deadline = (Instant::now() + CONFIRM_TIMEOUT).min(deadline);
    let mut conflict = false;
    while Instant::now() < confirm_deadline {
        let remaining = confirm_deadline.saturating_duration_since(Instant::now());
        match tokio::time::timeout(remaining, listener.recv()).await {
            Ok(Some(Event::Frame(msg))) if !msg.payload.is_empty() => {
                for item in extract_dps(&msg.payload) {
                    let is_target = item.dp == dp;
                    let matched = is_target && item.value == PropertyValue::Bool(desired);
                    let mismatched = is_target && !matched;
                    observed.insert(item.dp, item.value);
                    if matched {
                        return WriteOutcome::Confirmed {
                            observed: into_observed(observed),
                        };
                    }
                    if mismatched {
                        conflict = true;
                        break;
                    }
                }
                if conflict {
                    break;
                }
            }
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => break,
        }
    }

    let mut fresh = readback(guard, deadline).await;
    if fresh.is_empty() && Instant::now() < deadline {
        // The cached socket may be stale; rebuild once and ask again.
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
    if fresh.is_empty() {
        return WriteOutcome::Unknown {
            reason: "write sent; confirmation timed out and no fresh status was returned"
                .to_owned(),
            observed: into_observed(observed),
        };
    }
    for item in &fresh {
        observed.insert(item.dp, item.value.clone());
    }
    let observed = into_observed(observed);
    match fresh
        .iter()
        .find(|item| item.dp == dp)
        .map(|item| &item.value)
    {
        Some(PropertyValue::Bool(flag)) if *flag == desired => WriteOutcome::Confirmed { observed },
        Some(PropertyValue::Bool(flag)) => WriteOutcome::Failed {
            reason: format!(
                "device reports {} instead",
                if *flag { "On" } else { "Off" }
            ),
            observed,
        },
        Some(_) => WriteOutcome::Failed {
            reason: "device returned a non-boolean state".to_owned(),
            observed,
        },
        None => WriteOutcome::Unknown {
            reason: "fresh status did not include this switch".to_owned(),
            observed,
        },
    }
}

pub(crate) async fn resolve_many(
    guard: &mut Option<CachedConn>,
    listener: &mut Listener,
    ep: &LanEndpoint<'_>,
    port: u16,
    targets: &[(u16, bool)],
    deadline: Instant,
) -> Vec<WriteOutcome> {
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
                    return outcomes_from_observed(targets, &observed);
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

    outcomes_from_observed(targets, &observed)
}

fn outcomes_from_observed(
    targets: &[(u16, bool)],
    observed: &BTreeMap<u16, PropertyValue>,
) -> Vec<WriteOutcome> {
    targets
        .iter()
        .map(|(dp, desired)| {
            let value = observed.get(dp);
            let target_observed = value
                .cloned()
                .map(|value| vec![ObservedDp { dp: *dp, value }])
                .unwrap_or_default();
            match value {
                Some(PropertyValue::Bool(flag)) if flag == desired => WriteOutcome::Confirmed {
                    observed: target_observed,
                },
                Some(PropertyValue::Bool(flag)) => WriteOutcome::Failed {
                    reason: format!(
                        "device reports {} instead",
                        if *flag { "On" } else { "Off" }
                    ),
                    observed: target_observed,
                },
                Some(_) => WriteOutcome::Failed {
                    reason: "device returned a non-boolean state".to_owned(),
                    observed: target_observed,
                },
                None => WriteOutcome::Unknown {
                    reason: "fresh status did not include this switch".to_owned(),
                    observed: target_observed,
                },
            }
        })
        .collect()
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

fn into_observed(map: BTreeMap<u16, PropertyValue>) -> Vec<ObservedDp> {
    map.into_iter()
        .map(|(dp, value)| ObservedDp { dp, value })
        .collect()
}
