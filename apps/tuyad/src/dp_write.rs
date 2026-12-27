//! Home-scoped authorization and verified LAN targets for boolean writes.

use crate::backend::now_ms;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{BTreeMap, HashSet};
use tuya_domain::{ChannelId, HomeId, UserId};
use tuya_ipc::ErrorCode;
use tuya_storage::list_authorized_channels;

pub(crate) type CommandError = (ErrorCode, String);

pub(crate) fn internal_error(error: impl std::fmt::Display) -> CommandError {
    (ErrorCode::InternalError, error.to_string())
}

pub(crate) struct WriteAccess {
    controllable: Option<HashSet<ChannelId>>,
}

impl WriteAccess {
    pub(crate) fn load(
        conn: &Connection,
        home: &HomeId,
        actor: &UserId,
    ) -> Result<Self, CommandError> {
        let owner: Option<String> = conn
            .query_row(
                "SELECT owner_id FROM homes WHERE id = ?1;",
                [home.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(internal_error)?;
        let owner = owner.ok_or_else(|| (ErrorCode::NotFound, "home not found".to_owned()))?;
        let controllable = if owner == actor.as_str() {
            None
        } else {
            let channels =
                list_authorized_channels(conn, home, actor, now_ms()).map_err(internal_error)?;
            Some(
                channels
                    .into_iter()
                    .filter(|channel| channel.may_control)
                    .map(|channel| channel.id)
                    .collect(),
            )
        };
        Ok(Self { controllable })
    }

    pub(crate) fn require_control(&self, channels: &[ChannelId]) -> Result<(), CommandError> {
        if self.controllable.as_ref().is_some_and(|allowed| {
            allowed.is_empty() || channels.iter().any(|channel| !allowed.contains(channel))
        }) {
            return Err((
                ErrorCode::Forbidden,
                "control permission is required".to_owned(),
            ));
        }
        Ok(())
    }
}

pub(crate) struct DeviceTargets {
    pub(crate) device_id: String,
    pub(crate) key_ref: Option<String>,
    pub(crate) channels: Vec<ChannelId>,
}

pub(crate) fn locate_devices(
    conn: &Connection,
    home: &HomeId,
    channels: &[ChannelId],
    expected_revision: Option<u64>,
) -> Result<Vec<DeviceTargets>, CommandError> {
    let mut stmt = conn
        .prepare_cached(
            "SELECT c.device_id, d.key_ref, COALESCE(o.revision, 0)
         FROM channels AS c
         JOIN devices AS d ON d.home_id = c.home_id AND d.id = c.device_id
         LEFT JOIN observations AS o ON o.home_id = c.home_id AND o.channel_id = c.id
         WHERE c.home_id = ?1 AND c.id = ?2;",
        )
        .map_err(internal_error)?;
    let mut devices: BTreeMap<String, DeviceTargets> = BTreeMap::new();
    for channel in channels {
        let (device_id, key_ref, revision): (String, Option<String>, i64) = stmt
            .query_row(params![home.as_str(), channel.as_str()], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .optional()
            .map_err(internal_error)?
            .ok_or_else(|| (ErrorCode::NotFound, "channel not found".to_owned()))?;
        check_revision(expected_revision, revision)?;
        devices
            .entry(device_id.clone())
            .or_insert_with(|| DeviceTargets {
                device_id,
                key_ref,
                channels: Vec::new(),
            })
            .channels
            .push(channel.clone());
    }
    Ok(devices.into_values().collect())
}

pub(crate) struct DeviceEndpoint {
    pub(crate) vendor_id: String,
    pub(crate) addr: String,
    pub(crate) protocol: Option<String>,
}

pub(crate) fn load_endpoint(
    conn: &Connection,
    home: &HomeId,
    target: &DeviceTargets,
) -> Result<DeviceEndpoint, CommandError> {
    let (vendor_id, host, protocol, key_ref): (String, Option<String>, Option<String>, Option<String>) =
        conn.query_row(
            "SELECT vendor_id, host_hint, protocol, key_ref FROM devices WHERE home_id = ?1 AND id = ?2;",
            params![home.as_str(), target.device_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()
        .map_err(internal_error)?
        .ok_or_else(|| (ErrorCode::NotFound, "device not found".to_owned()))?;
    if key_ref != target.key_ref {
        return Err((
            ErrorCode::Busy,
            "device credential changed while the command waited".to_owned(),
        ));
    }
    let addr = host
        .filter(|host| !host.trim().is_empty())
        .ok_or_else(|| (ErrorCode::Offline, "device missing IP host hint".to_owned()))?;
    Ok(DeviceEndpoint {
        vendor_id,
        addr,
        protocol,
    })
}

pub(crate) fn checked_lan_dp(
    conn: &Connection,
    home: &HomeId,
    device_id: &str,
    actor: &UserId,
    channel: &ChannelId,
    command_id: &str,
    expected_revision: Option<u64>,
) -> Result<u16, CommandError> {
    let (kind, verified, lan_dp, revision, status): (
        String,
        bool,
        Option<i64>,
        i64,
        Option<String>,
    ) = conn
        .prepare_cached(
            "SELECT c.kind, c.lan_verified, c.lan_dp, COALESCE(o.revision, 0), q.status
             FROM channels AS c
             LEFT JOIN observations AS o ON o.home_id = c.home_id AND o.channel_id = c.id
             LEFT JOIN commands AS q ON q.home_id = c.home_id AND q.channel_id = c.id
               AND q.actor_id = ?4 AND q.request_id = ?5
             WHERE c.home_id = ?1 AND c.device_id = ?2 AND c.id = ?3;",
        )
        .map_err(internal_error)?
        .query_row(
            params![
                home.as_str(),
                device_id,
                channel.as_str(),
                actor.as_str(),
                command_id
            ],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .optional()
        .map_err(internal_error)?
        .ok_or_else(|| {
            (
                ErrorCode::NotFound,
                "channel is no longer on this device".to_owned(),
            )
        })?;
    match status.as_deref() {
        Some("pending") => {}
        Some("cancelled") => {
            return Err((ErrorCode::Forbidden, "command was cancelled".to_owned()));
        }
        _ => return Err(internal_error("command is missing or already completed")),
    }
    if kind != "switch" || !verified {
        return Err((
            ErrorCode::Unsupported,
            "channel is unverified or read-only".to_owned(),
        ));
    }
    check_revision(expected_revision, revision)?;
    lan_dp
        .and_then(|dp| u16::try_from(dp).ok())
        .ok_or_else(|| (ErrorCode::Unsupported, "missing LAN DP".to_owned()))
}

fn check_revision(expected: Option<u64>, actual: i64) -> Result<(), CommandError> {
    if let Some(expected) = expected
        && Some(expected) != u64::try_from(actual).ok()
    {
        return Err((
            ErrorCode::RevisionConflict,
            format!("stale revision: expected {expected}, actual {actual}"),
        ));
    }
    Ok(())
}
