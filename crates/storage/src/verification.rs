//! Independent local (LAN) and cloud write verification persistence.

use crate::error::StorageError;
use rusqlite::{Connection, OptionalExtension, params};
use tuya_domain::{ChannelId, HomeId};

/// Persisted verification flags for a single channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelVerification {
    pub lan_verified: bool,
    pub cloud_verified: bool,
}

/// Read current LAN and cloud verification flags for a channel.
pub fn get_channel_verification(
    conn: &Connection,
    home_id: &HomeId,
    channel_id: &ChannelId,
) -> Result<ChannelVerification, StorageError> {
    let row: Option<(i64, i64)> = conn
        .query_row(
            "SELECT lan_verified, cloud_verified
             FROM channels
             WHERE home_id = ?1 AND id = ?2;",
            params![home_id.as_str(), channel_id.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let (lan, cloud) = row.ok_or_else(|| StorageError::Invariant {
        message: format!("channel {channel_id} not found in home {home_id}"),
    })?;
    Ok(ChannelVerification {
        lan_verified: lan == 1,
        cloud_verified: cloud == 1,
    })
}

/// Update `lan_verified` without modifying `cloud_verified`.
pub fn set_channel_lan_verified(
    conn: &Connection,
    home_id: &HomeId,
    channel_id: &ChannelId,
    verified: bool,
) -> Result<(), StorageError> {
    let updated = conn.execute(
        "UPDATE channels SET lan_verified = ?1 WHERE home_id = ?2 AND id = ?3;",
        params![i64::from(verified), home_id.as_str(), channel_id.as_str()],
    )?;
    if updated != 1 {
        return Err(StorageError::Invariant {
            message: format!("channel {channel_id} not found in home {home_id}"),
        });
    }
    Ok(())
}

/// Update `cloud_verified` without modifying `lan_verified`.
pub fn set_channel_cloud_verified(
    conn: &Connection,
    home_id: &HomeId,
    channel_id: &ChannelId,
    verified: bool,
) -> Result<(), StorageError> {
    let updated = conn.execute(
        "UPDATE channels SET cloud_verified = ?1 WHERE home_id = ?2 AND id = ?3;",
        params![i64::from(verified), home_id.as_str(), channel_id.as_str()],
    )?;
    if updated != 1 {
        return Err(StorageError::Invariant {
            message: format!("channel {channel_id} not found in home {home_id}"),
        });
    }
    Ok(())
}
