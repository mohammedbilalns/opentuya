//! Durable command deduplication, observation upserts, and restart recovery.

use crate::error::StorageError;
use rusqlite::{Connection, TransactionBehavior, params};
use tuya_domain::{ChannelId, HomeId, ObservationSource, UserId};

/// Persisted command lifecycle status matching `docs/db.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoredCommandStatus {
    Pending,
    Confirmed,
    Failed,
    Unknown,
    Cancelled,
}

impl StoredCommandStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Confirmed => "confirmed",
            Self::Failed => "failed",
            Self::Unknown => "unknown",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, StorageError> {
        match raw {
            "pending" => Ok(Self::Pending),
            "confirmed" => Ok(Self::Confirmed),
            "failed" => Ok(Self::Failed),
            "unknown" => Ok(Self::Unknown),
            "cancelled" => Ok(Self::Cancelled),
            other => Err(StorageError::Invariant {
                message: format!("invalid stored command status {other:?}"),
            }),
        }
    }
}

/// Stored command record keyed by `(home_id, actor_id, request_id)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredCommand {
    pub home_id: String,
    pub actor_id: String,
    pub request_id: String,
    pub channel_id: String,
    pub expected_revision: Option<u64>,
    pub desired_json: String,
    pub status: StoredCommandStatus,
    pub created_ms: u64,
    pub finished_ms: Option<u64>,
}

/// Persisted observation record for one channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredObservation {
    pub value_json: String,
    pub source: ObservationSource,
    pub revision: u64,
    pub observed_ms: u64,
}

/// Look up a previously recorded command by its deduplication key.
pub fn get_command(
    conn: &Connection,
    home_id: &HomeId,
    actor_id: &UserId,
    request_id: &str,
) -> Result<Option<StoredCommand>, StorageError> {
    let mut stmt = conn.prepare(
        "SELECT channel_id, expected_revision, desired_json, status, created_ms, finished_ms
         FROM commands
         WHERE home_id = ?1 AND actor_id = ?2 AND request_id = ?3;",
    )?;
    let mut rows = stmt.query(params![home_id.as_str(), actor_id.as_str(), request_id])?;
    let Some(r) = rows.next()? else {
        return Ok(None);
    };
    let channel_id: String = r.get(0)?;
    let expected_rev: Option<i64> = r.get(1)?;
    let desired_json: String = r.get(2)?;
    let status_raw: String = r.get(3)?;
    let created_ms: i64 = r.get(4)?;
    let finished_ms: Option<i64> = r.get(5)?;
    Ok(Some(StoredCommand {
        home_id: home_id.to_string(),
        actor_id: actor_id.to_string(),
        request_id: request_id.to_owned(),
        channel_id,
        expected_revision: expected_rev.and_then(|v| u64::try_from(v).ok()),
        desired_json,
        status: StoredCommandStatus::parse(&status_raw)?,
        created_ms: u64::try_from(created_ms).unwrap_or(0),
        finished_ms: finished_ms.and_then(|v| u64::try_from(v).ok()),
    }))
}

/// Persist a `pending` command row before dispatching to any device transport.
pub fn insert_pending_command(conn: &Connection, cmd: &StoredCommand) -> Result<(), StorageError> {
    insert_pending_command_in_group(conn, cmd, None)
}

pub(crate) fn insert_pending_command_in_group(
    conn: &Connection,
    cmd: &StoredCommand,
    group_request_id: Option<&str>,
) -> Result<(), StorageError> {
    let expected_rev = cmd
        .expected_revision
        .map(|v| i64::try_from(v).unwrap_or(i64::MAX));
    let created = i64::try_from(cmd.created_ms).unwrap_or(i64::MAX);
    conn.execute(
        "INSERT INTO commands (
            home_id, actor_id, request_id, channel_id, expected_revision,
            desired_json, status, created_ms, group_request_id
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'pending', ?7, ?8);",
        params![
            cmd.home_id,
            cmd.actor_id,
            cmd.request_id,
            cmd.channel_id,
            expected_rev,
            cmd.desired_json,
            created,
            group_request_id,
        ],
    )?;
    Ok(())
}

