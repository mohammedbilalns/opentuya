//! Private XDG storage path resolution and POSIX permission verification.

use crate::error::StorageError;
use std::env;
use std::ffi::OsStr;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Expected directory mode for private controller state.
pub const PRIVATE_DIR_MODE: u32 = 0o700;

/// Expected file mode for the SQLite database and sidecars.
pub const PRIVATE_FILE_MODE: u32 = 0o600;

/// Default SQLite database filename under the XDG data directory.
pub const DB_FILENAME: &str = "tuyad.db";

const APP_DIR: &str = "tuyad";

/// Resolved XDG directories and database path for `tuyad`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XdgPaths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub runtime_dir: Option<PathBuf>,
    pub db_path: PathBuf,
}

impl XdgPaths {
    /// Resolve paths from process environment variables following XDG defaults.
    pub fn from_env() -> Result<Self, StorageError> {
        Self::from_lookup(|key| env::var_os(key).map(PathBuf::from))
    }

    /// Resolve paths using a custom lookup (useful for tests).
    pub fn from_lookup<F>(lookup: F) -> Result<Self, StorageError>
    where
        F: Fn(&str) -> Option<PathBuf>,
    {
        let home = lookup("HOME").filter(|p| !p.as_os_str().is_empty());
        let config_base = resolve_xdg_base(
            "XDG_CONFIG_HOME",
            lookup("XDG_CONFIG_HOME"),
            home.as_deref(),
            ".config",
        )?;
        let data_base = resolve_xdg_base(
            "XDG_DATA_HOME",
            lookup("XDG_DATA_HOME"),
            home.as_deref(),
            ".local/share",
        )?;
        let runtime_dir = match lookup("XDG_RUNTIME_DIR").filter(|p| !p.as_os_str().is_empty()) {
            Some(base) => {
                if !base.is_absolute() {
                    return Err(StorageError::RelativeXdgPath {
                        var: "XDG_RUNTIME_DIR",
                        path: base,
                    });
                }
                Some(base.join(APP_DIR))
            }
            None => None,
        };
        let config_dir = config_base.join(APP_DIR);
        let data_dir = data_base.join(APP_DIR);
        let db_path = data_dir.join(DB_FILENAME);
        Ok(Self {
            config_dir,
            data_dir,
            runtime_dir,
            db_path,
        })
    }

    /// Create and verify private `0700` config, data, and optional runtime directories.
    pub fn ensure_private_dirs(&self) -> Result<(), StorageError> {
        ensure_private_dir(&self.config_dir)?;
        ensure_private_dir(&self.data_dir)?;
        if let Some(runtime_dir) = &self.runtime_dir {
            ensure_private_dir(runtime_dir)?;
        }
        Ok(())
    }
}

fn resolve_xdg_base(
    var: &'static str,
    value: Option<PathBuf>,
    home: Option<&Path>,
    fallback_suffix: &str,
) -> Result<PathBuf, StorageError> {
    if let Some(path) = value.filter(|p| !p.as_os_str().is_empty()) {
        if !path.is_absolute() {
            return Err(StorageError::RelativeXdgPath { var, path });
        }
        return Ok(path);
    }
    let home = home.ok_or(StorageError::MissingHomeDir)?;
    Ok(home.join(fallback_suffix))
}

/// Create `path` (and missing parents) with mode `0700`, then verify permissions.
pub fn ensure_private_dir(path: &Path) -> Result<(), StorageError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(StorageError::SymlinkRejected {
                    path: path.to_path_buf(),
                });
            }
            if !meta.is_dir() {
                return Err(StorageError::NotDirectory {
                    path: path.to_path_buf(),
                });
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            DirBuilder::new()
                .recursive(true)
                .mode(PRIVATE_DIR_MODE)
                .create(path)?;
        }
        Err(err) => return Err(err.into()),
    }
    verify_private_dir(path)
}

/// Verify that `path` is a real directory inaccessible to group or others (`mode & 0o077 == 0`).
pub fn verify_private_dir(path: &Path) -> Result<(), StorageError> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        return Err(StorageError::SymlinkRejected {
            path: path.to_path_buf(),
        });
    }
    if !meta.is_dir() {
        return Err(StorageError::NotDirectory {
            path: path.to_path_buf(),
        });
    }
    let mode = meta.permissions().mode() & 0o777;
    if mode & 0o077 != 0 {
        return Err(StorageError::InsecurePermissions {
            path: path.to_path_buf(),
            mode,
        });
    }
    Ok(())
}

/// Create the database file with mode `0600` if absent, then verify DB and sidecar modes.
pub fn prepare_private_db_file(db_path: &Path) -> Result<(), StorageError> {
    if let Some(parent) = db_path.parent()
        && !parent.as_os_str().is_empty()
    {
        ensure_private_dir(parent)?;
    }
    match OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(PRIVATE_FILE_MODE)
        .open(db_path)
    {
        Ok(_file) => {}
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
        Err(err) => return Err(err.into()),
    }
    verify_private_file(db_path)?;
    verify_sidecars(db_path)
}

/// Verify that `path` is a regular file inaccessible to group or others (`mode & 0o077 == 0`).
pub fn verify_private_file(path: &Path) -> Result<(), StorageError> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        return Err(StorageError::SymlinkRejected {
            path: path.to_path_buf(),
        });
    }
    if !meta.is_file() {
        return Err(StorageError::NotRegularFile {
            path: path.to_path_buf(),
        });
    }
    let mode = meta.permissions().mode() & 0o777;
    if mode & 0o077 != 0 {
        return Err(StorageError::InsecurePermissions {
            path: path.to_path_buf(),
            mode,
        });
    }
    Ok(())
}

/// Check any existing SQLite `-wal`, `-shm`, or `-journal` sidecars for safe permissions.
pub fn verify_sidecars(db_path: &Path) -> Result<(), StorageError> {
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut raw = db_path.as_os_str().to_os_string();
        raw.push(OsStr::new(suffix));
        let sidecar = PathBuf::from(raw);
        if fs::symlink_metadata(&sidecar).is_ok() {
            verify_private_file(&sidecar)?;
        }
    }
    Ok(())
}
