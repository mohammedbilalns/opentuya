//! Paginated account sync, local-preserving resync, and explicit cloud fallback rules.

use crate::account::{AccountKey, CloudError};
use std::collections::{BTreeMap, HashSet};

/// One upstream device snapshot imported from an authorized cloud page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpstreamDevice {
    pub upstream_id: String,
    pub name: String,
    pub room_name: Option<String>,
    pub supported_functions: Vec<String>,
    pub online: bool,
}

/// Paginated response page returned by an account sync client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncPage {
    pub homes: Vec<String>,
    pub devices: Vec<UpstreamDevice>,
    pub next_cursor: Option<String>,
}

/// Substitution boundary for paginated cloud account imports.
pub trait CloudSyncSource {
    fn fetch_page(
        &mut self,
        account: &AccountKey,
        cursor: Option<&str>,
    ) -> Result<SyncPage, CloudError>;
}

/// Collected paginated sync snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncSnapshot {
    pub homes: Vec<String>,
    pub devices: Vec<UpstreamDevice>,
    pub pages_fetched: usize,
    pub last_cursor: Option<String>,
}

/// Fetch all pages (bounded by `max_pages`) without looping forever.
pub fn fetch_all_pages(
    account: &AccountKey,
    source: &mut dyn CloudSyncSource,
    max_pages: usize,
) -> Result<SyncSnapshot, CloudError> {
    let mut homes = Vec::new();
    let mut devices = Vec::new();
    let mut cursor: Option<String> = None;
    let mut seen_cursors = HashSet::new();
    let mut pages_fetched = 0usize;

    for _ in 0..max_pages.max(1) {
        let page = source.fetch_page(account, cursor.as_deref())?;
        pages_fetched += 1;
        homes.extend(page.homes);
        devices.extend(page.devices);
        match page.next_cursor {
            Some(next) if seen_cursors.insert(next.clone()) => cursor = Some(next),
            _ => {
                return Ok(SyncSnapshot {
                    homes,
                    devices,
                    pages_fetched,
                    last_cursor: cursor,
                });
            }
        }
    }
    Ok(SyncSnapshot {
        homes,
        devices,
        pages_fetched,
        last_cursor: cursor,
    })
}

/// Local device metadata preserved across cloud resyncs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalDeviceState {
    pub local_id: String,
    pub verified_vendor_id: String,
    pub local_label: String,
    pub groups: Vec<String>,
    pub controls_enabled: bool,
}

/// Outcome of resyncing upstream devices while preserving local labels and groups.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResyncReport {
    pub preserved_devices: Vec<LocalDeviceState>,
    pub removed_preview: Vec<String>,
    pub disabled_controls: Vec<String>,
}

/// Match imported devices to local records; require owner confirmation when ambiguous.
pub fn match_upstream_to_local<'a>(
    upstream_id: &str,
    locals: &'a [LocalDeviceState],
    owner_confirmed: bool,
) -> Result<Option<&'a LocalDeviceState>, CloudError> {
    let hits: Vec<&LocalDeviceState> = locals
        .iter()
        .filter(|l| l.verified_vendor_id == upstream_id)
        .collect();
    match hits.as_slice() {
        [] => Ok(None),
        [exact] => Ok(Some(exact)),
        _ if owner_confirmed => Ok(hits.first().copied()),
        _ => Err(CloudError::AmbiguousDeviceMatch(upstream_id.to_owned())),
    }
}

/// Merge an upstream snapshot while preserving local labels/groups and previewing removals.
pub fn resync_preserving_local(
    locals: &[LocalDeviceState],
    upstream: &[UpstreamDevice],
) -> ResyncReport {
    let upstream_map: BTreeMap<&str, &UpstreamDevice> = upstream
        .iter()
        .map(|u| (u.upstream_id.as_str(), u))
        .collect();
    let mut preserved = Vec::with_capacity(locals.len());
    let mut removed_preview = Vec::new();
    let mut disabled_controls = Vec::new();

    for local in locals {
        let mut next = local.clone();
        match upstream_map.get(local.verified_vendor_id.as_str()) {
            Some(up) => {
                // Preserve local_label and groups verbatim; disable controls if offline/unavailable.
                if !up.online {
                    next.controls_enabled = false;
                    disabled_controls.push(local.local_id.clone());
                }
            }
            None => {
                next.controls_enabled = false;
                removed_preview.push(local.local_id.clone());
                disabled_controls.push(local.local_id.clone());
            }
        }
        preserved.push(next);
    }

    ResyncReport {
        preserved_devices: preserved,
        removed_preview,
        disabled_controls,
    }
}

/// Cloud fallback decision distinguishing pre-dispatch LAN loss from post-dispatch timeout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FallbackDecision {
    UseLan,
    UseCloudPreDispatch,
    NoReplayYieldUnknown,
    Unavailable,
}

/// Allow cloud fallback only pre-dispatch for verified equivalent capabilities.
pub fn decide_cloud_fallback(
    lan_already_dispatched: bool,
    lan_available: bool,
    cloud_verified_equivalent: bool,
    cloud_available: bool,
) -> FallbackDecision {
    if lan_already_dispatched {
        return FallbackDecision::NoReplayYieldUnknown;
    }
    if lan_available {
        return FallbackDecision::UseLan;
    }
    if cloud_verified_equivalent && cloud_available {
        return FallbackDecision::UseCloudPreDispatch;
    }
    FallbackDecision::Unavailable
}