/// Update a command's terminal status and completion timestamp.
pub fn finish_command(
    conn: &Connection,
    home_id: &str,
    actor_id: &str,
    request_id: &str,
    status: StoredCommandStatus,
    finished_ms: u64,
) -> Result<(), StorageError> {
    let finished = i64::try_from(finished_ms).unwrap_or(i64::MAX);
    let updated = conn.execute(
        "UPDATE commands
         SET status = ?1, finished_ms = ?2
         WHERE home_id = ?3 AND actor_id = ?4 AND request_id = ?5;",
        params![status.as_str(), finished, home_id, actor_id, request_id],
    )?;
    if updated != 1 {
        return Err(StorageError::Invariant {
            message: format!("command {request_id} not found when updating status"),
        });
    }
    Ok(())
}

/// Mark every interrupted `pending` command as `unknown` after restart.
///
/// Returns the interrupted commands so the caller can reconcile state read-only
/// without ever repeating a write.
pub fn mark_interrupted_pending_unknown(
    conn: &mut Connection,
    now_ms: u64,
) -> Result<Vec<StoredCommand>, StorageError> {
    let now = i64::try_from(now_ms).unwrap_or(i64::MAX);
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut stmt = tx.prepare(
        "SELECT home_id, actor_id, request_id, channel_id, expected_revision, desired_json, created_ms
         FROM commands
         WHERE status = 'pending';",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<i64>>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, i64>(6)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);

    let mut interrupted = Vec::with_capacity(rows.len());
    for (home_id, actor_id, request_id, channel_id, expected_rev, desired_json, created_ms) in rows
    {
        tx.execute(
            "UPDATE commands
             SET status = 'unknown', finished_ms = ?1
             WHERE home_id = ?2 AND actor_id = ?3 AND request_id = ?4 AND status = 'pending';",
            params![now, home_id, actor_id, request_id],
        )?;
        tx.execute(
            "INSERT INTO audit_events (home_id, actor_id, action, target_id, outcome, created_ms)
             VALUES (?1, ?2, 'command.restart_recovery', ?3, 'unknown', ?4);",
            params![home_id, actor_id, channel_id, now],
        )?;
        interrupted.push(StoredCommand {
            home_id,
            actor_id,
            request_id,
            channel_id,
            expected_revision: expected_rev.and_then(|v| u64::try_from(v).ok()),
            desired_json,
            status: StoredCommandStatus::Unknown,
            created_ms: u64::try_from(created_ms).unwrap_or(0),
            finished_ms: Some(now_ms),
        });
    }
    crate::command_requests::recover_interrupted(&tx, now)?;
    tx.commit()?;
    Ok(interrupted)
}

/// Upsert an observation for a channel when it is not older than the stored one.
pub fn upsert_observation(
    conn: &Connection,
    home_id: &HomeId,
    channel_id: &ChannelId,
    obs: &StoredObservation,
) -> Result<(), StorageError> {
    let source = match obs.source {
        ObservationSource::Lan => "lan",
        ObservationSource::Cloud => "cloud",
    };
    let rev = i64::try_from(obs.revision.max(1)).unwrap_or(i64::MAX);
    let ts = i64::try_from(obs.observed_ms).unwrap_or(i64::MAX);
    conn.execute(
        "INSERT INTO observations (home_id, channel_id, value_json, source, revision, observed_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT (home_id, channel_id) DO UPDATE SET
           value_json = excluded.value_json,
           source = excluded.source,
           revision = excluded.revision,
           observed_ms = excluded.observed_ms
         WHERE excluded.observed_ms >= observations.observed_ms;",
        params![
            home_id.as_str(),
            channel_id.as_str(),
            obs.value_json,
            source,
            rev,
            ts
        ],
    )?;
    Ok(())
}
