//! Local device removal with impact preview while leaving vendor pairing intact.

use crate::error::StorageError;
use crate::secrets::{SecretRef, SecretStore};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use tuya_domain::trace::mask_identifier;
use tuya_domain::{DeviceId, HomeId};

/// Group impacted by removing a local device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AffectedGroup {
    pub id: String,
    pub name: String,
}

/// Preview of local records affected when removing a device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovalPreview {
    pub device_id: DeviceId,
    pub name: String,
    pub masked_vendor_id: String,
    pub channel_count: usize,
    pub affected_groups: Vec<AffectedGroup>,
    pub affected_grants: usize,
    pub affected_schedules: usize,
    /// Local removal never unpairs or resets the physical vendor device.
    pub vendor_pairing_preserved: bool,
}

/// Outcome of confirming local device removal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovalResult {
    pub preview: RemovalPreview,
    pub credential_deleted: bool,
    pub vendor_pairing_preserved: bool,
}

/// Collect affected channels, groups, grants, and schedules before local removal.
pub fn preview_device_removal(
    conn: &Connection,
    home_id: &HomeId,
    device_id: &DeviceId,
) -> Result<RemovalPreview, StorageError> {
    let (name, vendor_id): (String, String) = conn
        .query_row(
            "SELECT name, vendor_id FROM devices WHERE home_id = ?1 AND id = ?2;",
            params![home_id.as_str(), device_id.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .ok_or_else(|| StorageError::DeviceNotFound(device_id.to_string()))?;

    let channel_count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM channels WHERE home_id = ?1 AND device_id = ?2;",
        params![home_id.as_str(), device_id.as_str()],
        |row| row.get(0),
    )?;

    let mut group_stmt = conn.prepare(
        "SELECT DISTINCT g.id, g.name
         FROM channel_groups AS g
         JOIN group_channels AS gc ON gc.home_id = g.home_id AND gc.group_id = g.id
         JOIN channels AS c ON c.home_id = gc.home_id AND c.id = gc.channel_id
         WHERE c.home_id = ?1 AND c.device_id = ?2
         ORDER BY g.name, g.id;",
    )?;
    let affected_groups = group_stmt
        .query_map(params![home_id.as_str(), device_id.as_str()], |row| {
            Ok(AffectedGroup {
                id: row.get(0)?,
                name: row.get(1)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;

    let affected_grants: i64 = conn.query_row(
        "SELECT COUNT(*)
         FROM grants AS gr
         JOIN channels AS c ON c.home_id = gr.home_id AND c.id = gr.channel_id
         WHERE c.home_id = ?1 AND c.device_id = ?2;",
        params![home_id.as_str(), device_id.as_str()],
        |row| row.get(0),
    )?;

    let affected_schedules = count_affected_schedules(conn, home_id, device_id)?;

    Ok(RemovalPreview {
        device_id: device_id.clone(),
        name,
        masked_vendor_id: mask_identifier(&vendor_id),
        channel_count: usize::try_from(channel_count).unwrap_or(0),
        affected_groups,
        affected_grants: usize::try_from(affected_grants).unwrap_or(0),
        affected_schedules,
        vendor_pairing_preserved: true,
    })
}

/// Remove a device locally after confirmation and retire its stored credential.
///
/// Vendor/Smart Life pairing is intentionally left untouched.
pub fn remove_device_local(
    conn: &mut Connection,
    store: &dyn SecretStore,
    home_id: &HomeId,
    device_id: &DeviceId,
    confirmed: bool,
) -> Result<RemovalResult, StorageError> {
    if !confirmed {
        return Err(StorageError::ConfirmationRequired);
    }
    let preview = preview_device_removal(conn, home_id, device_id)?;

    let key_ref: Option<String> = {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let stored_ref: Option<String> = tx
            .query_row(
                "SELECT key_ref FROM devices WHERE home_id = ?1 AND id = ?2;",
                params![home_id.as_str(), device_id.as_str()],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| StorageError::DeviceNotFound(device_id.to_string()))?;
        tx.execute(
            "INSERT INTO audit_events (home_id, actor_id, action, target_id, outcome, created_ms)
             VALUES (?1, NULL, 'device.remove_local', ?2, 'removed', 0);",
            params![home_id.as_str(), device_id.as_str()],
        )?;
        tx.execute(
            "DELETE FROM devices WHERE home_id = ?1 AND id = ?2;",
            params![home_id.as_str(), device_id.as_str()],
        )?;
        tx.commit()?;
        stored_ref
    };

    let credential_deleted = match key_ref.as_deref() {
        Some(raw) => store.delete(&SecretRef::from_stored(raw)).is_ok(),
        None => true,
    };

    Ok(RemovalResult {
        preview,
        credential_deleted,
        vendor_pairing_preserved: true,
    })
}

fn count_affected_schedules(
    conn: &Connection,
    home_id: &HomeId,
    device_id: &DeviceId,
) -> Result<usize, StorageError> {
    // Migration 004 adds automation `actions`; on schema v1 return 0.
    let has_actions: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'actions';",
        [],
        |row| row.get(0),
    )?;
    if has_actions == 0 {
        return Ok(0);
    }
    let count: i64 = conn.query_row(
        "SELECT COUNT(DISTINCT a.automation_id)
         FROM actions AS a
         JOIN channels AS c ON c.home_id = a.home_id AND c.id = a.channel_id
         WHERE c.home_id = ?1 AND c.device_id = ?2;",
        params![home_id.as_str(), device_id.as_str()],
        |row| row.get(0),
    )?;
    Ok(usize::try_from(count).unwrap_or(0))
}
