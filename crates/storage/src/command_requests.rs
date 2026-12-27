//! Durable IPC request reservation and ordered channel outcomes.

use crate::commands::{StoredCommand, StoredCommandStatus, insert_pending_command_in_group};
use crate::error::StorageError;
use rusqlite::{Connection, OptionalExtension, params};

/// An IPC request ID is scoped to its authenticated actor and home.
#[derive(Clone, Copy)]
pub struct CommandRequestKey<'a> {
    pub home_id: &'a str,
    pub actor_id: &'a str,
    pub request_id: &'a str,
}

/// Stored payload fingerprint and whether all channel outcomes are terminal.
pub struct StoredRequest {
    pub payload_json: String,
    pub complete: bool,
}

/// One immutable target of a request, with its outcome when available.
pub struct RequestTarget {
    pub channel_id: String,
    pub result_json: Option<String>,
}

pub fn get_request(
    conn: &Connection,
    key: CommandRequestKey<'_>,
) -> Result<Option<StoredRequest>, StorageError> {
    Ok(conn
        .query_row(
            "SELECT payload_json, finished_ms IS NOT NULL FROM command_requests
             WHERE home_id = ?1 AND actor_id = ?2 AND request_id = ?3;",
            params![key.home_id, key.actor_id, key.request_id],
            |row| {
                Ok(StoredRequest {
                    payload_json: row.get(0)?,
                    complete: row.get(1)?,
                })
            },
        )
        .optional()?)
}

/// Insert the request and reserve its ID inside the caller's transaction.
pub fn insert_request(
    conn: &Connection,
    key: CommandRequestKey<'_>,
    payload_json: &str,
    now_ms: i64,
) -> Result<(), StorageError> {
    conn.execute(
        "INSERT INTO command_requests (home_id, actor_id, request_id, payload_json, created_ms)
         VALUES (?1, ?2, ?3, ?4, ?5);",
        params![
            key.home_id,
            key.actor_id,
            key.request_id,
            payload_json,
            now_ms
        ],
    )?;
    Ok(())
}

/// Persist an immutable target and its pending command in the reservation transaction.
pub fn insert_target(
    conn: &Connection,
    key: CommandRequestKey<'_>,
    position: usize,
    command: &StoredCommand,
) -> Result<(), StorageError> {
    let position = i64::try_from(position).map_err(|_| StorageError::Invariant {
        message: "command target position exceeds SQLite integer range".to_owned(),
    })?;
    conn.execute(
        "INSERT INTO command_request_targets (home_id, actor_id, request_id, channel_id, position)
         VALUES (?1, ?2, ?3, ?4, ?5);",
        params![
            key.home_id,
            key.actor_id,
            key.request_id,
            command.channel_id,
            position
        ],
    )?;
    let group_request_id = (key.request_id != command.request_id).then_some(key.request_id);
    insert_pending_command_in_group(conn, command, group_request_id)
}

pub fn list_targets(
    conn: &Connection,
    key: CommandRequestKey<'_>,
) -> Result<Vec<RequestTarget>, StorageError> {
    let mut stmt = conn.prepare_cached(
        "SELECT channel_id, result_json FROM command_request_targets
         WHERE home_id = ?1 AND actor_id = ?2 AND request_id = ?3 ORDER BY position;",
    )?;
    let targets = stmt
        .query_map(params![key.home_id, key.actor_id, key.request_id], |row| {
            Ok(RequestTarget {
                channel_id: row.get(0)?,
                result_json: row.get(1)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    Ok(targets)
}

/// Terminal outcome written alongside the device's observations and audit event.
pub struct TargetCompletion<'a> {
    pub channel_id: &'a str,
    pub command_id: &'a str,
    pub status: StoredCommandStatus,
    pub audit_outcome: &'a str,
    pub result_json: &'a str,
}

/// Update the request target, command history, and audit inside the device transaction.
pub fn finish_target(
    conn: &Connection,
    key: CommandRequestKey<'_>,
    completed: TargetCompletion<'_>,
    now_ms: i64,
) -> Result<(), StorageError> {
    let updated = conn
        .prepare_cached(
            "UPDATE command_request_targets SET result_json = ?1
         WHERE home_id = ?2 AND actor_id = ?3 AND request_id = ?4
           AND channel_id = ?5 AND result_json IS NULL;",
        )?
        .execute(params![
            completed.result_json,
            key.home_id,
            key.actor_id,
            key.request_id,
            completed.channel_id
        ])?;
    if updated != 1 {
        return Err(StorageError::Invariant {
            message: format!(
                "request target {} did not have a pending result",
                completed.channel_id
            ),
        });
    }
    let updated = conn
        .prepare_cached(
            "UPDATE commands SET status = ?1, finished_ms = ?2
         WHERE home_id = ?3 AND actor_id = ?4 AND request_id = ?5 AND channel_id = ?6;",
        )?
        .execute(params![
            completed.status.as_str(),
            now_ms,
            key.home_id,
            key.actor_id,
            completed.command_id,
            completed.channel_id
        ])?;
    if updated == 0 {
        let still_exists: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM channels WHERE home_id = ?1 AND id = ?2);",
            params![key.home_id, completed.channel_id],
            |row| row.get(0),
        )?;
        if still_exists {
            return Err(StorageError::Invariant {
                message: format!("pending command {} is missing", completed.command_id),
            });
        }
    }
    conn.prepare_cached(
        "INSERT INTO audit_events (home_id, actor_id, action, target_id, outcome, created_ms)
         VALUES (?1, ?2, 'channel.set', ?3, ?4, ?5);",
    )?
    .execute(params![
        key.home_id,
        key.actor_id,
        completed.channel_id,
        completed.audit_outcome,
        now_ms
    ])?;
    Ok(())
}

/// Complete the request once every independently committed device has an outcome.
pub fn finish_request_if_complete(
    conn: &Connection,
    key: CommandRequestKey<'_>,
    now_ms: i64,
) -> Result<(), StorageError> {
    conn.execute(
        "UPDATE command_requests SET finished_ms = ?1
         WHERE home_id = ?2 AND actor_id = ?3 AND request_id = ?4 AND finished_ms IS NULL
           AND NOT EXISTS (
             SELECT 1 FROM command_request_targets
             WHERE home_id = ?2 AND actor_id = ?3 AND request_id = ?4 AND result_json IS NULL
           );",
        params![now_ms, key.home_id, key.actor_id, key.request_id],
    )?;
    Ok(())
}

pub(crate) fn recover_interrupted(conn: &Connection, now_ms: i64) -> Result<(), StorageError> {
    conn.execute(
        "UPDATE command_request_targets
         SET result_json = json_object('status', 'unknown', 'detail', 'command interrupted before completion')
         WHERE result_json IS NULL;",
        [],
    )?;
    conn.execute(
        "UPDATE command_requests SET finished_ms = ?1 WHERE finished_ms IS NULL;",
        [now_ms],
    )?;
    Ok(())
}
