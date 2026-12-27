//! Local SQLite storage, private XDG paths, migrations, enrollment, and secrets.

pub mod backup;
pub mod bootstrap;
pub mod command_requests;
pub mod commands;
pub mod desktop;
pub mod enrollment;
pub mod error;
pub mod import;
pub mod meters;
pub mod paths;
pub mod queries;
pub mod removal;
pub mod retention;
pub mod rooms;
pub mod schema;
pub mod secrets;
pub mod verification;
pub mod worker;

pub use backup::{RestoreSummary, backup_database, restore_database};
pub use bootstrap::{
    DEFAULT_HOME_ID, DEFAULT_HOME_NAME, DEFAULT_OWNER_ID, DEFAULT_OWNER_NAME, DEFAULT_TIMEZONE,
    LOCAL_OWNER_ISSUER, LOCAL_OWNER_SUBJECT, LocalBootstrap, ensure_local_owner_and_home,
};
pub use commands::{
    StoredCommand, StoredCommandStatus, StoredObservation, finish_command, get_command,
    insert_pending_command, mark_interrupted_pending_unknown, upsert_observation,
};
pub use desktop::{
    ThemeMode, UserPreferences, get_user_preferences, list_authorized_favourites, remove_favourite,
    save_user_preferences, set_favourite,
};
pub use enrollment::{
    ImportOutcome, ImportReport, KeyRotationResult, enroll_candidate, enroll_import,
    replace_device_key,
};
pub use error::StorageError;
pub use import::{
    ImportBatch, ImportCandidate, ImportIssue, ImportIssueKind, ImportPreview, ImportPreviewEntry,
    parse_tinytuya_export,
};
pub use meters::{DailyMeterTotal, MeterSample, compute_daily_total, record_meter_sample};
pub use paths::{
    DB_FILENAME, PRIVATE_DIR_MODE, PRIVATE_FILE_MODE, XdgPaths, ensure_private_dir,
    prepare_private_db_file, verify_private_dir, verify_private_file, verify_sidecars,
};
pub use queries::{AuthorizedChannel, list_authorized_channels};
pub use removal::{
    AffectedGroup, RemovalPreview, RemovalResult, preview_device_removal, remove_device_local,
};
pub use rooms::{
    RoomRecord, assign_channel_room_and_label, create_group, create_room, list_group_channels,
    remove_room, rename_room, suggest_group_channels,
};
pub use schema::{
    AUTOMATION_SQL, BASELINE_SQL, BUSY_TIMEOUT_MS, CLOUD_SQL, DESKTOP_SQL, METERS_SQL, MIGRATIONS,
    Migration, SCHEMA_VERSION, apply_migrations, busy_timeout_ms, check_sqlite_capabilities,
    configure_connection, foreign_keys_enabled, journal_mode, schema_version,
};
pub use secrets::{
    KEYRING_SERVICE, KeyringState, LocalKey, OsSecretStore, SecretRef, SecretStore,
    SecretStoreError, UNLOCK_RETRY_ACTION,
};
pub use verification::{
    ChannelVerification, get_channel_verification, set_channel_cloud_verified,
    set_channel_lan_verified,
};
pub use worker::{DEFAULT_QUEUE_CAPACITY, DbWorker};
