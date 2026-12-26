//! Idempotent bootstrap of the local owner user and default home.

use crate::error::StorageError;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use tuya_domain::{HomeId, UserId};

/// Reserved local issuer never accepted from external identity providers.
pub const LOCAL_OWNER_ISSUER: &str = "local://tuyad";

/// Reserved local owner subject inside [`LOCAL_OWNER_ISSUER`].
pub const LOCAL_OWNER_SUBJECT: &str = "owner";

/// Default immutable ID for the local owner user.
pub const DEFAULT_OWNER_ID: &str = "usr_local_owner";

/// Default display name for the local owner user.
pub const DEFAULT_OWNER_NAME: &str = "Local Owner";

/// Default immutable ID for the initial home.
pub const DEFAULT_HOME_ID: &str = "h_local_default";

/// Default display name for the initial home.
pub const DEFAULT_HOME_NAME: &str = "Home";

/// Default IANA timezone when none is provided.
pub const DEFAULT_TIMEZONE: &str = "UTC";

/// Result of bootstrapping the local owner and default home.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalBootstrap {
    pub owner_id: UserId,
    pub home_id: HomeId,
}

/// Ensure the local owner and default home exist exactly once.
///
/// Repeated calls return the existing IDs without duplicating rows and keep the
/// owner out of `members`, matching the invariant in `docs/db.md`.
pub fn ensure_local_owner_and_home(
    conn: &mut Connection,
    timezone: &str,
) -> Result<LocalBootstrap, StorageError> {
    let tz = timezone.trim();
    if tz.is_empty() {
        return Err(StorageError::Invariant {
            message: "home timezone must not be empty".to_owned(),
        });
    }

    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(
        "INSERT INTO users (id, name, issuer, subject)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (issuer, subject) DO NOTHING;",
        params![
            DEFAULT_OWNER_ID,
            DEFAULT_OWNER_NAME,
            LOCAL_OWNER_ISSUER,
            LOCAL_OWNER_SUBJECT
        ],
    )?;

    let owner_raw: String = tx.query_row(
        "SELECT id FROM users WHERE issuer = ?1 AND subject = ?2;",
        params![LOCAL_OWNER_ISSUER, LOCAL_OWNER_SUBJECT],
        |row| row.get(0),
    )?;
    let owner_id = UserId::new(owner_raw).map_err(|err| StorageError::Invariant {
        message: format!("invalid stored owner_id: {err}"),
    })?;

    let existing_home: Option<String> = tx
        .query_row(
            "SELECT id FROM homes WHERE owner_id = ?1 ORDER BY id LIMIT 1;",
            params![owner_id.as_str()],
            |row| row.get(0),
        )
        .optional()?;

    let home_raw = match existing_home {
        Some(id) => id,
        None => {
            tx.execute(
                "INSERT INTO homes (id, name, timezone, owner_id)
                 VALUES (?1, ?2, ?3, ?4);",
                params![DEFAULT_HOME_ID, DEFAULT_HOME_NAME, tz, owner_id.as_str()],
            )?;
            DEFAULT_HOME_ID.to_owned()
        }
    };
    let home_id = HomeId::new(home_raw).map_err(|err| StorageError::Invariant {
        message: format!("invalid stored home_id: {err}"),
    })?;

    let owner_in_members: i64 = tx.query_row(
        "SELECT COUNT(*) FROM members WHERE home_id = ?1 AND user_id = ?2;",
        params![home_id.as_str(), owner_id.as_str()],
        |row| row.get(0),
    )?;
    if owner_in_members != 0 {
        return Err(StorageError::Invariant {
            message: "home owner must not also appear in members".to_owned(),
        });
    }

    tx.commit()?;
    Ok(LocalBootstrap { owner_id, home_id })
}
