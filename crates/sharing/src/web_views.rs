//! Permission-filtered DTO projections ensuring zero secrets reach browser responses.

use crate::error::SharingError;
use crate::permissions::{GrantAccess, HomeAction, HomeRole, authorize, lookup_home_role};
use rusqlite::{Connection, params};
use serde::Serialize;
use std::collections::HashSet;
use tuya_domain::{HomeId, UserId};

/// Allowlisted home listing entry returned to the current session.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct HomeSummaryDto {
    pub id: String,
    pub name: String,
    pub role: String,
    pub visible_channel_count: usize,
    pub visible_device_count: usize,
}

/// Allowlisted channel reading returned to the browser (never includes keys or vendor IDs).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ChannelViewDto {
    pub id: String,
    pub name: String,
    pub device_name: String,
    pub room_id: Option<String>,
    pub value_json: Option<String>,
    pub observed_label: String,
    pub observed_ms: Option<i64>,
    pub revision: Option<i64>,
    pub may_control: bool,
}

/// Allowlisted group summary containing ONLY channels the user may view.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct GroupSummaryDto {
    pub id: String,
    pub name: String,
    pub channels: Vec<String>,
}

/// Allowlisted redacted activity row filtered to visible channels.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct AuditSummaryDto {
    pub seq: i64,
    pub action: String,
    pub target_id: Option<String>,
    pub outcome: String,
    pub created_ms: i64,
}

/// Combined permission-filtered home summary.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct HomeDetailSummaryDto {
    pub home_id: String,
    pub device_count: usize,
    pub device_names: Vec<String>,
    pub channels: Vec<ChannelViewDto>,
    pub groups: Vec<GroupSummaryDto>,
    pub activity: Vec<AuditSummaryDto>,
}

