//! Typed errors for storage path checks, migrations, enrollment, and secrets.

use std::error::Error;
use std::fmt;
use std::io;
use std::path::PathBuf;

/// Error returned by storage operations.
#[derive(Debug)]
pub enum StorageError {
    Io(io::Error),
    Sqlite(rusqlite::Error),
    MissingHomeDir,
    RelativeXdgPath {
        var: &'static str,
        path: PathBuf,
    },
    SymlinkRejected {
        path: PathBuf,
    },
    NotDirectory {
        path: PathBuf,
    },
    NotRegularFile {
        path: PathBuf,
    },
    InsecurePermissions {
        path: PathBuf,
        mode: u32,
    },
    UnsupportedSqlite {
        reason: &'static str,
    },
    NewerSchema {
        found: u32,
        supported: u32,
    },
    InvalidMigrationOrder {
        version: u32,
        previous: u32,
    },
    ForeignKeyViolation {
        details: String,
    },
    UnexpectedJournalMode {
        expected: &'static str,
        actual: String,
    },
    UnexpectedBusyTimeout {
        expected_ms: u32,
        actual_ms: i64,
    },
    ForeignKeysDisabled,
    QueueFull {
        limit: usize,
    },
    WorkerStopped,
    InvalidImportJson(String),
    HomeSelectionRequired,
    HomeNotFound(String),
    DeviceNotFound(String),
    KeyringLocked {
        retry_action: &'static str,
    },
    KeyringUnavailable {
        message: String,
        retry_action: &'static str,
    },
    SecretStoreFailed {
        message: String,
    },
    OrphanCleanupFailed {
        key_ref: String,
        cause: String,
        cleanup_error: String,
    },
    KeyReplacementUnauthorized,
    ConfirmationRequired,
    Invariant {
        message: String,
    },
}

impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "storage I/O error: {err}"),
            Self::Sqlite(err) => write!(f, "SQLite error: {err}"),
            Self::MissingHomeDir => f.write_str("HOME is unset; cannot resolve XDG storage paths"),
            Self::RelativeXdgPath { var, path } => {
                write!(f, "{var} must be an absolute path, got {}", path.display())
            }
            Self::SymlinkRejected { path } => {
                write!(
                    f,
                    "refusing symlink at private storage path {}",
                    path.display()
                )
            }
            Self::NotDirectory { path } => write!(f, "expected directory at {}", path.display()),
            Self::NotRegularFile { path } => {
                write!(f, "expected regular file at {}", path.display())
            }
            Self::InsecurePermissions { path, mode } => {
                write!(f, "insecure permissions {mode:04o} on {}", path.display())
            }
            Self::UnsupportedSqlite { reason } => write!(f, "unsupported SQLite build: {reason}"),
            Self::NewerSchema { found, supported } => write!(
                f,
                "database schema version {found} is newer than supported version {supported}"
            ),
            Self::InvalidMigrationOrder { version, previous } => write!(
                f,
                "migration version {version} must be greater than previous version {previous}"
            ),
            Self::ForeignKeyViolation { details } => {
                write!(f, "foreign key check failed: {details}")
            }
            Self::UnexpectedJournalMode { expected, actual } => {
                write!(
                    f,
                    "expected SQLite journal_mode {expected:?}, got {actual:?}"
                )
            }
            Self::UnexpectedBusyTimeout {
                expected_ms,
                actual_ms,
            } => write!(
                f,
                "expected SQLite busy_timeout {expected_ms}ms, got {actual_ms}ms"
            ),
            Self::ForeignKeysDisabled => f.write_str("SQLite foreign_keys pragma is not enabled"),
            Self::QueueFull { limit } => {
                write!(f, "database worker queue reached limit of {limit}")
            }
            Self::WorkerStopped => f.write_str("database worker stopped unexpectedly"),
            Self::InvalidImportJson(msg) => write!(f, "invalid TinyTuya export JSON: {msg}"),
            Self::HomeSelectionRequired => {
                f.write_str("explicit home selection is required before saving imported devices")
            }
            Self::HomeNotFound(id) => write!(f, "home {id} does not exist"),
            Self::DeviceNotFound(id) => write!(f, "device {id} does not exist"),
            Self::KeyringLocked { retry_action } => {
                write!(f, "OS credential store is locked; {retry_action}")
            }
            Self::KeyringUnavailable {
                message,
                retry_action,
            } => write!(
                f,
                "OS credential store is unavailable ({message}); {retry_action}"
            ),
            Self::SecretStoreFailed { message } => write!(f, "credential store error: {message}"),
            Self::OrphanCleanupFailed {
                key_ref,
                cause,
                cleanup_error,
            } => write!(
                f,
                "enrollment failed ({cause}) and orphan credential cleanup failed for {key_ref}: {cleanup_error}"
            ),
            Self::KeyReplacementUnauthorized => {
                f.write_str("authorized confirmation is required before replacing a device key")
            }
            Self::ConfirmationRequired => {
                f.write_str("explicit confirmation is required before removing a device")
            }
            Self::Invariant { message } => write!(f, "storage invariant violation: {message}"),
        }
    }
}

impl Error for StorageError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            Self::Sqlite(err) => Some(err),
            _ => None,
        }
    }
}

impl From<io::Error> for StorageError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

impl From<rusqlite::Error> for StorageError {
    fn from(err: rusqlite::Error) -> Self {
        Self::Sqlite(err)
    }
}
