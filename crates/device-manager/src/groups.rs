//! Group resolution, pre-dispatch all-target authorization, bulk results, and reviewed retries.

use std::collections::HashSet;
use std::error::Error;
use std::fmt;
use std::fmt::Write as _;
use tuya_domain::{Channel, ChannelId, ChannelKind, HomeId, PropertyValue, RequestId, UserId};

/// Per-channel outcome category reported by a bulk action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BulkChannelStatus {
    Confirmed,
    Unavailable,
    Failed,
    Unknown,
}

/// Outcome record for a single channel inside a bulk group execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BulkChannelResult {
    pub channel_id: ChannelId,
    pub request_id: RequestId,
    pub status: BulkChannelStatus,
    pub detail: String,
}

/// Grouped report displaying confirmed, unavailable, failed, and uncertain targets separately.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BulkReport {
    pub group_request_id: RequestId,
    pub confirmed: Vec<BulkChannelResult>,
    pub unavailable: Vec<BulkChannelResult>,
    pub failed: Vec<BulkChannelResult>,
    pub unknown: Vec<BulkChannelResult>,
}

impl BulkReport {
    /// Format a human-readable summary separating failures and uncertain outcomes.
    pub fn format_summary(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "group={} confirmed={} unavailable={} failed={} unknown={}",
            self.group_request_id,
            self.confirmed.len(),
            self.unavailable.len(),
            self.failed.len(),
            self.unknown.len()
        );
        for (label, list) in [
            ("confirmed", &self.confirmed),
            ("unavailable", &self.unavailable),
            ("failed", &self.failed),
            ("unknown", &self.unknown),
        ] {
            for item in list {
                let _ = writeln!(
                    out,
                    "  [{label}] channel={} req={} detail={}",
                    item.channel_id, item.request_id, item.detail
                );
            }
        }
        out
    }
}

/// Pre-dispatch rejection errors for bulk actions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BulkError {
    EmptyGroup,
    ForbiddenChannel { channel_id: ChannelId },
    InvalidRequestId(String),
}

impl fmt::Display for BulkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyGroup => f.write_str("group contains no target channels"),
            Self::ForbiddenChannel { channel_id } => write!(
                f,
                "group rejected before dispatch: unauthorized channel {channel_id}"
            ),
            Self::InvalidRequestId(msg) => write!(f, "invalid request id: {msg}"),
        }
    }
}

impl Error for BulkError {}

/// Single-channel authorization and execution hooks for bulk dispatch.
pub trait BulkExecutor {
    fn may_control(&self, home_id: &HomeId, actor_id: &UserId, channel_id: &ChannelId) -> bool;
    fn execute_channel(
        &mut self,
        request_id: &RequestId,
        channel_id: &ChannelId,
        value: &PropertyValue,
    ) -> (BulkChannelStatus, String);
}

/// Resolve group membership once and drop duplicates while preserving order.
pub fn dedupe_targets(targets: &[ChannelId]) -> Vec<ChannelId> {
    let mut seen = HashSet::with_capacity(targets.len());
    let mut unique = Vec::with_capacity(targets.len());
    for target in targets {
        if seen.insert(target.clone()) {
            unique.push(target.clone());
        }
    }
    unique
}

/// Suggest channels safe for automatic group selection (excludes master and unknown).
pub fn suggest_safe_group_targets(channels: &[Channel]) -> Vec<ChannelId> {
    channels
        .iter()
        .filter(|ch| {
            ch.kind() == ChannelKind::Switch && (ch.is_lan_writable() || ch.is_cloud_writable())
        })
        .map(|ch| ch.id().clone())
        .collect()
}

/// Execute a bulk command after deduplicating and authorizing every target before dispatch.
///
/// If any target is unauthorized, the whole request fails before a single channel write runs.
pub fn execute_bulk_command(
    home_id: &HomeId,
    actor_id: &UserId,
    group_request_id: RequestId,
    targets: &[ChannelId],
    value: &PropertyValue,
    executor: &mut dyn BulkExecutor,
) -> Result<BulkReport, BulkError> {
    let unique = dedupe_targets(targets);
    if unique.is_empty() {
        return Err(BulkError::EmptyGroup);
    }
    for channel_id in &unique {
        if !executor.may_control(home_id, actor_id, channel_id) {
            return Err(BulkError::ForbiddenChannel {
                channel_id: channel_id.clone(),
            });
        }
    }

    let mut report = BulkReport {
        group_request_id: group_request_id.clone(),
        confirmed: Vec::new(),
        unavailable: Vec::new(),
        failed: Vec::new(),
        unknown: Vec::new(),
    };
    for (idx, channel_id) in unique.into_iter().enumerate() {
        let child_req = RequestId::new(format!("{group_request_id}_{idx}"))
            .map_err(|e| BulkError::InvalidRequestId(e.to_string()))?;
        let (status, detail) = executor.execute_channel(&child_req, &channel_id, value);
        let entry = BulkChannelResult {
            channel_id,
            request_id: child_req,
            status,
            detail,
        };
        match status {
            BulkChannelStatus::Confirmed => report.confirmed.push(entry),
            BulkChannelStatus::Unavailable => report.unavailable.push(entry),
            BulkChannelStatus::Failed => report.failed.push(entry),
            BulkChannelStatus::Unknown => report.unknown.push(entry),
        }
    }
    Ok(report)
}

/// Build fresh retry targets ONLY for reviewed failed/unavailable/unknown channels.
pub fn build_reviewed_retry(
    previous: &BulkReport,
    reviewed_channels: &[ChannelId],
    new_group_request_id: &RequestId,
) -> Result<Vec<(RequestId, ChannelId)>, BulkError> {
    let allowed: HashSet<&ChannelId> = previous
        .unavailable
        .iter()
        .chain(previous.failed.iter())
        .chain(previous.unknown.iter())
        .map(|item| &item.channel_id)
        .collect();
    let reviewed = dedupe_targets(reviewed_channels);
    let mut plan = Vec::new();
    for channel_id in reviewed {
        if !allowed.contains(&channel_id) {
            continue;
        }
        let fresh_id = RequestId::new(format!("{new_group_request_id}_{}", plan.len()))
            .map_err(|e| BulkError::InvalidRequestId(e.to_string()))?;
        plan.push((fresh_id, channel_id));
    }
    Ok(plan)
}
