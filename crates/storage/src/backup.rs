//! Consistent SQLite backup and clean-directory restore with session/state reconciliation.

use crate::error::StorageError;
use crate::paths::{PRIVATE_FILE_MODE, ensure_private_dir, verify_private_file};
use crate::schema::{check_sqlite_capabilities, configure_connection};
use rusqlite::{Connection, params};
use std::fs::{self, OpenOptions};
use std::io;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

/// Reconciliation counts reported after restoring a backup into a clean path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestoreSummary {
    pub schema_version: u32,
    pub sessions_revoked: usize,
    pub invitations_revoked: usize,
    pub commands_marked_unknown: usize,
    pub observations_marked_stale: usize,
}

/// Write a consistent snapshot of `conn` to a new `0600` file via `VACUUM INTO`.
pub fn backup_database(conn: &Connection, dest_path: &Path) -> Result<(), StorageError> {
    if let Some(parent) = dest_path.parent()
        && !parent.as_os_str().is_empty()
    {
        ensure_private_dir(parent)?;
    }
    if fs::symlink_metadata(dest_path).is_ok() {
        return Err(StorageError::Invariant {
            message: format!("backup destination already exists: {}", dest_path.display()),
        });
    }
    let dest = dest_path.to_str().ok_or_else(|| StorageError::Invariant {
        message: "backup destination path is not valid UTF-8".to_owned(),
    })?;
    conn.execute("VACUUM INTO ?1;", params![dest])?;
    fs::set_permissions(dest_path, fs::Permissions::from_mode(PRIVATE_FILE_MODE))?;
    verify_private_file(dest_path)?;
    Ok(())
}

/// Copy `backup_path` into a clean `target_path`, verify integrity, and reconcile runtime state.
///
/// Invalidates live sessions and unused invitations, marks interrupted pending commands
/// `unknown`, and resets observation timestamps to `0` so restored state is treated as stale.
pub fn restore_database(
    backup_path: &Path,
    target_path: &Path,
    now_ms: i64,
) -> Result<RestoreSummary, StorageError> {
    verify_private_file(backup_path)?;
    if let Some(parent) = target_path.parent()
        && !parent.as_os_str().is_empty()
    {
        ensure_private_dir(parent)?;
    }
    let mut src = fs::File::open(backup_path)?;
    let mut dst = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(PRIVATE_FILE_MODE)
        .open(target_path)?;
    io::copy(&mut src, &mut dst)?;
    dst.sync_all()?;
    drop(dst);
    verify_private_file(target_path)?;

    let conn = Connection::open(target_path)?;
    configure_connection(&conn, true)?;
    check_sqlite_capabilities(&conn)?;

    let integrity: String = conn.query_row("PRAGMA integrity_check;", [], |r| r.get(0))?;
    if !integrity.eq_ignore_ascii_case("ok") {
        return Err(StorageError::Invariant {
            message: format!("SQLite integrity_check failed: {integrity}"),
        });
    }
    let mut fk_stmt = conn.prepare("PRAGMA foreign_key_check;")?;
    let mut fk_rows = fk_stmt.query([])?;
    if let Some(row) = fk_rows.next()? {
        let table: String = row.get(0)?;
        return Err(StorageError::ForeignKeyViolation {
            details: format!("table={table}"),
        });
    }
    drop(fk_rows);
    drop(fk_stmt);

    let schema_version: u32 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
    conn.execute_batch("BEGIN IMMEDIATE;")?;
    let outcome = (|| -> Result<RestoreSummary, StorageError> {
        let sessions_revoked = conn.execute(
            "UPDATE sessions SET revoked_ms = ?1 WHERE revoked_ms IS NULL;",
            params![now_ms],
        )?;
        let invitations_revoked = conn.execute(
            "UPDATE invitations SET revoked_ms = ?1 WHERE used_ms IS NULL AND revoked_ms IS NULL;",
            params![now_ms],
        )?;
        let observations_marked_stale =
            conn.execute("UPDATE observations SET observed_ms = 0;", [])?;
        let commands_marked_unknown = conn.execute(
            "UPDATE commands SET status = 'unknown', finished_ms = ?1 WHERE status = 'pending';",
            params![now_ms],
        )?;
        if schema_version >= 6 {
            crate::command_requests::recover_interrupted(&conn, now_ms)?;
        }
        Ok(RestoreSummary {
            schema_version,
            sessions_revoked,
            invitations_revoked,
            commands_marked_unknown,
            observations_marked_stale,
        })
    })();
    match outcome {
        Ok(summary) => {
            conn.execute_batch("COMMIT;")?;
            Ok(summary)
        }
        Err(err) => {
            if !conn.is_autocommit() {
                let _ = conn.execute_batch("ROLLBACK;");
            }
            Err(err)
        }
    }
}