/// List ONLY homes where `user_id` is owner or an active non-expired member.
pub fn list_user_homes(
    conn: &Connection,
    user_id: &UserId,
    now_ms: u64,
) -> Result<Vec<HomeSummaryDto>, SharingError> {
    let now = i64::try_from(now_ms).unwrap_or(i64::MAX);
    let mut stmt = conn
        .prepare(
            "SELECT DISTINCT h.id, h.name
             FROM homes AS h
             LEFT JOIN members AS m ON m.home_id = h.id AND m.user_id = ?1
               AND (m.expires_ms IS NULL OR m.expires_ms > ?2)
             WHERE h.owner_id = ?1 OR m.user_id IS NOT NULL
             ORDER BY h.name, h.id;",
        )
        .map_err(|e| SharingError::Storage(e.to_string()))?;
    let rows = stmt
        .query_map(params![user_id.as_str(), now], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .map_err(|e| SharingError::Storage(e.to_string()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| SharingError::Storage(e.to_string()))?;

    let mut out = Vec::with_capacity(rows.len());
    for (id_raw, name) in rows {
        let home_id = HomeId::new(id_raw).map_err(|e| SharingError::Storage(e.to_string()))?;
        let Some(role) = lookup_home_role(conn, &home_id, user_id, now_ms)? else {
            continue;
        };
        let detail = list_filtered_summary(conn, &home_id, user_id, now_ms)?;
        out.push(HomeSummaryDto {
            id: home_id.to_string(),
            name,
            role: format!("{role:?}").to_ascii_lowercase(),
            visible_channel_count: detail.channels.len(),
            visible_device_count: detail.device_count,
        });
    }
    Ok(out)
}

/// Return device names, counts, channel readings, group contents, and activity filtered by grants.
pub fn list_filtered_summary(
    conn: &Connection,
    home_id: &HomeId,
    user_id: &UserId,
    now_ms: u64,
) -> Result<HomeDetailSummaryDto, SharingError> {
    let role = lookup_home_role(conn, home_id, user_id, now_ms)?;
    let Some(role) = role else {
        return Err(SharingError::Forbidden);
    };
    let channels = list_visible_channels(conn, home_id, user_id, role, now_ms)?;
    let visible_ids: HashSet<&str> = channels.iter().map(|c| c.id.as_str()).collect();
    let mut device_names_set: Vec<String> = Vec::new();
    for ch in &channels {
        if !device_names_set.contains(&ch.device_name) {
            device_names_set.push(ch.device_name.clone());
        }
    }
    device_names_set.sort();

    let groups = list_filtered_groups(conn, home_id, &visible_ids)?;
    let activity = list_filtered_activity(conn, home_id, role, &visible_ids)?;
    Ok(HomeDetailSummaryDto {
        home_id: home_id.to_string(),
        device_count: device_names_set.len(),
        device_names: device_names_set,
        channels,
        groups,
        activity,
    })
}

fn list_visible_channels(
    conn: &Connection,
    home_id: &HomeId,
    user_id: &UserId,
    role: HomeRole,
    now_ms: u64,
) -> Result<Vec<ChannelViewDto>, SharingError> {
    let now = i64::try_from(now_ms).unwrap_or(i64::MAX);
    let mut stmt = conn
        .prepare(
            "SELECT c.id, c.name, d.name, c.room_id, c.kind, c.lan_verified, c.cloud_verified,
                    g.access, o.value_json, o.observed_ms, o.revision
             FROM channels AS c
             JOIN devices AS d ON d.home_id = c.home_id AND d.id = c.device_id
             LEFT JOIN members AS m ON m.home_id = c.home_id AND m.user_id = ?2
               AND (m.expires_ms IS NULL OR m.expires_ms > ?3)
             LEFT JOIN grants AS g ON g.home_id = m.home_id AND g.user_id = m.user_id
               AND g.channel_id = c.id
             LEFT JOIN observations AS o ON o.home_id = c.home_id AND o.channel_id = c.id
             WHERE c.home_id = ?1
             ORDER BY c.name, c.id;",
        )
        .map_err(|e| SharingError::Storage(e.to_string()))?;
    let mut rows = stmt
        .query(params![home_id.as_str(), user_id.as_str(), now])
        .map_err(|e| SharingError::Storage(e.to_string()))?;
    let mut out = Vec::new();
    while let Some(r) = rows
        .next()
        .map_err(|e| SharingError::Storage(e.to_string()))?
    {
        let grant_raw: Option<String> =
            r.get(7).map_err(|e| SharingError::Storage(e.to_string()))?;
        let grant = grant_raw.as_deref().map(GrantAccess::parse).transpose()?;
        if !authorize(Some(role), HomeAction::ViewChannel { grant }) {
            continue;
        }
        let kind: String = r.get(4).map_err(|e| SharingError::Storage(e.to_string()))?;
        let lan_v: i64 = r.get(5).map_err(|e| SharingError::Storage(e.to_string()))?;
        let cloud_v: i64 = r.get(6).map_err(|e| SharingError::Storage(e.to_string()))?;
        let read_only = kind == "unknown" || (lan_v == 0 && cloud_v == 0);
        let may_control = authorize(Some(role), HomeAction::ControlChannel { grant, read_only });
        let value_json: Option<String> =
            r.get(8).map_err(|e| SharingError::Storage(e.to_string()))?;
        let observed_label = match value_json.as_deref() {
            Some("true") => "On".to_owned(),
            Some("false") => "Off".to_owned(),
            Some(_) => "Reported".to_owned(),
            None => "Unknown".to_owned(),
        };
        out.push(ChannelViewDto {
            id: r.get(0).map_err(|e| SharingError::Storage(e.to_string()))?,
            name: r.get(1).map_err(|e| SharingError::Storage(e.to_string()))?,
            device_name: r.get(2).map_err(|e| SharingError::Storage(e.to_string()))?,
            room_id: r.get(3).map_err(|e| SharingError::Storage(e.to_string()))?,
            value_json,
            observed_label,
            observed_ms: r.get(9).map_err(|e| SharingError::Storage(e.to_string()))?,
            revision: r
                .get(10)
                .map_err(|e| SharingError::Storage(e.to_string()))?,
            may_control,
        });
    }
    Ok(out)
}

fn list_filtered_groups(
    conn: &Connection,
    home_id: &HomeId,
    visible_ids: &HashSet<&str>,
) -> Result<Vec<GroupSummaryDto>, SharingError> {
    let mut stmt = conn
        .prepare(
            "SELECT g.id, g.name, gc.channel_id
             FROM channel_groups AS g
             LEFT JOIN group_channels AS gc ON gc.home_id = g.home_id AND gc.group_id = g.id
             WHERE g.home_id = ?1
             ORDER BY g.name, g.id, gc.channel_id;",
        )
        .map_err(|e| SharingError::Storage(e.to_string()))?;
    let mut rows = stmt
        .query(params![home_id.as_str()])
        .map_err(|e| SharingError::Storage(e.to_string()))?;
    let mut out: Vec<GroupSummaryDto> = Vec::new();
    while let Some(r) = rows
        .next()
        .map_err(|e| SharingError::Storage(e.to_string()))?
    {
        let id: String = r.get(0).map_err(|e| SharingError::Storage(e.to_string()))?;
        let name: String = r.get(1).map_err(|e| SharingError::Storage(e.to_string()))?;
        let ch: Option<String> = r.get(2).map_err(|e| SharingError::Storage(e.to_string()))?;
        let Some(ch) = ch else {
            continue;
        };
        if !visible_ids.contains(ch.as_str()) {
            continue;
        }
        if let Some(last) = out.last_mut().filter(|g| g.id == id) {
            last.channels.push(ch);
        } else {
            out.push(GroupSummaryDto {
                id,
                name,
                channels: vec![ch],
            });
        }
    }
    Ok(out)
}

fn list_filtered_activity(
    conn: &Connection,
    home_id: &HomeId,
    role: HomeRole,
    visible_ids: &HashSet<&str>,
) -> Result<Vec<AuditSummaryDto>, SharingError> {
    let mut stmt = conn
        .prepare(
            "SELECT seq, action, target_id, outcome, created_ms
             FROM audit_events
             WHERE home_id = ?1
             ORDER BY created_ms DESC, seq DESC
             LIMIT 100;",
        )
        .map_err(|e| SharingError::Storage(e.to_string()))?;
    let mut rows = stmt
        .query(params![home_id.as_str()])
        .map_err(|e| SharingError::Storage(e.to_string()))?;
    let mut out = Vec::new();
    while let Some(r) = rows
        .next()
        .map_err(|e| SharingError::Storage(e.to_string()))?
    {
        let target_id: Option<String> =
            r.get(2).map_err(|e| SharingError::Storage(e.to_string()))?;
        if role == HomeRole::Guest {
            let Some(ref target) = target_id else {
                continue;
            };
            if !visible_ids.contains(target.as_str()) {
                continue;
            }
        }
        out.push(AuditSummaryDto {
            seq: r.get(0).map_err(|e| SharingError::Storage(e.to_string()))?,
            action: r.get(1).map_err(|e| SharingError::Storage(e.to_string()))?,
            target_id,
            outcome: r.get(3).map_err(|e| SharingError::Storage(e.to_string()))?,
            created_ms: r.get(4).map_err(|e| SharingError::Storage(e.to_string()))?,
        });
    }
    Ok(out)
}
