//! SQLite PRAGMA configuration, capability probes, and transactional migrations.

use crate::error::StorageError;
use rusqlite::Connection;

/// Current released schema version bundled with this crate.
pub const SCHEMA_VERSION: u32 = 6;

/// Bounded SQLite busy timeout in milliseconds.
pub const BUSY_TIMEOUT_MS: u32 = 5_000;

/// Baseline SQL migration converted from `docs/db.md`.
pub const BASELINE_SQL: &str = include_str!("../migrations/001_baseline.sql");

/// Desktop favourites and preferences migration.
pub const DESKTOP_SQL: &str = include_str!("../migrations/002_desktop.sql");

/// Optional cloud capabilities, upstream membership snapshots, and sync cursors.
pub const CLOUD_SQL: &str = include_str!("../migrations/003_cloud.sql");

/// Scenes, automations, triggers, conditions, ordered actions, and run records.
pub const AUTOMATION_SQL: &str = include_str!("../migrations/004_automation.sql");

/// Optional verified meter samples and daily rollups.
pub const METERS_SQL: &str = include_str!("../migrations/005_meters.sql");

/// Durable IPC command requests and their per-target outcomes.
pub const COMMAND_REQUESTS_SQL: &str = include_str!("../migrations/006_command_requests.sql");

/// One forward SQLite migration step.
#[derive(Debug, Clone, Copy)]
pub struct Migration {
    pub version: u32,
    pub sql: &'static str,
}

/// Ordered forward migrations applied to fresh or older databases.
pub const MIGRATIONS: [Migration; 6] = [
    Migration {
        version: 1,
        sql: BASELINE_SQL,
    },
    Migration {
        version: 2,
        sql: DESKTOP_SQL,
    },
    Migration {
        version: 3,
        sql: CLOUD_SQL,
    },
    Migration {
        version: 4,
        sql: AUTOMATION_SQL,
    },
    Migration {
        version: 5,
        sql: METERS_SQL,
    },
    Migration {
        version: 6,
        sql: COMMAND_REQUESTS_SQL,
    },
];

/// Configure required PRAGMAs on a connection and verify the applied settings.
pub fn configure_connection(conn: &Connection, file_backed: bool) -> Result<(), StorageError> {
    conn.execute_batch("PRAGMA foreign_keys = ON;")?;
    if !foreign_keys_enabled(conn)? {
        return Err(StorageError::ForeignKeysDisabled);
    }

    conn.execute_batch(&format!("PRAGMA busy_timeout = {BUSY_TIMEOUT_MS};"))?;
    let actual_timeout = busy_timeout_ms(conn)?;
    if actual_timeout != i64::from(BUSY_TIMEOUT_MS) {
        return Err(StorageError::UnexpectedBusyTimeout {
            expected_ms: BUSY_TIMEOUT_MS,
            actual_ms: actual_timeout,
        });
    }

    if file_backed {
        let mode: String = conn.query_row("PRAGMA journal_mode = WAL;", [], |row| row.get(0))?;
        if !mode.eq_ignore_ascii_case("wal") {
            return Err(StorageError::UnexpectedJournalMode {
                expected: "wal",
                actual: mode,
            });
        }
    }
    Ok(())
}

/// Return whether `PRAGMA foreign_keys` is currently enabled on `conn`.
pub fn foreign_keys_enabled(conn: &Connection) -> Result<bool, StorageError> {
    let flag: i64 = conn.query_row("PRAGMA foreign_keys;", [], |row| row.get(0))?;
    Ok(flag == 1)
}

/// Return the active `PRAGMA busy_timeout` in milliseconds.
pub fn busy_timeout_ms(conn: &Connection) -> Result<i64, StorageError> {
    Ok(conn.query_row("PRAGMA busy_timeout;", [], |row| row.get(0))?)
}

/// Return the active `PRAGMA journal_mode` string.
pub fn journal_mode(conn: &Connection) -> Result<String, StorageError> {
    Ok(conn.query_row("PRAGMA journal_mode;", [], |row| row.get(0))?)
}

/// Return the current `PRAGMA user_version`.
pub fn schema_version(conn: &Connection) -> Result<u32, StorageError> {
    Ok(conn.query_row("PRAGMA user_version;", [], |row| row.get(0))?)
}

/// Verify that the linked SQLite build supports `STRICT` tables and JSON functions.
pub fn check_sqlite_capabilities(conn: &Connection) -> Result<(), StorageError> {
    conn.execute_batch(
        "CREATE TEMP TABLE __tuyad_strict_probe (k INTEGER PRIMARY KEY) STRICT;
         DROP TABLE __tuyad_strict_probe;",
    )
    .map_err(|_| StorageError::UnsupportedSqlite {
        reason: "STRICT tables are unavailable",
    })?;

    let valid_json: i64 = conn
        .query_row("SELECT json_valid('{\"ok\":true}');", [], |row| row.get(0))
        .map_err(|_| StorageError::UnsupportedSqlite {
            reason: "JSON functions are unavailable",
        })?;
    if valid_json != 1 {
        return Err(StorageError::UnsupportedSqlite {
            reason: "json_valid returned unexpected result",
        });
    }
    Ok(())
}

/// Apply pending forward migrations atomically and refuse newer schema versions.
pub fn apply_migrations(conn: &Connection, migrations: &[Migration]) -> Result<u32, StorageError> {
    let supported = migrations.iter().map(|m| m.version).max().unwrap_or(0);
    let mut previous = 0u32;
    for migration in migrations {
        if migration.version <= previous {
            return Err(StorageError::InvalidMigrationOrder {
                version: migration.version,
                previous,
            });
        }
        previous = migration.version;
    }

    let mut current = schema_version(conn)?;
    if current > supported {
        return Err(StorageError::NewerSchema {
            found: current,
            supported,
        });
    }

    for migration in migrations {
        if migration.version <= current {
            continue;
        }
        apply_single_migration(conn, *migration)?;
        current = migration.version;
    }
    Ok(current)
}

fn apply_single_migration(conn: &Connection, migration: Migration) -> Result<(), StorageError> {
    conn.execute_batch("BEGIN IMMEDIATE;")?;
    let outcome = (|| -> Result<(), StorageError> {
        conn.execute_batch(migration.sql)?;
        check_foreign_keys(conn)?;
        conn.execute_batch(&format!("PRAGMA user_version = {};", migration.version))?;
        Ok(())
    })();
    match outcome {
        Ok(()) => {
            if let Err(err) = conn.execute_batch("COMMIT;") {
                rollback_if_active(conn);
                return Err(err.into());
            }
            Ok(())
        }
        Err(err) => {
            rollback_if_active(conn);
            Err(err)
        }
    }
}

fn check_foreign_keys(conn: &Connection) -> Result<(), StorageError> {
    let mut stmt = conn.prepare("PRAGMA foreign_key_check;")?;
    let mut rows = stmt.query([])?;
    if let Some(row) = rows.next()? {
        let table: String = row.get(0)?;
        let rowid: i64 = row.get(1)?;
        let parent: String = row.get(2)?;
        return Err(StorageError::ForeignKeyViolation {
            details: format!("table={table} rowid={rowid} parent={parent}"),
        });
    }
    Ok(())
}

fn rollback_if_active(conn: &Connection) {
    if !conn.is_autocommit() {
        let _ = conn.execute_batch("ROLLBACK;");
    }
}
