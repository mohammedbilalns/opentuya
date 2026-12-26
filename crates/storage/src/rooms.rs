//! Room, independent channel label, and explicit channel-group persistence.

use crate::error::StorageError;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::collections::HashSet;
use tuya_domain::{ChannelId, DisplayName, HomeId};

/// Stored room row scoped to one home.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomRecord {
    pub home_id: HomeId,
    pub id: String,
    pub name: DisplayName,
}

/// Create a room in `home_id`.
pub fn create_room(
    conn: &Connection,
    home_id: &HomeId,
    room_id: &str,
    name: &DisplayName,
) -> Result<RoomRecord, StorageError> {
    if room_id.trim().is_empty() {
        return Err(StorageError::Invariant {
            message: "room id must not be empty".to_owned(),
        });
    }
    conn.execute(
        "INSERT INTO rooms (home_id, id, name) VALUES (?1, ?2, ?3);",
        params![home_id.as_str(), room_id, name.as_str()],
    )?;
    Ok(RoomRecord {
        home_id: home_id.clone(),
        id: room_id.to_owned(),
        name: name.clone(),
    })
}

/// Rename a room without affecting any physical devices or channels.
pub fn rename_room(
    conn: &Connection,
    home_id: &HomeId,
    room_id: &str,
    new_name: &DisplayName,
) -> Result<(), StorageError> {
    let updated = conn.execute(
        "UPDATE rooms SET name = ?1 WHERE home_id = ?2 AND id = ?3;",
        params![new_name.as_str(), home_id.as_str(), room_id],
    )?;
    if updated != 1 {
        return Err(StorageError::Invariant {
            message: format!("room {room_id} not found in home {home_id}"),
        });
    }
    Ok(())
}

/// Remove a room atomically after clearing `room_id` on matching channels.
///
/// Physical devices and channels are preserved as unassigned.
pub fn remove_room(
    conn: &mut Connection,
    home_id: &HomeId,
    room_id: &str,
) -> Result<(), StorageError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(
        "UPDATE channels SET room_id = NULL WHERE home_id = ?1 AND room_id = ?2;",
        params![home_id.as_str(), room_id],
    )?;
    let deleted = tx.execute(
        "DELETE FROM rooms WHERE home_id = ?1 AND id = ?2;",
        params![home_id.as_str(), room_id],
    )?;
    if deleted != 1 {
        return Err(StorageError::Invariant {
            message: format!("room {room_id} not found in home {home_id}"),
        });
    }
    tx.commit()?;
    Ok(())
}

/// Assign a channel's room and independent display label.
pub fn assign_channel_room_and_label(
    conn: &Connection,
    home_id: &HomeId,
    channel_id: &ChannelId,
    room_id: Option<&str>,
    label: &DisplayName,
) -> Result<(), StorageError> {
    let updated = conn.execute(
        "UPDATE channels SET room_id = ?1, name = ?2 WHERE home_id = ?3 AND id = ?4;",
        params![
            room_id,
            label.as_str(),
            home_id.as_str(),
            channel_id.as_str()
        ],
    )?;
    if updated != 1 {
        return Err(StorageError::Invariant {
            message: format!("channel {channel_id} not found in home {home_id}"),
        });
    }
    Ok(())
}

/// Create an explicit home-scoped channel group, removing duplicate members once.
pub fn create_group(
    conn: &mut Connection,
    home_id: &HomeId,
    group_id: &str,
    name: &DisplayName,
    channel_ids: &[ChannelId],
) -> Result<Vec<ChannelId>, StorageError> {
    if group_id.trim().is_empty() {
        return Err(StorageError::Invariant {
            message: "group id must not be empty".to_owned(),
        });
    }
    let mut unique = Vec::with_capacity(channel_ids.len());
    let mut seen = HashSet::with_capacity(channel_ids.len());
    for ch in channel_ids {
        if seen.insert(ch.clone()) {
            unique.push(ch.clone());
        }
    }

    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(
        "INSERT INTO channel_groups (home_id, id, name) VALUES (?1, ?2, ?3);",
        params![home_id.as_str(), group_id, name.as_str()],
    )?;
    for ch in &unique {
        tx.execute(
            "INSERT INTO group_channels (home_id, group_id, channel_id) VALUES (?1, ?2, ?3);",
            params![home_id.as_str(), group_id, ch.as_str()],
        )?;
    }
    tx.commit()?;
    Ok(unique)
}

/// Resolve all unique channels currently in `group_id`.
pub fn list_group_channels(
    conn: &Connection,
    home_id: &HomeId,
    group_id: &str,
) -> Result<Vec<ChannelId>, StorageError> {
    let exists: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM channel_groups WHERE home_id = ?1 AND id = ?2;",
            params![home_id.as_str(), group_id],
            |r| r.get(0),
        )
        .optional()?;
    if exists.is_none() {
        return Err(StorageError::Invariant {
            message: format!("group {group_id} not found in home {home_id}"),
        });
    }
    let mut stmt = conn.prepare(
        "SELECT channel_id FROM group_channels
         WHERE home_id = ?1 AND group_id = ?2
         ORDER BY channel_id;",
    )?;
    let rows = stmt
        .query_map(params![home_id.as_str(), group_id], |r| {
            r.get::<_, String>(0)
        })?
        .collect::<Result<Vec<_>, _>>()?;
    rows.into_iter()
        .map(|raw| {
            ChannelId::new(raw).map_err(|err| StorageError::Invariant {
                message: format!("invalid stored channel_id: {err}"),
            })
        })
        .collect()
}

/// Return automatic group suggestions: verified `switch` channels only.
///
/// Explicitly excludes `master_switch` and `unknown` properties.
pub fn suggest_group_channels(
    conn: &Connection,
    home_id: &HomeId,
) -> Result<Vec<ChannelId>, StorageError> {
    let mut stmt = conn.prepare(
        "SELECT id FROM channels
         WHERE home_id = ?1
           AND kind = 'switch'
           AND (lan_verified = 1 OR cloud_verified = 1)
         ORDER BY name, id;",
    )?;
    let rows = stmt
        .query_map(params![home_id.as_str()], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    rows.into_iter()
        .map(|raw| {
            ChannelId::new(raw).map_err(|err| StorageError::Invariant {
                message: format!("invalid stored channel_id: {err}"),
            })
        })
        .collect()
}
