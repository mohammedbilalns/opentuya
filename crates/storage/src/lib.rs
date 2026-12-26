//! Local SQLite storage, private XDG paths, migrations, and single-writer worker.

pub mod bootstrap;
pub mod error;
pub mod paths;
pub mod queries;
pub mod schema;
pub mod worker;

pub use bootstrap::{
    DEFAULT_HOME_ID, DEFAULT_HOME_NAME, DEFAULT_OWNER_ID, DEFAULT_OWNER_NAME, DEFAULT_TIMEZONE,
    LOCAL_OWNER_ISSUER, LOCAL_OWNER_SUBJECT, LocalBootstrap, ensure_local_owner_and_home,
};
pub use error::StorageError;
pub use paths::{
    DB_FILENAME, PRIVATE_DIR_MODE, PRIVATE_FILE_MODE, XdgPaths, ensure_private_dir,
    prepare_private_db_file, verify_private_dir, verify_private_file, verify_sidecars,
};
pub use queries::{AuthorizedChannel, list_authorized_channels};
pub use schema::{
    BASELINE_SQL, BUSY_TIMEOUT_MS, MIGRATIONS, Migration, SCHEMA_VERSION, apply_migrations,
    busy_timeout_ms, check_sqlite_capabilities, configure_connection, foreign_keys_enabled,
    journal_mode, schema_version,
};
pub use worker::{DEFAULT_QUEUE_CAPACITY, DbWorker};
